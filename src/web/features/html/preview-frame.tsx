import { Alert, Box, Button, Stack, Text, useComputedColorScheme } from '@mantine/core'
import {
  HTML_BRIDGE_MAX_CONTENT_BYTES,
  HTML_BRIDGE_RATE_LIMIT_MAX,
  HTML_BRIDGE_RATE_WINDOW_MS,
  HTML_BRIDGE_VERSION
} from '@rtwiki/shared/constants'
import type { HtmlPageContentV3 } from '@rtwiki/shared/schemas/html-content'
import { IconAlertCircle } from '@tabler/icons-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { debugLog, safeHash } from '../../diagnostics/debug-log.js'
import { reportClientError } from '../../diagnostics/error-reporter.js'
import { getTheme } from '../../theme/registry.js'
import {
  capUtf8Bytes,
  type HtmlBridgeRequestOp,
  isValidHtmlBridgeRequest,
  validateBridgeArgs
} from './html-bridge-messages.js'
import classes from './html-preview.module.css'
import { buildAuthoredPreviewDocument, normalizePreviewHtml } from './normalize-html.js'
import {
  buildBootstrapScript,
  buildPreviewDocument,
  generateChannelId,
  previewThemeCss
} from './preview-document.js'
import { isValidPreviewMessage, type PreviewMessage } from './preview-messages.js'

/**
 * Sandboxed HTML preview.
 *
 * Security model:
 * - `<iframe sandbox="allow-scripts" srcdoc="...">` — never allow-same-origin,
 *   allow-top-navigation, allow-popups or allow-forms.
 * - Opaque origin forces `targetOrigin="*"` on postMessage, so every inbound
 *   message must pass three independent checks before it is acted upon:
 *   source identity, strict schema, and the exact per-preview channel ID.
 *   Anything else is silently ignored — never logged, never surfaced.
 */

export interface PreviewFrameProps {
  /** Current (already validated) page content. */
  content: HtmlPageContentV3
  /**
   * Whether authored scripts/handlers may execute in this frame. Defaults to
   * the content's own `jsEnabled` flag; callers that must never execute
   * authored code (File Notes) pass `'inert'` explicitly so the decision is
   * structural, not a field they could accidentally set.
   */
  execution?: 'inert' | 'authored'
  /** Per-response parent CSP nonce read from the served document's meta tag. */
  nonce?: string
  /** Notifies the parent when the sandboxed frame reports readiness. */
  onReady?: () => void
}

type PreviewStatus =
  | { kind: 'idle' }
  | { kind: 'ready' }
  | { kind: 'runtime-issue'; operation: string; errorName?: string }

function readParentNonce(): string | undefined {
  const meta = document.querySelector('meta[name="rtwiki-preview-nonce"]')
  const value = meta?.getAttribute('content') ?? undefined
  return value && value.length > 0 ? value : undefined
}

interface BuildResult {
  srcdoc?: string
  error?: string
}

export function PreviewFrame({
  content,
  execution: executionProp,
  nonce: nonceProp,
  onReady
}: PreviewFrameProps): JSX.Element {
  // The nonce normally arrives via prop; reading the meta tag keeps the
  // component usable in isolation. Hooks stay unconditional.
  const nonceFromDocument = useMemo(readParentNonce, [])
  const nonce = nonceProp ?? nonceFromDocument
  const authored = (executionProp ?? (content.jsEnabled ? 'authored' : 'inert')) === 'authored'

  const [status, setStatus] = useState<PreviewStatus>({ kind: 'idle' })
  // Message surfaced by authored HTML through the bridge's showMessage op.
  const [bridgeNotice, setBridgeNotice] = useState<string | null>(null)
  // Sliding window of accepted bridge requests (rate limit).
  const bridgeRequestTimesRef = useRef<number[]>([])
  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const channelIdRef = useRef<string>('')
  // Monotonic render generation: incremented on every srcdoc rebuild so
  // Debug Mode can correlate ready/runtime messages with a specific build.
  const generationRef = useRef(0)
  // The sandboxed document cannot read the app's theme, so the shell resolves
  // the document canvas colour from the active theme registry and states it in
  // the generated document. Reading it from the registry rather than measuring
  // the DOM keeps one source of truth for every surface colour.
  const colorScheme = useComputedColorScheme('light')
  const themeId = document.documentElement.getAttribute('data-rtwiki-theme') ?? 'default'
  const activeVariant = getTheme(themeId).variants[colorScheme]
  const canvasColor = activeVariant.canvas
  const textColor = activeVariant.text
  // Builds (or rebuilds) the srcdoc document. Every call regenerates the
  // channel ID so stale messages from a previous preview can never be
  // accepted by the listener; failures are reported and rendered as a
  // recoverable error instead of crashing the workspace.
  //
  // Pure with respect to refs: callers commit the returned channel/generation
  // so React StrictMode double-invocation cannot leave refs out of sync with
  // the rendered srcdoc.
  const buildPreview = useCallback((): BuildResult & {
    channelId?: string
    generation?: number
  } => {
    try {
      if (!nonce) {
        // Fail closed AND report: a served document without its nonce means
        // previews cannot run safely anywhere on this page load.
        reportClientError('html_preview_error', {
          pageType: 'html',
          component: 'PreviewFrame.nonce'
        })
        return { error: UI_TEXT.htmlPreviewNonceMissing }
      }
      const channelId = generateChannelId()
      const normalized = normalizePreviewHtml(content.html)
      const generation = generationRef.current + 1
      debugLog('preview', 'preview_render_built', {
        gen: generation,
        len: content.html.length,
        hash: safeHash(content.html)
      })
      return {
        channelId,
        generation,
        srcdoc: buildPreviewDocument({
          normalizedHead: normalized.head,
          normalizedBody: normalized.body,
          css: '',
          javascript: '',
          jsEnabled: false,
          nonce,
          channelId,
          documentBackground: canvasColor,
          documentColor: textColor
        })
      }
    } catch (error) {
      reportClientError('html_preview_error', {
        pageType: 'html',
        component: 'PreviewFrame.build',
        error
      })
      return { error: UI_TEXT.htmlPreviewBuildFailed }
    }
  }, [content, nonce, canvasColor, textColor])

  const commitPreview = useCallback(
    (built: BuildResult & { channelId?: string; generation?: number }): BuildResult => {
      if (built.channelId) {
        channelIdRef.current = built.channelId
      }
      if (typeof built.generation === 'number') {
        generationRef.current = built.generation
      }
      return { srcdoc: built.srcdoc, error: built.error }
    },
    []
  )

  const initialBuildRef = useRef<BuildResult | null>(null)
  // Whether an inert srcdoc has been built yet. An authored-first mount
  // skips the inert build entirely, so toggling scripts off must build one
  // then — the mount-skip below cannot assume the initial state did it.
  const inertBuiltRef = useRef(false)
  const [result, setResult] = useState<BuildResult>(() => {
    if (authored) return {}
    if (initialBuildRef.current) {
      return initialBuildRef.current
    }
    const built = buildPreview()
    const committed = commitPreview(built)
    initialBuildRef.current = committed
    inertBuiltRef.current = true
    return committed
  })

  // Rebuild whenever the page content or the serving nonce changes. Skip the
  // mount run: the initial state already built the document, and rebuilding here
  // would regenerate the channel ID while the live iframe still holds the
  // previous srcdoc, causing the parent to reject the ready message.
  const hasMountedRef = useRef(false)
  useEffect(() => {
    if (authored) return
    if (!hasMountedRef.current) {
      hasMountedRef.current = true
      // Inert-first mount: the initial state already built the document, and
      // rebuilding here would regenerate the channel ID while the live iframe
      // still holds the previous srcdoc. Authored-first mount built nothing,
      // so the toggle-off transition falls through and builds now.
      if (inertBuiltRef.current) return
    }
    inertBuiltRef.current = true
    setStatus({ kind: 'idle' })
    setResult(commitPreview(buildPreview()))
  }, [authored, buildPreview, commitPreview])

  // Authored mode: build the complete document (author scripts/handlers
  // preserved), hand it to the transient preview route, and point the frame
  // at the stored copy served under the preview-only CSP. Runs on mount too:
  // there is no inert initial build to skip. A cancellation flag drops stale
  // responses when typing outruns the round-trip.
  //
  // Stored URLs are scoped to an authored *session*: each entry into authored
  // mode opens a new session in the render-phase transition below, before
  // anything commits, so the first committed frame of a re-entry can never
  // load (or accept messages from) the previous session's document.
  const [authoredStore, setAuthoredStore] = useState<{ session: number; url: string } | undefined>(
    undefined
  )
  const [authoredError, setAuthoredError] = useState<string | undefined>(undefined)
  const [authoredRetry, setAuthoredRetry] = useState(0)
  const [authoredSession, setAuthoredSession] = useState(0)
  const [prevAuthored, setPrevAuthored] = useState(authored)
  if (prevAuthored !== authored) {
    setPrevAuthored(authored)
    if (authored) {
      setAuthoredSession((n) => n + 1)
      channelIdRef.current = ''
    }
  }
  // biome-ignore lint/correctness/useExhaustiveDependencies: authoredRetry is the manual-retry retrigger token
  useEffect(() => {
    if (!authored) return
    setStatus({ kind: 'idle' })
    // Until the new store commits its channel, no message is accepted — the
    // previous document's bootstrap cannot mark this frame ready.
    channelIdRef.current = ''
    let cancelled = false
    const controller = new AbortController()
    const timeout = window.setTimeout(() => controller.abort(), 15_000)
    void (async (): Promise<void> => {
      try {
        const channelId = generateChannelId()
        const generation = generationRef.current + 1
        debugLog('preview', 'preview_render_built', {
          gen: generation,
          len: content.html.length,
          hash: safeHash(content.html)
        })
        const document = buildAuthoredPreviewDocument({
          sourceHtml: content.html,
          bootstrapScript: buildBootstrapScript(channelId, { bridge: true }),
          themeStyleText: previewThemeCss(canvasColor, textColor)
        })
        const res = await fetch('/api/html-preview', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ document }),
          signal: controller.signal
        })
        if (!res.ok) throw new Error(`preview store failed: ${res.status}`)
        const data = (await res.json()) as { url: string }
        if (cancelled) return
        channelIdRef.current = channelId
        generationRef.current = generation
        setAuthoredError(undefined)
        setAuthoredStore({ session: authoredSession, url: data.url })
      } catch {
        if (cancelled) return
        reportClientError('html_preview_error', {
          pageType: 'html',
          component: 'PreviewFrame.authored'
        })
        setAuthoredError(UI_TEXT.htmlPreviewBuildFailed)
      } finally {
        window.clearTimeout(timeout)
      }
    })()
    return () => {
      cancelled = true
      controller.abort()
    }
  }, [authored, authoredSession, content.html, canvasColor, textColor, authoredRetry])

  const retry = useCallback((): void => {
    setStatus({ kind: 'idle' })
    if (authored) {
      setAuthoredError(undefined)
      setAuthoredStore(undefined)
      channelIdRef.current = ''
      setAuthoredRetry((n) => n + 1)
      return
    }
    setResult(commitPreview(buildPreview()))
  }, [authored, buildPreview, commitPreview])

  /**
   * Answers one validated bridge request from the preview frame.
   *
   * The frame is opaque-origin and holds no app data except what this returns,
   * so the parent fetches from its own same-origin API rather than exposing a
   * database handle or an arbitrary request function to the frame. Accepted
   * risk (owner sign-off 2026-12-08): because the preview may also make HTTPS
   * requests, authored HTML is trusted like a local script (ADR-035).
   */
  const handleBridgeRequest = useCallback(
    async (
      op: HtmlBridgeRequestOp,
      args: Record<string, unknown>
    ): Promise<{ ok: boolean; value?: unknown; code?: string }> => {
      if (op === 'showMessage') {
        setBridgeNotice(String(args.message ?? '').slice(0, 2000))
        return { ok: true }
      }
      if (op === 'readNote') {
        const id = String(args.id ?? '')
        const res = await fetch(`/api/pages/${encodeURIComponent(id)}`, { cache: 'no-store' })
        if (!res.ok) return { ok: false, code: res.status === 404 ? 'not_found' : 'read_failed' }
        const body = (await res.json()) as {
          page: { id: string; title: string; pageType: string; content: string }
        }
        return {
          ok: true,
          value: {
            id: body.page.id,
            title: body.page.title,
            pageType: body.page.pageType,
            // The bridge never returns more than its documented byte cap.
            content: capUtf8Bytes(body.page.content, HTML_BRIDGE_MAX_CONTENT_BYTES)
          }
        }
      }
      if (op === 'listPages') {
        const res = await fetch('/api/pages?limit=100', { cache: 'no-store' })
        if (!res.ok) return { ok: false, code: 'read_failed' }
        const body = (await res.json()) as {
          pages: Array<{ id: string; title: string; pageType: string }>
        }
        return {
          ok: true,
          value: body.pages
            .slice(0, 100)
            .map((entry) => ({ id: entry.id, title: entry.title, pageType: entry.pageType }))
        }
      }
      return { ok: false, code: 'unknown_op' }
    },
    []
  )

  const handleMessage = useCallback(
    (event: MessageEvent): void => {
      // Check 1: identity — only our own iframe's window may talk to us.
      if (!iframeRef.current || event.source !== iframeRef.current.contentWindow) {
        return
      }
      // Authored-HTML bridge requests (ADR-035): after the identical source
      // check, the strict schema, the exact channel and a rate limit decide.
      if (isValidHtmlBridgeRequest(event.data)) {
        const request = event.data
        if (request.channel !== channelIdRef.current) {
          return
        }
        const now = Date.now()
        const recent = bridgeRequestTimesRef.current.filter(
          (time) => now - time < HTML_BRIDGE_RATE_WINDOW_MS
        )
        // Prune expired entries on every request, including rate-limited ones.
        bridgeRequestTimesRef.current = recent
        if (recent.length >= HTML_BRIDGE_RATE_LIMIT_MAX) {
          // Answer with a bounded error instead of silence, so authored code
          // can diagnose the limit rather than waiting for its timeout.
          debugLog('preview', 'preview_runtime_error', { code: 'rate_limited' })
          iframeRef.current?.contentWindow?.postMessage(
            {
              v: HTML_BRIDGE_VERSION,
              channel: request.channel,
              type: 'rtwiki-bridge-response',
              requestId: request.requestId,
              ok: false,
              code: 'rate_limited'
            },
            '*'
          )
          return
        }
        recent.push(now)
        bridgeRequestTimesRef.current = recent
        const args = request.args ?? {}
        const argsError = validateBridgeArgs(request.op, args)
        void (async (): Promise<void> => {
          let response: { ok: boolean; value?: unknown; code?: string }
          if (argsError !== null) {
            response = { ok: false, code: argsError }
          } else {
            try {
              response = await handleBridgeRequest(request.op, args)
            } catch {
              response = { ok: false, code: 'internal' }
            }
          }
          const frame = iframeRef.current
          if (!frame) return
          frame.contentWindow?.postMessage(
            {
              v: HTML_BRIDGE_VERSION,
              channel: request.channel,
              type: 'rtwiki-bridge-response',
              requestId: request.requestId,
              ...response
            },
            '*'
          )
        })()
        return
      }
      // Check 2: strict schema (unknown fields rejected).
      if (!isValidPreviewMessage(event.data)) {
        return
      }
      // Check 3: exact current channel ID — wrong/stale channels are ignored.
      const message = event.data as PreviewMessage
      if (message.channel !== channelIdRef.current) {
        return
      }
      if (message.type === 'rtwiki-preview-ready') {
        debugLog('preview', 'preview_iframe_ready', { gen: generationRef.current })
        setStatus({ kind: 'ready' })
        onReady?.()
        return
      }
      // Reduce the sandbox's operation string to a bounded machine token so a
      // hostile value can never violate the debug log's closed field contract.
      const operationToken = (message.operation ?? 'unknown')
        .replace(/[^A-Za-z0-9_-]/g, '_')
        .slice(0, 64)
      debugLog('preview', 'preview_runtime_error', {
        gen: generationRef.current,
        code: operationToken
      })
      setStatus({
        kind: 'runtime-issue',
        operation: message.operation ?? 'unknown',
        errorName: message.errorName
      })
    },
    [handleBridgeRequest, onReady]
  )

  useEffect(() => {
    window.addEventListener('message', handleMessage)
    return () => {
      window.removeEventListener('message', handleMessage)
    }
  }, [handleMessage])

  const buildError = authored ? authoredError : result.error
  if (buildError) {
    return (
      <Stack gap="md" p="md">
        <Alert
          icon={<IconAlertCircle size={16} />}
          color="red"
          title={UI_TEXT.htmlPreviewErrorTitle}
          variant="light"
        >
          <Text size="sm">{buildError}</Text>
          <Text size="xs" c="dimmed" mt="xs">
            {UI_TEXT.htmlPreviewPreservedNotice}
          </Text>
        </Alert>
        <Box>
          <Button variant="light" onClick={retry}>
            {UI_TEXT.retry}
          </Button>
        </Box>
      </Stack>
    )
  }

  return (
    <Stack
      gap="xs"
      className={classes.root}
      data-testid="html-preview"
      // Test observability: reflects which validated messages were accepted.
      data-preview-status={status.kind}
    >
      {status.kind === 'runtime-issue' ? (
        <Alert color="yellow" variant="light" title={UI_TEXT.htmlPreviewRuntimeTitle}>
          <Text size="sm">{UI_TEXT.htmlPreviewRuntimeMessage}</Text>
        </Alert>
      ) : null}
      {bridgeNotice !== null ? (
        <Alert
          color="blue"
          variant="light"
          withCloseButton
          onClose={() => setBridgeNotice(null)}
          data-testid="preview-bridge-notice"
        >
          <Text size="sm">{bridgeNotice}</Text>
        </Alert>
      ) : null}
      {/*
       * Keyed by mode, deliberately: React otherwise reuses the same iframe
       * DOM node across the src -> srcDoc switch, and removing the src
       * attribute in the same commit strands the frame at about:blank with
       * the new srcdoc never loaded. A fresh node per mode loads cleanly.
       */}
      <iframe
        key={authored ? `authored-${authoredSession}` : 'inert'}
        ref={iframeRef}
        title={UI_TEXT.htmlPreviewIframeTitle}
        sandbox="allow-scripts"
        {...(authored
          ? { src: authoredStore?.session === authoredSession ? authoredStore.url : undefined }
          : { srcDoc: result.srcdoc })}
        className={classes.frame}
        data-testid="preview-iframe"
      />
    </Stack>
  )
}
