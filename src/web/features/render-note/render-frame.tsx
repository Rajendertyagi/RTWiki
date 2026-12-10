import { Alert, Stack, Text } from '@mantine/core'
import {
  RENDER_BRIDGE_VERSION,
  RENDER_HEARTBEAT_TIMEOUT_MS,
  RENDER_RATE_LIMIT_MAX,
  RENDER_RATE_WINDOW_MS,
  RENDER_READY_TIMEOUT_MS
} from '@rtwiki/shared/constants'
import type { RenderMode } from '@rtwiki/shared/schemas/render-content'
import { IconAlertCircle, IconPlayerPlay } from '@tabler/icons-react'
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { debugLog } from '../../diagnostics/debug-log.js'
import {
  buildRenderDocument,
  generateRenderChannelId,
  RenderBuildError
} from './render-document.js'
import {
  isRenderRequestOp,
  isValidRenderFrameMessage,
  type RenderFrameMessage,
  type RenderRequestOp
} from './render-messages.js'
import classes from './render-note.module.css'

/**
 * Host side of the isolated Render Note frame.
 *
 * Security model (identical to the HTML preview, plus a watchdog):
 * - `<iframe sandbox="allow-scripts" srcdoc="…">` — never allow-same-origin,
 *   allow-top-navigation, allow-popups or allow-forms. The frame has an opaque
 *   origin, so `targetOrigin="*"` is required in both directions and every
 *   inbound message must pass three checks: source identity, strict schema and
 *   the exact per-build channel. Anything else is silently ignored.
 * - The frame is not mounted until `enabled` is true. Disabling removes it from
 *   the DOM entirely, which is the revocation path for bridge permission.
 * - A watchdog destroys the frame if it never reports ready or stops sending
 *   heartbeats (an infinite loop blocks the frame's own event loop, so only the
 *   host can terminate it). An iframe is not a hard CPU/memory sandbox.
 */

export interface RenderRequestResult {
  ok: boolean
  value?: unknown
}

export interface RenderFrameProps {
  /** Adapted classic script from the compiler module. */
  code: string
  mode: RenderMode
  /** Active-content gate. No frame exists while this is false. */
  enabled: boolean
  /** Optional rebuild key. R-B removed manual Refresh; edits rebuild from `code`. */
  buildKey?: number
  /** Per-response parent CSP nonce, read from the served document. */
  nonce?: string
  onReady?: () => void
  onError?: (message: string) => void
  /** Handles the three allowlisted bridge actions. */
  onRequest?: (
    op: RenderRequestOp,
    payload: Record<string, unknown>
  ) => Promise<RenderRequestResult>
}

type FrameStatus = 'idle' | 'ready' | 'error'

function readParentNonce(): string | undefined {
  const meta = document.querySelector('meta[name="rtwiki-preview-nonce"]')
  const value = meta?.getAttribute('content') ?? undefined
  return value && value.length > 0 ? value : undefined
}

interface BuildResult {
  srcdoc?: string
  channelId?: string
  error?: string
}

export function RenderFrame({
  code,
  mode,
  enabled,
  buildKey,
  nonce: nonceProp,
  onReady,
  onError,
  onRequest
}: RenderFrameProps): JSX.Element {
  const nonceFromDocument = useMemo(readParentNonce, [])
  const nonce = nonceProp ?? nonceFromDocument

  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const channelRef = useRef<string>('')
  const readyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const heartbeatTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const requestTimesRef = useRef<number[]>([])
  const [status, setStatus] = useState<FrameStatus>('idle')
  const [errorMessage, setErrorMessage] = useState<string | null>(null)

  const build = useCallback((): BuildResult => {
    if (!nonce) {
      return { error: UI_TEXT.htmlPreviewNonceMissing }
    }
    try {
      const channelId = generateRenderChannelId()
      const srcdoc = buildRenderDocument({ nonce, channelId, userScript: code })
      return { srcdoc, channelId }
    } catch (error) {
      if (error instanceof RenderBuildError) {
        return { error: UI_TEXT.htmlPreviewBuildFailed }
      }
      return { error: UI_TEXT.htmlPreviewBuildFailed }
    }
  }, [code, nonce])

  const [result, setResult] = useState<BuildResult>(() => build())

  /*
   * Mirror the committed channel during render, not in an effect.
   *
   * A rebuilt srcdoc can load fast enough to post `ready` before effects run.
   * The handler then compared it against the PREVIOUS channel, rejected it, and
   * the watchdog timed out with "did not start in time" even though the frame
   * was healthy (measured: a TSX note reached ready when opened directly but
   * timed out after several rapid rebuilds). The ref is a pure mirror of
   * `result`, so assigning it while rendering is safe under StrictMode.
   */
  channelRef.current = result.channelId ?? ''

  // Rebuild on code/mode/nonce change or an explicit Refresh. A fresh channel
  // means stale messages from the previous document can never be accepted.
  useEffect(() => {
    setStatus('idle')
    setErrorMessage(null)
    debugLog('preview', 'preview_render_requested', { gen: buildKey })
    setResult(build())
  }, [build, buildKey])

  const clearTimers = useCallback((): void => {
    if (readyTimerRef.current !== null) {
      clearTimeout(readyTimerRef.current)
      readyTimerRef.current = null
    }
    if (heartbeatTimerRef.current !== null) {
      clearTimeout(heartbeatTimerRef.current)
      heartbeatTimerRef.current = null
    }
  }, [])

  const fail = useCallback(
    (message: string): void => {
      clearTimers()
      setStatus('error')
      setErrorMessage(message)
      onError?.(message)
      // Tear the frame down: an unresponsive document must not keep running.
      // Clearing srcdoc in state prevents React from re-applying it on the next
      // render; setting src to about:blank and removing the attribute are
      // defense in depth so the frame stops even if a stale render lingers.
      setResult((prev) => ({ ...prev, srcdoc: undefined, channelId: undefined }))
      const frame = iframeRef.current
      if (frame) {
        try {
          frame.contentWindow?.postMessage(
            { v: RENDER_BRIDGE_VERSION, channel: channelRef.current, type: 'rtwiki-render-stop' },
            '*'
          )
        } catch {
          // Best-effort; removing the element below is the real termination.
        }
        frame.removeAttribute('srcdoc')
        frame.src = 'about:blank'
      }
    },
    [clearTimers, onError]
  )

  const armWatchdog = useCallback((): void => {
    clearTimers()
    readyTimerRef.current = setTimeout(() => {
      fail(UI_TEXT.renderFrameTimeout)
    }, RENDER_READY_TIMEOUT_MS)
  }, [clearTimers, fail])

  const handleMessage = useCallback(
    (event: MessageEvent): void => {
      // Check 1 — only our own frame's window may talk to us.
      if (!iframeRef.current || event.source !== iframeRef.current.contentWindow) return
      // Check 2 — strict schema, version and message-type allowlist.
      if (!isValidRenderFrameMessage(event.data)) return
      const message = event.data as RenderFrameMessage
      // Check 3 — exact current channel.
      if (message.channel !== channelRef.current) return

      if (message.type === 'rtwiki-render-ready') {
        clearTimers()
        setStatus('ready')
        setErrorMessage(null)
        debugLog('preview', 'preview_iframe_ready', {
          result: 'ok',
          field: mode === 'script' ? 'javascript' : 'preview'
        })
        onReady?.()
        // Arm the heartbeat deadline immediately. A component that enters an
        // infinite loop in its first effect would otherwise never send a
        // heartbeat, and no timer would exist to detect it.
        heartbeatTimerRef.current = setTimeout(() => {
          fail(UI_TEXT.renderFrameRunaway)
        }, RENDER_HEARTBEAT_TIMEOUT_MS)
        return
      }

      if (message.type === 'rtwiki-render-heartbeat') {
        if (heartbeatTimerRef.current !== null) clearTimeout(heartbeatTimerRef.current)
        heartbeatTimerRef.current = setTimeout(() => {
          fail(UI_TEXT.renderFrameRunaway)
        }, RENDER_HEARTBEAT_TIMEOUT_MS)
        return
      }

      if (message.type === 'rtwiki-render-error') {
        const op = (message.op ?? 'unknown').replace(/[^A-Za-z0-9_-]/g, '_').slice(0, 64)
        debugLog('preview', 'preview_runtime_error', { code: op })
        setStatus('error')
        setErrorMessage(UI_TEXT.renderFrameRuntimeError)
        return
      }

      if (message.type === 'rtwiki-render-request') {
        const now = Date.now()
        const recent = requestTimesRef.current.filter((time) => now - time < RENDER_RATE_WINDOW_MS)
        if (recent.length >= RENDER_RATE_LIMIT_MAX) {
          debugLog('preview', 'preview_runtime_error', { code: 'rate_limited' })
          return
        }
        recent.push(now)
        requestTimesRef.current = recent

        const requestId = message.requestId
        const op = message.op ?? ''
        if (!requestId || !isRenderRequestOp(op)) return
        const payload = message.payload ?? {}
        void (async (): Promise<void> => {
          let response: RenderRequestResult = { ok: false }
          try {
            response = onRequest ? await onRequest(op, payload) : { ok: false }
          } catch {
            response = { ok: false }
          }
          const frame = iframeRef.current
          if (!frame) return
          frame.contentWindow?.postMessage(
            {
              v: RENDER_BRIDGE_VERSION,
              channel: channelRef.current,
              type: 'rtwiki-render-response',
              requestId,
              ok: response.ok,
              value: response.value
            },
            '*'
          )
        })()
      }
    },
    [clearTimers, fail, mode, onReady, onRequest]
  )

  /*
   * One listener for the frame's lifetime, registered before paint.
   *
   * Re-subscribing whenever `handleMessage` changed left a gap between remove
   * and add; a rebuilt srcdoc loads fast enough that its `ready` could land in
   * that gap and be lost, after which the watchdog timed out with "did not
   * start in time" on a healthy frame (measured: J08 Render TSX). The ref
   * always points at the latest handler, so the listener never needs replacing.
   */
  const handleMessageRef = useRef(handleMessage)
  handleMessageRef.current = handleMessage
  useLayoutEffect(() => {
    const listener = (event: MessageEvent): void => {
      handleMessageRef.current(event)
    }
    window.addEventListener('message', listener)
    return () => {
      window.removeEventListener('message', listener)
    }
  }, [])

  // Arm the watchdog when a new document is committed, and tear everything down
  // on unmount (navigation, tab close, page switch).
  useEffect(() => {
    if (!enabled || !result.srcdoc) return
    // Capture this document's channel: the render-phase mirror already points
    // at the NEXT document by the time cleanup runs, so reading the ref there
    // would send the stop message to the wrong channel.
    const channel = result.channelId ?? ''
    armWatchdog()
    return () => {
      clearTimers()
      const frame = iframeRef.current
      if (frame) {
        try {
          frame.contentWindow?.postMessage(
            { v: RENDER_BRIDGE_VERSION, channel, type: 'rtwiki-render-stop' },
            '*'
          )
        } catch {
          // Best-effort during unmount.
        }
      }
    }
  }, [enabled, result, armWatchdog, clearTimers])

  if (!enabled) {
    return (
      <Stack gap="xs" p="md" data-testid="render-frame-disabled">
        <Alert icon={<IconPlayerPlay size={16} />} color="gray" variant="light">
          <Text size="sm">{UI_TEXT.renderFrameDisabled}</Text>
        </Alert>
      </Stack>
    )
  }

  if (result.error) {
    return (
      <Stack gap="md" p="md">
        <Alert
          icon={<IconAlertCircle size={16} />}
          color="red"
          title={UI_TEXT.htmlPreviewErrorTitle}
        >
          <Text size="sm">{result.error}</Text>
        </Alert>
      </Stack>
    )
  }

  return (
    <Stack gap="xs" className={classes.root} data-testid="render-frame" data-render-status={status}>
      {status === 'error' && errorMessage ? (
        <Alert color="yellow" variant="light" title={UI_TEXT.renderFrameErrorTitle}>
          <Text size="sm">{errorMessage}</Text>
        </Alert>
      ) : null}
      {result.srcdoc ? (
        <iframe
          // Keyed by the committed channel: updating `srcdoc` on a live
          // iframe left the previous document running (measured: ready and
          // heartbeats from an older channel while the attribute already held
          // a newer one), so its messages could never match. A fresh element
          // per document guarantees the old browsing context is discarded.
          key={result.channelId}
          ref={iframeRef}
          title={UI_TEXT.renderFrameIframeTitle}
          sandbox="allow-scripts"
          srcDoc={result.srcdoc}
          data-testid="render-frame-iframe"
          className={classes.frame}
        />
      ) : null}
    </Stack>
  )
}
