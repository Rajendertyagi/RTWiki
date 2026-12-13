import { Alert, Stack, Text, useComputedColorScheme } from '@mantine/core'
import { RENDER_MAX_PAYLOAD_BYTES } from '@rtwiki/shared/constants'
import type { RenderMode } from '@rtwiki/shared/schemas/render-content'
import { IconAlertCircle, IconPlayerPlay } from '@tabler/icons-react'
import * as React from 'react'
import { useEffect, useRef, useState } from 'react'
import * as jsxDevRuntime from 'react/jsx-dev-runtime'
import * as jsxRuntime from 'react/jsx-runtime'
import { UI_TEXT } from '../../config/index.js'
import { debugLog } from '../../diagnostics/debug-log.js'
import { markHandled, reportClientError } from '../../diagnostics/error-reporter.js'
import { startRenderDiagramObserver } from './render-diagram-hydrate.js'
import classes from './render-note.module.css'

/**
 * Main-app mount for Render Notes (own-code trust, ADR-048).
 *
 * The compiled classic script (compiler-adapt output) executes in the main
 * application context — the same semantics the retired frame runtime gave it
 * (`__rtwikiRender.mountComponent(__rtwikiDefault)` for component mode,
 * `__rtwikiRender.runScript()` for script mode, `api` as a free global),
 * except the host now provides those globals directly instead of across a
 * postMessage bridge:
 *
 * - `__rtwikiModules` is the local React module table the adapted imports
 *   read from.
 * - `mountComponent` captures the default-export component and renders it
 *   into the mount div below with the `api` prop.
 * - `api` (`readCurrentNote` / `createNote` / `showMessage`) calls the
 *   workspace's host handlers directly — no channel, no postMessage.
 *
 * Execution is a `Function` invocation of the adapted classic script —
 * equivalent for module-style notes; top-level `var`/`function`
 * declarations no longer become `window` properties (script-mode notes
 * relying on globals/inline handlers may differ). There is
 * no watchdog: own code running in the main app can block the tab, which is
 * the accepted ADR-048 posture (the per-note `enabled` switch is the
 * revocation path — disabling unmounts the component and restores the
 * globals). Diagram blocks in the output hydrate host-side via
 * `render-diagram-hydrate.ts` through the official dispatcher (ADR-042
 * contract preserved, ADR-049).
 */

/** The only operations a Render Note may ask the host to perform. */
export const RENDER_REQUEST_OPS = ['readNote', 'createNote', 'showMessage'] as const
export type RenderRequestOp = (typeof RENDER_REQUEST_OPS)[number]

export interface RenderRequestResult {
  ok: boolean
  value?: unknown
}

export interface RenderApi {
  readCurrentNote(): Promise<unknown>
  createNote(input: { title: string; content?: string }): Promise<unknown>
  showMessage(message: string): Promise<unknown>
}

interface RenderHostHandle {
  modules: Record<string, unknown>
  mountComponent(component: unknown): void
  runScript(): void
  api: RenderApi
}

declare global {
  interface Window {
    __rtwikiRender?: RenderHostHandle
    __rtwikiModules?: Record<string, unknown>
    api?: RenderApi
  }
}

export interface RenderMountProps {
  /** Adapted classic script from the compiler module. */
  code: string
  mode: RenderMode
  /** Active-content gate. Nothing executes while this is false. */
  enabled: boolean
  /** Optional rebuild key. Edits rebuild from `code`. */
  buildKey?: number
  onReady?: () => void
  onError?: (message: string) => void
  /** Handles the three allowlisted api actions host-side. */
  onRequest?: (
    op: RenderRequestOp,
    payload: Record<string, unknown>
  ) => Promise<RenderRequestResult>
}

type MountStatus = 'idle' | 'ready' | 'error'

type MountedComponent = React.ComponentType<{ api: RenderApi }>

/**
 * Builds the direct `api` object handed to Render Note code. Validation
 * mirrors the retired frame runtime exactly (title/message bounds, payload
 * byte cap); the workspace handler remains the only host implementation.
 */
export function createRenderApi(
  onRequest: (op: RenderRequestOp, payload: Record<string, unknown>) => Promise<RenderRequestResult>
): RenderApi {
  const call = async (op: RenderRequestOp, payload: Record<string, unknown>): Promise<unknown> => {
    if (new TextEncoder().encode(JSON.stringify(payload)).byteLength > RENDER_MAX_PAYLOAD_BYTES) {
      throw new Error('The Render Note request is too large.')
    }
    const result = await onRequest(op, payload)
    if (!result.ok) {
      throw new Error('The Render Note request was refused.')
    }
    return result.value
  }
  return {
    readCurrentNote: () => call('readNote', {}),
    createNote: (input) => {
      const title = typeof input?.title === 'string' ? input.title.slice(0, 200) : ''
      if (title.length === 0) return Promise.reject(new Error('A note title is required.'))
      const payload: Record<string, unknown> = { title }
      if (typeof input.content === 'string') {
        payload.content = input.content.slice(0, RENDER_MAX_PAYLOAD_BYTES)
      }
      return call('createNote', payload)
    },
    showMessage: (message) => {
      const text = typeof message === 'string' ? message.slice(0, 2000) : ''
      if (text.length === 0) return Promise.reject(new Error('A message is required.'))
      return call('showMessage', { message: text })
    }
  }
}

function restoreWindowGlobal(
  key: '__rtwikiRender' | '__rtwikiModules' | 'api',
  previous: unknown,
  ours: unknown
): void {
  const target = window as unknown as Record<string, unknown>
  if (target[key] !== ours) return
  if (previous === undefined) {
    delete target[key]
  } else {
    target[key] = previous
  }
}

export function RenderMount({
  code,
  mode,
  enabled,
  buildKey,
  onReady,
  onError,
  onRequest
}: RenderMountProps): JSX.Element {
  const [status, setStatus] = useState<MountStatus>('idle')
  const [errorMessage, setErrorMessage] = useState<string | null>(null)
  const [mounted, setMounted] = useState<{ component: MountedComponent; api: RenderApi } | null>(
    null
  )
  const containerRef = useRef<HTMLDivElement | null>(null)

  // Latest-callback refs: execution must not re-run when a callback identity
  // changes, only when the code/enabled/buildKey inputs do.
  const onReadyRef = useRef(onReady)
  onReadyRef.current = onReady
  const onErrorRef = useRef(onError)
  onErrorRef.current = onError
  const onRequestRef = useRef(onRequest)
  onRequestRef.current = onRequest

  // biome-ignore lint/correctness/useExhaustiveDependencies: execution is keyed on code/enabled/buildKey by design; mode is read only for the debug-log field at execution time
  useEffect(() => {
    if (!enabled || code.trim() === '') {
      setMounted(null)
      setStatus('idle')
      setErrorMessage(null)
      return
    }
    let cancelled = false
    setStatus('idle')
    setErrorMessage(null)
    setMounted(null)
    debugLog('preview', 'preview_render_requested', { gen: buildKey })

    const api = createRenderApi((op, payload) =>
      onRequestRef.current ? onRequestRef.current(op, payload) : Promise.resolve({ ok: false })
    )
    const fail = (): void => {
      if (cancelled) return
      debugLog('preview', 'preview_runtime_error', { code: 'runtime' })
      setStatus('error')
      setErrorMessage(UI_TEXT.renderFrameRuntimeError)
      onErrorRef.current?.(UI_TEXT.renderFrameRuntimeError)
    }
    const handle: RenderHostHandle = {
      modules: {
        react: React,
        'react/jsx-runtime': jsxRuntime,
        'react/jsx-dev-runtime': jsxDevRuntime
      },
      mountComponent: (component: unknown) => {
        if (cancelled) return
        if (typeof component !== 'function') {
          fail()
          return
        }
        setMounted({ component: component as MountedComponent, api })
        setStatus('ready')
        setErrorMessage(null)
        debugLog('preview', 'preview_iframe_ready', {
          result: 'ok',
          field: mode === 'script' ? 'javascript' : 'preview'
        })
        onReadyRef.current?.()
      },
      runScript: () => {
        if (cancelled) return
        setStatus('ready')
        setErrorMessage(null)
        debugLog('preview', 'preview_iframe_ready', {
          result: 'ok',
          field: mode === 'script' ? 'javascript' : 'preview'
        })
        onReadyRef.current?.()
      },
      api
    }

    const previousRender = window.__rtwikiRender
    const previousModules = window.__rtwikiModules
    const previousApi = window.api
    window.__rtwikiRender = handle
    window.__rtwikiModules = handle.modules
    window.api = api
    try {
      // ADR-048 own-code execution: the adapted classic script runs in the
      // main app by design, mirroring the retired frame's classic-script execution.
      const execute = new Function('__rtwikiModules', '__rtwikiRender', 'api', code) as (
        modules: Record<string, unknown>,
        handle: RenderHostHandle,
        api: RenderApi
      ) => void
      execute(handle.modules, handle, api)
    } catch (e) {
      // Report sanitized diagnostics (name/message/location only, same as
      // RenderErrorBoundary) so execution failures are diagnosable from
      // logs instead of failing silently into the generic runtime error.
      markHandled(e)
      reportClientError('render_mount_execute', { component: 'RenderMount', error: e })
      fail()
    }

    return () => {
      cancelled = true
      restoreWindowGlobal('__rtwikiRender', previousRender, handle)
      restoreWindowGlobal('__rtwikiModules', previousModules, handle.modules)
      restoreWindowGlobal('api', previousApi, api)
      setMounted(null)
    }
  }, [code, enabled, buildKey])

  // Diagram hydration for whatever the mounted component renders (and for
  // later React updates inside it). Scoped to the mount container only.
  // The colour scheme threads into the official dispatcher (ADR-049);
  // a theme change restarts the observer, whose first scan re-renders
  // wrappers recorded under the old theme from their retained source.
  const colorScheme = useComputedColorScheme('light')
  const diagramTheme = colorScheme === 'dark' ? 'dark' : 'default'
  useEffect(() => {
    const container = containerRef.current
    if (!enabled || container === null) return
    return startRenderDiagramObserver(container, diagramTheme)
  }, [enabled, diagramTheme])

  if (!enabled) {
    return (
      <Stack gap="xs" p="md" data-testid="render-mount-disabled">
        <Alert icon={<IconPlayerPlay size={16} />} color="gray" variant="light">
          <Text size="sm">{UI_TEXT.renderFrameDisabled}</Text>
        </Alert>
      </Stack>
    )
  }

  const MountedComponent = mounted?.component

  return (
    <Stack gap="xs" className={classes.root} data-testid="render-frame" data-render-status={status}>
      {status === 'error' && errorMessage ? (
        <Alert
          icon={<IconAlertCircle size={16} />}
          color="yellow"
          variant="light"
          title={UI_TEXT.renderFrameErrorTitle}
        >
          <Text size="sm">{errorMessage}</Text>
        </Alert>
      ) : null}
      <div ref={containerRef} className={classes.mount} data-testid="render-note-mount">
        {MountedComponent && mounted ? <MountedComponent api={mounted.api} /> : null}
      </div>
    </Stack>
  )
}
