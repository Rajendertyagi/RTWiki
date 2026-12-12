import type { BlockNoteEditor } from '@blocknote/core'
import {
  ActionIcon,
  Button,
  Group,
  Select,
  Text,
  Textarea,
  Tooltip,
  useComputedColorScheme
} from '@mantine/core'
import { useDebouncedValue } from '@mantine/hooks'
import { notifications } from '@mantine/notifications'
import { PREVIEW_REBUILD_DEBOUNCE_MS } from '@rtwiki/shared/constants'
import {
  IconAspectRatio,
  IconCopy,
  IconDownload,
  IconPencil,
  IconPlayerPlay,
  IconRefresh
} from '@tabler/icons-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../../../config/index.js'
import { debugLog, safeHash } from '../../../diagnostics/debug-log.js'
import { useNearViewport } from '../../../hooks/use-near-viewport.js'
import { RTWIKI_SCROLL } from '../../../theme/registry.js'
import { ResizableBlockContainer } from './block-resize.js'
import { svgHasWhiteFullCanvasBackground } from './diagram-dark-adapt.js'
import { copySvgToClipboard, downloadSvgAsPng } from './diagram-export.js'
import { type DiagramLanguage, isDiagramLanguage, renderDiagramSvg } from './diagram-render.js'
import { DiagramTemplateBar } from './diagram-template-bar.js'
import { DiagramView } from './diagram-view.js'
import classes from './mermaid-block.module.css'
import type { renderMermaidSvg } from './mermaid-render.js'

/**
 * Shared preview-first view for Mermaid-backed blocks (Diagram, Mind Map).
 *
 * Normal view: the rendered (sanitized) SVG only, with a compact toolbar
 * (Edit and Fit/Actual). Edit view: a source editor on
 * the left and a LIVE rendered preview on the right — typing re-renders the
 * preview without requiring Apply. Apply commits the source through the editor
 * (so autosave sees an ordinary document change) and exits edit mode; Cancel
 * restores the last applied source. Render failures stay contained to the
 * preview column and never hide the source being edited.
 */

export interface MermaidBlockViewProps {
  blockId: string
  /** The block's current plain-text Mermaid source. */
  source: string
  blockType: 'diagram' | 'mindMap'
  editor: BlockNoteEditor
  /**
   * ProseMirror content binding for the plain-text source. Must stay mounted
   * in EVERY state (preview/editing/error) or the node view cannot attach
   * the document text; it is kept visually hidden because the rendered
   * diagram replaces the raw source in the user interface.
   */
  contentRef: (node: HTMLElement | null) => void
  /** Stored container width prop (px string, '' = auto). */
  width?: string
  /** Stored container height prop (px string, '' = auto). */
  height?: string
  /** Persists new container dimensions without disturbing other props. */
  onCommitSize?: (width: string, height: string) => void
  /** Diagram source language (stored block prop). Defaults to Mermaid. */
  language?: DiagramLanguage
  /** Persists a language switch without disturbing source or other props. */
  onCommitLanguage?: (language: DiagramLanguage) => void
  /**
   * The Mermaid renderer to use in tests. When absent, rendering goes
   * through `renderDiagramSvg` for the block's `language`.
   *
   * This exists so a test can drive the block's render *states* - committed,
   * in flight, errored - without replacing the renderer module process-wide.
   * A `mock.module` override of `mermaid-render.js` is global and, per Bun's own
   * documented behaviour, survives into every later test file: it made an
   * unrelated renderer test see the stub and fail depending on file order.
   * `attachMermaidDiagrams` takes its renderer the same way.
   */
  render?: typeof renderMermaidSvg
}

type RenderErrorCode = 'parse_error' | 'render_error'

const ERROR_MESSAGES: Record<RenderErrorCode, string> = {
  parse_error: UI_TEXT.diagramErrorTitle,
  render_error: UI_TEXT.diagramErrorTitle
}

export function MermaidBlockView({
  blockId,
  source,
  blockType,
  editor,
  contentRef,
  width = '',
  height = '',
  onCommitSize,
  language = 'mermaid',
  onCommitLanguage,
  render
}: MermaidBlockViewProps): JSX.Element {
  // Production renders dispatch on language; an injected test renderer wins.
  const effectiveRender = useCallback<typeof renderMermaidSvg>(
    (src, opts) => (render ? render(src, opts) : renderDiagramSvg(language, src, opts)),
    [language, render]
  )
  const colorScheme = useComputedColorScheme('light')
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState(source)
  const [committedSvg, setCommittedSvg] = useState<string | null>(null)
  const [errorCode, setErrorCode] = useState<RenderErrorCode | null>(null)
  const [errorDetail, setErrorDetail] = useState<string | null>(null)
  const [renderSeq, setRenderSeq] = useState(0)
  const [liveSvg, setLiveSvg] = useState<string | null>(null)
  const [liveError, setLiveError] = useState<RenderErrorCode | null>(null)
  const [liveErrorDetail, setLiveErrorDetail] = useState<string | null>(null)
  const [debouncedDraft] = useDebouncedValue(draft, PREVIEW_REBUILD_DEBOUNCE_MS)
  const [fit, setFit] = useState(true)
  // Bumped on every committed render so React remounts the SVG host and
  // re-applies dangerouslySetInnerHTML. Mermaid's render() removes the
  // previously injected <svg> element with the same deterministic id from the
  // document; when the new SVG string is identical React would otherwise skip
  // the DOM update, leaving the host empty while data-rendered stays true.
  const [committedRenderKey, setCommittedRenderKey] = useState(0)
  const [liveRenderKey, setLiveRenderKey] = useState(0)
  // Mirrors of the last successful SVGs, readable inside render callbacks
  // whose closures would otherwise hold a stale value. Retention (below)
  // decides from these whether a failed render has a valid diagram to keep.
  const committedSvgRef = useRef<string | null>(null)
  committedSvgRef.current = committedSvg
  const liveSvgRef = useRef<string | null>(null)
  liveSvgRef.current = liveSvg
  // Near-viewport gate for the committed render: a block below the fold does
  // not pay for a render nobody can see yet. Once near, it stays rendered.
  const { ref: previewRef, nearViewport } = useNearViewport<HTMLDivElement>()

  // Generation tokens: an older async render can never overwrite a newer
  // preview. Each render increments its own token; on resolution we apply the
  // result only when its token is still the latest requested.
  const committedGenRef = useRef(0)
  const liveGenRef = useRef(0)
  const latestSourceRef = useRef(source)
  latestSourceRef.current = source
  const wasEditingRef = useRef(false)

  // Committed preview (normal view) — re-renders on source/theme/retry.
  // Gated on near-viewport: below the fold the placeholder stands in and no
  // render starts; the first approach to the viewport starts it, once.
  // biome-ignore lint/correctness/useExhaustiveDependencies: renderSeq is the manual Retry trigger and is intentionally not read inside the effect
  useEffect(() => {
    if (!nearViewport) return
    const gen = ++committedGenRef.current
    const ac = new AbortController()
    setErrorCode(null)
    setErrorDetail(null)
    void effectiveRender(source, {
      theme: colorScheme === 'dark' ? 'dark' : 'default',
      blockId,
      blockType,
      signal: ac.signal
    }).then((result) => {
      if (gen !== committedGenRef.current) return
      if (result.ok) {
        setCommittedSvg(result.svg)
        setCommittedRenderKey((key) => key + 1)
      } else {
        // A cancelled render was superseded or unmounted: it is not a failure
        // and must not blank the diagram or raise an error.
        if (result.code === 'cancelled' || result.code === 'empty_source') return
        setErrorCode(result.code)
        setErrorDetail(result.detail ?? null)
        if (committedSvgRef.current !== null) {
          // Keep the last valid diagram on screen (dimmed, with the error
          // note under it) rather than blanking to the error box on every
          // half-typed invalid source. The remount key is bumped because
          // Mermaid's render() removes the previous SVG with the same
          // deterministic id from the DOM even when the new render fails —
          // without a remount the host would stay empty while state still
          // holds the retained SVG.
          setCommittedRenderKey((key) => key + 1)
        } else {
          setCommittedSvg(null)
        }
      }
    })
    return () => ac.abort()
  }, [source, colorScheme, renderSeq, blockId, blockType, effectiveRender, nearViewport])

  // Live preview (edit view) — re-renders on debounced draft/theme/retry.
  // Only runs while editing: the live render uses the same deterministic
  // Mermaid id as the committed render, and Mermaid's render() removes the
  // previous SVG with that id from the document. Running it while the committed
  // preview is visible would strip the committed SVG out of the DOM.
  // biome-ignore lint/correctness/useExhaustiveDependencies: renderSeq is the manual Retry trigger and is intentionally not read inside the effect
  useEffect(() => {
    if (!editing) return
    const gen = ++liveGenRef.current
    const ac = new AbortController()
    setLiveError(null)
    setLiveErrorDetail(null)
    void effectiveRender(debouncedDraft, {
      theme: colorScheme === 'dark' ? 'dark' : 'default',
      blockId,
      blockType,
      signal: ac.signal
    }).then((result) => {
      if (gen !== liveGenRef.current) return
      if (result.ok) {
        setLiveSvg(result.svg)
        setLiveRenderKey((key) => key + 1)
      } else {
        // Superseded or unmounted: not a failure, so keep whatever is shown.
        if (result.code === 'cancelled' || result.code === 'empty_source') return
        setLiveError(result.code)
        setLiveErrorDetail(result.detail ?? null)
        if (liveSvgRef.current !== null) {
          // Keep the last valid live preview visible (dimmed, error note
          // under it) while the draft is invalid, instead of flashing the
          // error box on every half-typed line. The remount key is bumped
          // for the same deterministic-id DOM-removal reason as the
          // committed preview above.
          setLiveRenderKey((key) => key + 1)
        } else {
          setLiveSvg(null)
        }
      }
    })
    return () => ac.abort()
  }, [editing, debouncedDraft, colorScheme, renderSeq, blockId, blockType, effectiveRender])

  // Leaving edit mode: a live render may have removed the committed SVG from
  // the DOM (same deterministic Mermaid id). Force the committed host to
  // remount so its SVG is re-inserted.
  useEffect(() => {
    if (wasEditingRef.current && !editing) {
      setCommittedRenderKey((key) => key + 1)
    }
    wasEditingRef.current = editing
  }, [editing])

  const startEditing = (): void => {
    setDraft(source)
    setEditing(true)
    debugLog('ui', 'ui_context_menu_action', { targetId: blockId, code: `${blockType}-edit` })
  }

  const apply = (): void => {
    setEditing(false)
    if (draft !== source) {
      editor.updateBlock({ id: blockId } as never, { content: draft } as never)
    }
    debugLog('ui', 'ui_context_menu_action', {
      targetId: blockId,
      code: `${blockType}-apply`,
      len: draft.length,
      hash: safeHash(draft)
    })
  }

  const cancel = (): void => {
    setDraft(source)
    setEditing(false)
  }

  const fitToggle = (
    <Tooltip label={fit ? UI_TEXT.diagramActualSizeLabel : UI_TEXT.diagramFitLabel}>
      <ActionIcon
        size="xs"
        variant="subtle"
        aria-label={fit ? UI_TEXT.diagramActualSizeLabel : UI_TEXT.diagramFitLabel}
        onClick={() => setFit((f) => !f)}
      >
        <IconAspectRatio size={14} />
      </ActionIcon>
    </Tooltip>
  )

  // Copy SVG / Download PNG, from the committed sanitized SVG state — the
  // same string on screen, for every language. Failures surface as a toast
  // and never throw into the editor; a clipboard refusal (permissions) is
  // the expected failure here, not an exceptional one.
  const copySvg = (): void => {
    if (committedSvg === null) return
    void copySvgToClipboard(committedSvg)
      .then(() => notifications.show({ message: UI_TEXT.diagramCopySvgSuccess }))
      .catch(() => notifications.show({ message: UI_TEXT.diagramCopySvgFailed, color: 'red' }))
  }

  const downloadPng = (): void => {
    if (committedSvg === null) return
    void downloadSvgAsPng(committedSvg, 'diagram.png')
      .then(() => notifications.show({ message: UI_TEXT.diagramDownloadPngSuccess }))
      .catch(() => notifications.show({ message: UI_TEXT.diagramDownloadPngFailed, color: 'red' }))
  }

  const copySvgButton = (
    <Tooltip label={UI_TEXT.diagramCopySvgLabel} position="top">
      <ActionIcon
        size="xs"
        variant="subtle"
        aria-label={UI_TEXT.diagramCopySvgLabel}
        disabled={committedSvg === null}
        onClick={copySvg}
        data-testid={`${blockType}-copy-svg`}
      >
        <IconCopy size={14} />
      </ActionIcon>
    </Tooltip>
  )

  const downloadPngButton = (
    <Tooltip label={UI_TEXT.diagramDownloadPngLabel} position="top">
      <ActionIcon
        size="xs"
        variant="subtle"
        aria-label={UI_TEXT.diagramDownloadPngLabel}
        disabled={committedSvg === null}
        onClick={downloadPng}
        data-testid={`${blockType}-download-png`}
      >
        <IconDownload size={14} />
      </ActionIcon>
    </Tooltip>
  )

  // The ProseMirror text host must exist in every state; visually hidden.
  const sourceHost = <div ref={contentRef} className={classes.hiddenSource} aria-hidden="true" />

  const renderSvg = (svg: string, renderKey: number, dimmed = false): JSX.Element => (
    <div
      key={renderKey}
      // No `--zoom-level` and no `.zoomHost`. Those belonged to a second, older zoom
      // that sized the diagram by changing a layout width; the diagram's zoom is now
      // `DiagramView`'s transform, which is the only view both surfaces use and the
      // only one whose overflow is reachable (see `diagram-view.module.css`). Two
      // zoom mechanisms on one block meant the block's scale depended on which
      // controls the reader happened to press.
      className={`${classes.svgHost} ${fit ? classes.fit : classes.actual}${
        language !== 'mermaid' ? ` ${classes.fitRenderer}` : ''
      }${
        language !== 'mermaid' && colorScheme === 'dark' && svgHasWhiteFullCanvasBackground(svg)
          ? ` ${classes.lightSurface}`
          : ''
      }${dimmed ? ` ${classes.retainedSvg}` : ''}`}
      data-testid={`${blockType}-svg`}
      // Sanitized by svg-sanitize.ts (script/handler/external-ref removal)
      // and Mermaid strict-mode DOMPurify before it reaches this state.
      // biome-ignore lint/security/noDangerouslySetInnerHtml: contained sanitized SVG rendering
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  )

  if (editing) {
    return (
      <div className={classes.editPane} data-testid={`${blockType}-edit`}>
        {sourceHost}
        <div className={classes.editSplit}>
          <div className={classes.editSource}>
            <Select
              size="xs"
              label={UI_TEXT.diagramLanguageLabel}
              value={language}
              onChange={(value) => {
                if (isDiagramLanguage(value)) onCommitLanguage?.(value)
              }}
              data={[
                { value: 'mermaid', label: UI_TEXT.diagramLanguageMermaid },
                { value: 'plantuml', label: UI_TEXT.diagramLanguagePlantuml },
                { value: 'graphviz', label: UI_TEXT.diagramLanguageGraphviz }
              ]}
              data-testid={`${blockType}-language-select`}
            />
            <Textarea
              value={draft}
              onChange={(event) => setDraft(event.currentTarget.value)}
              minRows={6}
              autosize
              maxRows={18}
              aria-label={blockType === 'diagram' ? UI_TEXT.diagramLabel : UI_TEXT.mindMapLabel}
              data-testid={`${blockType}-source-input`}
            />
            {blockType === 'diagram' ? (
              /* The same bar the Diagram page uses, rather than a second,
                 different picker. Two ways to choose a template in one
                 application is the kind of inconsistency that has to be
                 remembered rather than discovered, and this way the block also
                 gets the variants (Flowchart's four directions) for free.
                 Filtered to the block's own language, so a PlantUML block is
                 offered PlantUML templates and never Mermaid ones. */
              <DiagramTemplateBar
                language={language}
                onPick={(source) => {
                  setDraft(source)
                  debugLog('ui', 'ui_context_menu_action', {
                    targetId: blockId,
                    code: 'diagram-template-pick'
                  })
                }}
              />
            ) : null}
            <div className={classes.editActions}>
              <Button
                size="compact-xs"
                variant="filled"
                leftSection={<IconPlayerPlay size={12} />}
                onClick={apply}
                data-testid={`${blockType}-apply`}
              >
                {UI_TEXT.diagramApplyLabel}
              </Button>
              <Button
                size="compact-xs"
                variant="subtle"
                onClick={cancel}
                data-testid={`${blockType}-cancel`}
              >
                {UI_TEXT.cancelButton}
              </Button>
            </div>
          </div>
          <div className={classes.editPreview}>
            <Group gap={4} wrap="nowrap" className={classes.previewToolbar}>
              {fitToggle}
            </Group>
            {liveSvg !== null ? (
              <div className={`${classes.previewScroll} ${RTWIKI_SCROLL}`}>
                {renderSvg(liveSvg, liveRenderKey, liveError !== null)}
                {liveError !== null ? (
                  <div className={classes.retainedError} data-testid={`${blockType}-error-note`}>
                    <Text size="xs" c="red" role="alert">
                      {ERROR_MESSAGES[liveError]}
                    </Text>
                    {liveErrorDetail !== null ? (
                      <Text size="xs" c="red">
                        {liveErrorDetail}
                      </Text>
                    ) : null}
                  </div>
                ) : null}
              </div>
            ) : liveError !== null ? (
              <>
                <Text size="sm" c="red" className={classes.previewError} role="alert">
                  {ERROR_MESSAGES[liveError]}
                </Text>
                {liveErrorDetail !== null ? (
                  <Text size="xs" c="red" mt={4}>
                    {liveErrorDetail}
                  </Text>
                ) : null}
              </>
            ) : (
              <Text size="xs" c="dimmed" role="status">
                …
              </Text>
            )}
          </div>
        </div>
      </div>
    )
  }

  // The full error box is only for a block that has never rendered: with a
  // retained valid SVG the preview below stays up (dimmed, error note under
  // it) instead of blanking the diagram the reader was just looking at.
  if (errorCode !== null && committedSvg === null) {
    return (
      <div className={classes.errorPane} data-testid={`${blockType}-error`}>
        {sourceHost}
        <Text size="sm" c="red">
          {ERROR_MESSAGES[errorCode]}
        </Text>
        {errorDetail !== null ? (
          <Text size="xs" c="red">
            {errorDetail}
          </Text>
        ) : null}
        <div className={classes.editActions}>
          <Button
            size="compact-xs"
            variant="light"
            leftSection={<IconRefresh size={12} />}
            onClick={() => setRenderSeq((seq) => seq + 1)}
            data-testid={`${blockType}-retry`}
          >
            {UI_TEXT.diagramRetryLabel}
          </Button>
          <Button
            size="compact-xs"
            variant="subtle"
            onClick={startEditing}
            data-testid={`${blockType}-edit-button`}
          >
            {UI_TEXT.diagramEditLabel}
          </Button>
        </div>
      </div>
    )
  }

  return (
    <div
      ref={previewRef}
      className={classes.previewPane}
      data-testid={`${blockType}-preview`}
      data-rendered={committedSvg !== null}
      /*
       * This pane is the Rich Note's declared width boundary. Its content box is the
       * note's text column, and that is what bounds a block here.
       * `blockWidthBoundary` reads this attribute rather than guessing from layout CSS —
       * see `BLOCK_WIDTH_BOUNDARY_ATTR` in `block-resize.tsx`.
       */
      data-block-width-boundary=""
    >
      {sourceHost}
      <Text size="xs" fw={600} className={classes.caption} data-testid={`${blockType}-caption`}>
        {blockType === 'diagram' ? UI_TEXT.diagramLabel : UI_TEXT.mindMapLabel}
      </Text>
      <Group gap={4} wrap="nowrap" className={classes.previewToolbar}>
        {fitToggle}
        {copySvgButton}
        {downloadPngButton}
        <Tooltip label={UI_TEXT.diagramEditLabel} position="top">
          <ActionIcon
            className={classes.editButton}
            variant="subtle"
            size="sm"
            aria-label={UI_TEXT.diagramEditLabel}
            onClick={startEditing}
            data-testid={`${blockType}-edit-button`}
          >
            <IconPencil size={14} />
          </ActionIcon>
        </Tooltip>
      </Group>
      {committedSvg !== null ? (
        <ResizableBlockContainer
          width={width}
          height={height}
          onCommit={onCommitSize ?? (() => undefined)}
          testIdPrefix={blockType}
        >
          <div className={`${classes.previewScroll} ${RTWIKI_SCROLL}`}>
            {/* The diagram's own view — zoom, pan, reset, full screen — is the same
             * component the Diagram page uses, so the two surfaces cannot drift apart
             * again. It is separate from the block's size: these move the picture,
             * the corner handle changes the box, and neither affects the other.
             *
             * Its test ids are prefixed `note-view` rather than the block type so they
             * cannot collide with the block's own `diagram-` prefixed controls. It used
             * to matter more than that: a retired `mindMap` block carried a second,
             * toolbar zoom addressed as `mindMap-zoom-in`, and the two sets landed on
             * one id. That second zoom is gone — `DiagramView` is the only view. */}
            <DiagramView testIdPrefix="note-view">
              {renderSvg(committedSvg, committedRenderKey, errorCode !== null)}
            </DiagramView>
          </div>
        </ResizableBlockContainer>
      ) : (
        /* Below-fold placeholder: a real height, so the block does not jump
           when the render lands. It sits outside DiagramView, so it never
           feeds zoom measurement — DiagramView wraps only rendered content. */
        <Text
          size="xs"
          c="dimmed"
          role="status"
          className={classes.pendingPlaceholder}
          data-testid={`${blockType}-pending`}
        >
          …
        </Text>
      )}
      {errorCode !== null && committedSvg !== null ? (
        <div className={classes.retainedError} data-testid={`${blockType}-error-note`}>
          <Text size="xs" c="red" role="alert">
            {ERROR_MESSAGES[errorCode]}
          </Text>
          {errorDetail !== null ? (
            <Text size="xs" c="red">
              {errorDetail}
            </Text>
          ) : null}
          <div className={classes.editActions}>
            <Button
              size="compact-xs"
              variant="light"
              leftSection={<IconRefresh size={12} />}
              onClick={() => setRenderSeq((seq) => seq + 1)}
              data-testid={`${blockType}-retry`}
            >
              {UI_TEXT.diagramRetryLabel}
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  )
}
