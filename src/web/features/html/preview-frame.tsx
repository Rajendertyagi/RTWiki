import { Alert, Box, Button, Stack, Text, useComputedColorScheme } from '@mantine/core'
import type { HtmlPageContentV2 } from '@rtwiki/shared/schemas/html-content'
import { IconAlertCircle } from '@tabler/icons-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { debugLog, safeHash } from '../../diagnostics/debug-log.js'
import { reportClientError } from '../../diagnostics/error-reporter.js'
import { getTheme } from '../../theme/registry.js'
import classes from './html-preview.module.css'
import { normalizePreviewHtml } from './normalize-html.js'
import { buildPreviewDocument, generateChannelId } from './preview-document.js'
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
  /** Current (already normalized to v2) page content. */
  content: HtmlPageContentV2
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
  nonce: nonceProp,
  onReady
}: PreviewFrameProps): JSX.Element {
  // The nonce normally arrives via prop; reading the meta tag keeps the
  // component usable in isolation. Hooks stay unconditional.
  const nonceFromDocument = useMemo(readParentNonce, [])
  const nonce = nonceProp ?? nonceFromDocument

  const [status, setStatus] = useState<PreviewStatus>({ kind: 'idle' })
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
        len: content.html.length + content.css.length + content.javascript.length,
        hash: safeHash(content.html + content.css + content.javascript)
      })
      return {
        channelId,
        generation,
        srcdoc: buildPreviewDocument({
          normalizedHead: normalized.head,
          normalizedBody: normalized.body,
          css: content.css,
          javascript: content.javascript,
          jsEnabled: content.jsEnabled,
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
  const [result, setResult] = useState<BuildResult>(() => {
    if (initialBuildRef.current) {
      return initialBuildRef.current
    }
    const built = buildPreview()
    const committed = commitPreview(built)
    initialBuildRef.current = committed
    return committed
  })

  // Rebuild whenever the page content or the serving nonce changes. Skip the
  // mount run: the initial state already built the document, and rebuilding here
  // would regenerate the channel ID while the live iframe still holds the
  // previous srcdoc, causing the parent to reject the ready message.
  const hasMountedRef = useRef(false)
  useEffect(() => {
    if (!hasMountedRef.current) {
      hasMountedRef.current = true
      return
    }
    setResult(commitPreview(buildPreview()))
  }, [buildPreview, commitPreview])

  const retry = useCallback((): void => {
    setStatus({ kind: 'idle' })
    setResult(commitPreview(buildPreview()))
  }, [buildPreview, commitPreview])

  const handleMessage = useCallback(
    (event: MessageEvent): void => {
      // Check 1: identity — only our own iframe's window may talk to us.
      if (!iframeRef.current || event.source !== iframeRef.current.contentWindow) {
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
    [onReady]
  )

  useEffect(() => {
    window.addEventListener('message', handleMessage)
    return () => {
      window.removeEventListener('message', handleMessage)
    }
  }, [handleMessage])

  if (result.error) {
    return (
      <Stack gap="md" p="md">
        <Alert
          icon={<IconAlertCircle size={16} />}
          color="red"
          title={UI_TEXT.htmlPreviewErrorTitle}
          variant="light"
        >
          <Text size="sm">{result.error}</Text>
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
      <iframe
        ref={iframeRef}
        title={UI_TEXT.htmlPreviewIframeTitle}
        sandbox="allow-scripts"
        srcDoc={result.srcdoc}
        className={classes.frame}
        data-testid="preview-iframe"
      />
    </Stack>
  )
}
