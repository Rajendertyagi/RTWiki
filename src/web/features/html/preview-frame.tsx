import {
  Alert,
  Box,
  Button,
  Stack,
  Text,
  useComputedColorScheme,
  useMantineTheme
} from '@mantine/core'
import type { HtmlPageContentV3 } from '@rtwiki/shared/schemas/html-content'
import { IconAlertCircle } from '@tabler/icons-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { debugLog, safeHash } from '../../diagnostics/debug-log.js'
import { reportClientError } from '../../diagnostics/error-reporter.js'
import { getTheme } from '../../theme/registry.js'
import { resolveThemeSurfaces } from '../../theme/tokens.js'
import { startDiagramHydrationObserver } from '../render-note/render-diagram-hydrate.js'
import classes from './html-preview.module.css'
import { buildUnsandboxedAuthoredPreviewDocument, normalizePreviewHtml } from './normalize-html.js'
import { buildPreviewDocument, generateChannelId, previewThemeCss } from './preview-document.js'
import { isValidPreviewMessage, type PreviewMessage } from './preview-messages.js'

/**
 * HTML preview frame, in the two modes of the own-code trust model (ADR-048):
 *
 * - `inert` — outside code (File Note `.html` previews, and authored pages
 *   whose `jsEnabled` switch is off). `<iframe sandbox="allow-scripts"
 *   srcdoc="...">` at an opaque origin, scripts/handlers normalized out,
 *   nonce-only CSP meta, bootstrap reporting readiness/errors over a
 *   per-preview channel. Every inbound message must pass three independent
 *   checks before it is acted upon: source identity, strict schema, and the
 *   exact per-preview channel ID. Anything else is silently ignored.
 * - `authored-unsandboxed` — in-app authored pages with `jsEnabled` on.
 *   A same-origin `srcdoc` iframe with NO `sandbox` attribute, no CSP meta
 *   and no bridge bootstrap: authored scripts execute naturally with
 *   app-origin privileges, exactly like the user's own code in Trilium's
 *   model. Readiness is the iframe `load` event, not a bridge message.
 *   Diagram blocks hydrate host-side after load through the official
 *   dispatcher (ADR-049) — no diagram runtime is inlined into the authored
 *   srcdoc; the inert mode below keeps its inline runtime byte-identical.
 *   This mode is used only by the HTML editor for authored pages; callers
 *   that must never execute authored code (File Notes) pass `'inert'`
 *   explicitly so the decision is structural.
 */

export interface PreviewFrameProps {
  /** Current (already validated) page content. */
  content: HtmlPageContentV3
  /**
   * Whether authored scripts/handlers may execute in this frame. Structural
   * by design (ADR-048): the caller decides, never stored content. When
   * omitted the frame is `'inert'` — the safe default — so omitting the prop
   * can never execute authored code. Callers that must never execute
   * authored code (File Notes) pass `'inert'` explicitly; the HTML editor
   * passes `'authored-unsandboxed'` only while the page's `jsEnabled`
   * disable switch is on.
   */
  execution?: 'inert' | 'authored-unsandboxed'
  /** Per-response parent CSP nonce read from the served document's meta tag. */
  nonce?: string
  /**
   * Notifies the parent when the frame reports readiness: the bootstrap's
   * ready message in inert mode, the iframe `load` event in
   * authored-unsandboxed mode.
   */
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
  const unsandboxed = (executionProp ?? 'inert') === 'authored-unsandboxed'

  const [status, setStatus] = useState<PreviewStatus>({ kind: 'idle' })
  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const channelIdRef = useRef<string>('')
  // Monotonic render generation: incremented on every srcdoc rebuild so
  // Debug Mode can correlate ready/runtime messages with a specific build.
  const generationRef = useRef(0)
  // The inert document cannot read the app's theme, so the shell resolves
  // the document canvas colour from the active theme registry and states it in
  // the generated document. Reading it from the registry rather than measuring
  // the DOM keeps one source of truth for every surface colour.
  const colorScheme = useComputedColorScheme('light')
  // Belt-and-braces subscription to the Mantine theme object, matching the
  // rich-editor pattern: a same-scheme theme switch (new theme identity,
  // e.g. Studio Blue Dark -> Warm Stone Dark) should re-render this frame
  // so the DOM theme-id re-read below picks up the new theme. Not a proven
  // regression fix — the Bug 3 browser test also passes without this line
  // (MantineProvider supplies a fresh context value / resolver identity on
  // theme switch, which may already re-render this frame); it guards a
  // future refactor that removes that incidental re-render. The resolved
  // surfaces still come from getTheme/resolveThemeSurfaces (single source
  // of truth).
  useMantineTheme()
  const themeId = document.documentElement.getAttribute('data-rtwiki-theme') ?? 'default'
  const activeTheme = getTheme(themeId)
  const activeSurfaces = resolveThemeSurfaces({ ...activeTheme, id: activeTheme.id })[colorScheme]
  const canvasColor = activeSurfaces.canvas
  const textColor = activeSurfaces.text
  // Builds (or rebuilds) the inert srcdoc document. Every call regenerates the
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
        // inert previews cannot run safely anywhere on this page load.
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
    if (unsandboxed) return {}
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
    if (unsandboxed) return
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
  }, [unsandboxed, buildPreview, commitPreview])

  // Authored-unsandboxed mode: build the complete document (author scripts/
  // handlers preserved, no diagram runtime inlined, no CSP meta, no bridge
  // bootstrap) and hand it to the frame as `srcdoc`. No nonce, channel or
  // store round-trip is involved — the document is the user's own code
  // running at app origin (ADR-048). Readiness is the iframe load event.
  // Diagrams hydrate parent-side after load via the official dispatcher
  // (ADR-049); see `hydrateAuthoredDiagrams` below.
  const [unsandboxedRetry, setUnsandboxedRetry] = useState(0)
  // biome-ignore lint/correctness/useExhaustiveDependencies: unsandboxedRetry is the manual-retry retrigger token
  const unsandboxedBuild = useMemo<BuildResult>(() => {
    if (!unsandboxed) return {}
    try {
      const generation = generationRef.current + 1
      debugLog('preview', 'preview_render_built', {
        gen: generation,
        len: content.html.length,
        hash: safeHash(content.html)
      })
      return {
        srcdoc: buildUnsandboxedAuthoredPreviewDocument({
          sourceHtml: content.html,
          themeStyleText: previewThemeCss(canvasColor, textColor)
        })
      }
    } catch (error) {
      reportClientError('html_preview_error', {
        pageType: 'html',
        component: 'PreviewFrame.authored',
        error
      })
      return { error: UI_TEXT.htmlPreviewBuildFailed }
    }
    // unsandboxedRetry is the manual-retry retrigger token.
  }, [unsandboxed, content.html, canvasColor, textColor, unsandboxedRetry])

  // A new unsandboxed document is not ready until its load event fires.
  // biome-ignore lint/correctness/useExhaustiveDependencies: unsandboxedBuild.srcdoc is the retrigger token for a rebuilt document
  useEffect(() => {
    if (unsandboxed) setStatus({ kind: 'idle' })
  }, [unsandboxed, unsandboxedBuild.srcdoc])

  // Authored-preview diagram hydration (ADR-049): the parent renders
  // `pre.plantuml`/`pre.graphviz`/`pre.mermaid` blocks in the frame document
  // through the official dispatcher and replaces them with the same wrapper
  // contract as Render Notes. A MutationObserver on the frame document
  // catches blocks authored scripts add later; it is disconnected on
  // unmount, on switching to inert mode, and before each new load's
  // hydration (navigation replaces the document). All parent DOM access is
  // best-effort: authored code may navigate the frame cross-origin, in
  // which case `contentDocument` is null or access throws — skip silently.
  const diagramTheme = colorScheme === 'dark' ? 'dark' : 'default'
  const authoredDiagramCleanupRef = useRef<(() => void) | null>(null)
  const hydrateAuthoredDiagrams = useCallback((): void => {
    try {
      const iframe = iframeRef.current
      if (iframe === null) return
      const doc = iframe.contentDocument
      if (doc === null) return
      const container = doc.body ?? doc.documentElement
      if (container === null) return
      authoredDiagramCleanupRef.current?.()
      authoredDiagramCleanupRef.current = null
      authoredDiagramCleanupRef.current = startDiagramHydrationObserver(container, {
        theme: diagramTheme
      })
    } catch {
      authoredDiagramCleanupRef.current = null
    }
  }, [diagramTheme])

  useEffect(() => {
    if (!unsandboxed) {
      authoredDiagramCleanupRef.current?.()
      authoredDiagramCleanupRef.current = null
    }
  }, [unsandboxed])
  useEffect(
    () => () => {
      authoredDiagramCleanupRef.current?.()
      authoredDiagramCleanupRef.current = null
    },
    []
  )

  const handleUnsandboxedLoad = useCallback((): void => {
    debugLog('preview', 'preview_iframe_ready', { gen: generationRef.current })
    hydrateAuthoredDiagrams()
    setStatus({ kind: 'ready' })
    onReady?.()
  }, [onReady, hydrateAuthoredDiagrams])

  const retry = useCallback((): void => {
    setStatus({ kind: 'idle' })
    if (unsandboxed) {
      setUnsandboxedRetry((n) => n + 1)
      return
    }
    setResult(commitPreview(buildPreview()))
  }, [unsandboxed, buildPreview, commitPreview])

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
      // In authored-unsandboxed mode no channel is ever committed, so every
      // message is ignored here by construction.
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

  const buildError = unsandboxed ? unsandboxedBuild.error : result.error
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
      {/*
       * Keyed by mode, deliberately: React otherwise reuses the same iframe
       * DOM node across the sandbox-attribute switch, and removing/adding
       * `sandbox` on a live node does not reliably re-scope the document.
       * A fresh node per mode loads cleanly under the new mode's rules.
       */}
      <iframe
        key={unsandboxed ? 'authored-unsandboxed' : 'inert'}
        ref={iframeRef}
        title={UI_TEXT.htmlPreviewIframeTitle}
        sandbox={unsandboxed ? undefined : 'allow-scripts'}
        srcDoc={unsandboxed ? unsandboxedBuild.srcdoc : result.srcdoc}
        onLoad={unsandboxed ? handleUnsandboxedLoad : undefined}
        className={classes.frame}
        data-testid="preview-iframe"
      />
    </Stack>
  )
}
