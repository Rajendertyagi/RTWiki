import { openSearchPanel } from '@codemirror/search'
import { Alert, Button, Group, Select, Stack, Text } from '@mantine/core'
import { RENDER_COMPILE_DEBOUNCE_MS } from '@rtwiki/shared/constants'
import type { Page } from '@rtwiki/shared/contracts/pages'
import {
  createEmptyRenderContent,
  parseRenderContent,
  type RenderLanguage,
  type RenderPageContent,
  serializeRenderContent
} from '@rtwiki/shared/schemas/render-content'
import { IconEye, IconPencil } from '@tabler/icons-react'
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ActiveContentBadge } from '../../components/active-content-badge.js'
import { EmptyState } from '../../components/workspace-state.js'
import { UI_TEXT } from '../../config/index.js'
import { updatePage } from '../../services/pages-api.js'
import { CodeEditor } from '../html-editor/code-editor.js'
import { formatSource, hasFormatter } from '../html-editor/format-source.js'
import { createSourceCapabilities } from '../html-editor/source-capabilities.js'
import type { EditorStatus, UseCodeMirrorResult } from '../html-editor/use-codemirror.js'
import type { AutosaveConflictHandle } from '../pages/use-workspace-conflict.js'
import { useAutosave } from '../rich-editor/use-autosave.js'
import { createCapabilityNotifier, type EditorCapabilities } from '../workspace/capabilities.js'
import { setWordWrap, useEditorPreferences } from '../workspace/editor-preferences.js'
import type { StatusSaveState } from '../workspace/save-state.js'
import { isAutosaveDirty, mapAutosaveStatus } from '../workspace/save-state.js'
import { compileRenderSource } from './compiler.js'
import { RenderErrorBoundary } from './render-error-boundary.js'
import { RenderMount, type RenderRequestOp } from './render-mount.js'
import classes from './render-note.module.css'

/**
 * Full-page workspace for the JSX Note (Render Note) type.
 *
 * R-B: the JSX lives directly in this page's `content.source`. There is no
 * companion Code Note, no link/source dropdown, no "Run as" selector and no
 * manual Refresh. One "Enable rendering" toggle is published to the shared
 * toolbar; source edits recompile automatically after a short debounce and the
 * main-app mount updates without any further click. Own-code trust
 * (ADR-048): the compiled JSX runs in the main app, enabled by default, with
 * `content.enabled` as the per-note disable switch.
 */

export interface RenderNoteWorkspaceProps {
  pageId: string
  storedContent: string
  pageTitle: string
  readOnly?: boolean
  onAutosaveHandle?: (handle: AutosaveConflictHandle | null) => void
  onLocalEdit?: () => void
  onSaveContent?: (id: string, content: string) => Promise<Page | boolean>
  onFlushRef?: (fn: (() => Promise<boolean>) | null) => void
  onSaveStateChange?: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
  onToolbarTrailingReady?: (node: ReactNode | null) => void
  onCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  onEditorStatusChange?: (status: EditorStatus) => void
}

interface InitialContent {
  content: RenderPageContent | null
  raw: string
}

export default function RenderNoteWorkspace({
  pageId,
  storedContent,
  pageTitle,
  readOnly = false,
  onAutosaveHandle,
  onLocalEdit,
  onSaveContent,
  onFlushRef,
  onSaveStateChange,
  onCreatePage,
  onToolbarTrailingReady,
  onCapabilitiesReady,
  onEditorStatusChange
}: RenderNoteWorkspaceProps): JSX.Element {
  const initial = useMemo<InitialContent>(() => {
    if (storedContent.trim() === '') {
      return { content: createEmptyRenderContent(), raw: '' }
    }
    const parsed = parseRenderContent(storedContent)
    return parsed.ok ? { content: parsed.content, raw: '' } : { content: null, raw: storedContent }
  }, [storedContent])

  const [content, setContent] = useState<RenderPageContent>(
    initial.content ?? createEmptyRenderContent()
  )
  const [notice, setNotice] = useState<string | null>(null)
  // Reading first: the rendered output is the default; Edit reveals the source.
  const [viewMode, setViewMode] = useState<'preview' | 'edit'>('preview')
  const [compiled, setCompiled] = useState<{ code: string; error: string | null }>({
    code: '',
    error: null
  })
  const [fontSize, setFontSize] = useState<number>(14)
  const [formatError, setFormatError] = useState<string | null>(null)
  const [stats, setStats] = useState<EditorStatus>({
    line: 1,
    column: 1,
    selectedChars: 0,
    formatError: null
  })
  const getViewRef = useRef<UseCodeMirrorResult['getView'] | null>(null)
  const editorPrefs = useEditorPreferences()

  const handleSave = useCallback(
    async (id: string, serialized: string): Promise<void> => {
      if (onSaveContent) {
        const ok = await onSaveContent(id, serialized)
        if (ok === false) throw new Error('Failed to save')
        return
      }
      await updatePage(id, { content: serialized })
    },
    [onSaveContent]
  )

  const {
    status,
    error,
    notifyEdit,
    flush,
    save,
    setPaused,
    waitForIdle,
    acknowledgeOrDiscardRevision,
    getCurrentRevision,
    getPendingSnapshot
  } = useAutosave({ pageId, onSave: handleSave })

  useEffect(() => {
    onAutosaveHandle?.({
      setPaused,
      waitForIdle,
      acknowledgeOrDiscardRevision,
      getCurrentRevision,
      getPendingSnapshot
    })
    return () => onAutosaveHandle?.(null)
  }, [
    onAutosaveHandle,
    setPaused,
    waitForIdle,
    acknowledgeOrDiscardRevision,
    getCurrentRevision,
    getPendingSnapshot
  ])

  useEffect(() => {
    const saveState = mapAutosaveStatus(
      status === 'error'
        ? 'error'
        : status === 'saving'
          ? 'saving'
          : isAutosaveDirty(status)
            ? 'dirty'
            : 'saved'
    )
    onSaveStateChange?.({
      isDirty: isAutosaveDirty(status),
      saveState,
      error: status === 'error' ? error : null
    })
  }, [status, error, onSaveStateChange])

  useEffect(() => {
    onFlushRef?.(flush)
    return () => {
      onFlushRef?.(null)
    }
  }, [flush, onFlushRef])

  useEffect(() => {
    onEditorStatusChange?.({ ...stats, formatError })
  }, [stats, formatError, onEditorStatusChange])

  const commit = useCallback(
    (next: RenderPageContent): void => {
      setContent(next)
      setFormatError(null)
      onLocalEdit?.()
      notifyEdit(serializeRenderContent(next))
    },
    [notifyEdit, onLocalEdit]
  )

  const commitSource = useCallback(
    (source: string): void => {
      commit({ ...content, source })
    },
    [commit, content]
  )

  const toggleEnabled = useCallback((): void => {
    commit({ ...content, enabled: !content.enabled })
  }, [commit, content])

  const commitLanguage = useCallback(
    (language: string | null): void => {
      if (language !== 'jsx' && language !== 'tsx') return
      commit({ ...content, language: language as RenderLanguage })
    },
    [commit, content]
  )

  // Automatic, debounced recompilation. The mount rebuilds from `code`, so no
  // Refresh control is needed: a valid edit reaches the preview on its own.
  useEffect(() => {
    if (content.source.trim() === '') {
      setCompiled({ code: '', error: null })
      return
    }
    let cancelled = false
    const timer = setTimeout(() => {
      void compileRenderSource(content.source, content.mode, content.language).then((result) => {
        if (cancelled) return
        setCompiled(
          result.ok ? { code: result.code, error: null } : { code: '', error: result.error }
        )
      })
    }, RENDER_COMPILE_DEBOUNCE_MS)
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [content.source, content.mode, content.language])

  const handleRequest = useCallback(
    async (
      op: RenderRequestOp,
      payload: Record<string, unknown>
    ): Promise<{ ok: boolean; value?: unknown }> => {
      if (op === 'readNote') {
        return { ok: true, value: { id: pageId, title: pageTitle } }
      }
      if (op === 'showMessage') {
        const message = typeof payload.message === 'string' ? payload.message : ''
        setNotice(message)
        return { ok: true }
      }
      if (op === 'createNote') {
        const title = typeof payload.title === 'string' ? payload.title : ''
        if (title.length === 0 || typeof window.confirm !== 'function') return { ok: false }
        if (!window.confirm(UI_TEXT.renderNoteCreateConfirm)) return { ok: false }
        if (!onCreatePage) return { ok: false }
        try {
          const created = await onCreatePage(title)
          return created ? { ok: true, value: { id: created.id } } : { ok: false }
        } catch {
          return { ok: false }
        }
      }
      return { ok: false }
    },
    [onCreatePage, pageId, pageTitle]
  )

  /*
   * The unified source-editor capabilities — the same adapter the HTML and
   * Code surfaces use, so the JSX toolbar is no longer an empty bar with only
   * trailing controls. Format is declared only where a formatter is wired
   * (jsx/tsx both are); Fullscreen is not declared because this surface has
   * no overlay. Find/replace open CodeMirror's own search panel.
   */
  const handleFormat = useCallback(async (): Promise<void> => {
    const view = getViewRef.current?.()
    if (!view || !hasFormatter(content.language)) return
    const result = await formatSource(content.language, view.state.doc.toString())
    if (!result.ok) {
      setFormatError(result.error)
      return
    }
    setFormatError(null)
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: result.formatted },
      userEvent: 'input.format'
    })
  }, [content.language])

  const capabilityNotifier = useMemo(createCapabilityNotifier, [])
  const handleViewAccessor = useCallback(
    (getView: UseCodeMirrorResult['getView']): void => {
      getViewRef.current = getView
      capabilityNotifier.notify()
    },
    [capabilityNotifier]
  )
  const capabilities = useMemo(
    () => ({
      ...createSourceCapabilities({
        getView: () => getViewRef.current?.() ?? null,
        onFormat: hasFormatter(content.language) ? () => void handleFormat() : undefined,
        wordWrap: editorPrefs.wordWrap,
        onToggleWordWrap: () => setWordWrap(!editorPrefs.wordWrap),
        fontSize,
        onFontSizeChange: setFontSize,
        onSaveNow: () => void save(),
        onOpenFind: () => {
          const view = getViewRef.current?.()
          if (view) openSearchPanel(view)
        },
        onOpenReplace: () => {
          const view = getViewRef.current?.()
          if (view) openSearchPanel(view)
        }
      }),
      subscribe: capabilityNotifier.subscribe
    }),
    [capabilityNotifier, content.language, editorPrefs.wordWrap, fontSize, handleFormat, save]
  )

  // Publish without withdrawing on identity change (null only on unmount):
  // cleanup-on-change flashed the skeleton row on every identity change.
  useEffect(() => {
    onCapabilitiesReady?.(capabilities)
  }, [capabilities, onCapabilitiesReady])
  useEffect(() => () => onCapabilitiesReady?.(null), [onCapabilitiesReady])

  // The active-content control, the language choice and the Edit/Preview view
  // switch live in the shared toolbar, not the body.
  const toolbarTrailing = useMemo(
    () => (
      <Group gap="xs" wrap="nowrap">
        <Button
          size="xs"
          variant="subtle"
          leftSection={viewMode === 'preview' ? <IconPencil size={14} /> : <IconEye size={14} />}
          onClick={() => setViewMode(viewMode === 'preview' ? 'edit' : 'preview')}
          data-testid="render-view-toggle"
          aria-pressed={viewMode === 'edit'}
        >
          {viewMode === 'preview' ? UI_TEXT.editLabel : UI_TEXT.previewLabel}
        </Button>
        <Select
          size="xs"
          w={92}
          value={content.language}
          onChange={commitLanguage}
          data={[
            { value: 'jsx', label: 'JSX' },
            { value: 'tsx', label: 'TSX' }
          ]}
          aria-label={UI_TEXT.renderNoteLanguageLabel}
          data-testid="render-note-language"
          allowDeselect={false}
        />
        <ActiveContentBadge
          entries={[
            {
              id: 'render',
              label: UI_TEXT.renderNoteEnableRendering,
              enabled: content.enabled,
              onToggle: toggleEnabled
            }
          ]}
          summary={content.enabled ? UI_TEXT.renderNoteActiveOn : UI_TEXT.renderNoteActiveOff}
          label={UI_TEXT.activeContentBadgeLabel}
          testId="render-active-content-badge"
        />
      </Group>
    ),
    [content.enabled, content.language, toggleEnabled, commitLanguage, viewMode]
  )

  useEffect(() => {
    onToolbarTrailingReady?.(toolbarTrailing)
  }, [toolbarTrailing, onToolbarTrailingReady])
  useEffect(() => () => onToolbarTrailingReady?.(null), [onToolbarTrailingReady])

  if (initial.content === null) {
    return (
      <Stack gap="sm" p="md" data-testid="render-note-workspace">
        <Alert color="red" variant="light">
          {UI_TEXT.renderNoteParseError}
        </Alert>
        <Text component="pre" className={classes.raw} data-testid="render-note-preserved-raw">
          {initial.raw}
        </Text>
      </Stack>
    )
  }

  return (
    <Stack gap="xs" p="md" className={classes.root} data-testid="render-note-workspace">
      {/*
       * One outer container in both views: the editor pane is shown/hidden by
       * CSS class only, so switching never remounts the preview frame and the
       * CodeMirror undo history, caret and scroll survive.
       */}
      <div className={`${classes.split} ${viewMode === 'preview' ? classes.splitPreviewOnly : ''}`}>
        <div
          className={`${classes.editorPane} ${viewMode === 'preview' ? classes.editorPaneHidden : ''}`}
          data-testid="render-note-source-editor"
        >
          <CodeEditor
            value={content.source}
            onChange={commitSource}
            language={content.language}
            label={UI_TEXT.renderNoteSourceLabel}
            placeholder={UI_TEXT.renderNoteSourcePlaceholder}
            wordWrap={editorPrefs.wordWrap}
            fontSize={fontSize}
            readOnly={readOnly}
            onStatsChange={(next) => {
              setStats((prev) => ({ ...prev, ...next }))
              capabilityNotifier.notify()
            }}
            onViewAccessor={handleViewAccessor}
          />
        </div>

        <div className={classes.previewPane} data-testid="render-note-preview">
          {compiled.error !== null ? (
            <Alert color="red" variant="light" title={UI_TEXT.renderNoteCompileErrorTitle}>
              <Text component="pre" className={classes.raw} data-testid="render-note-compile-error">
                {compiled.error}
              </Text>
            </Alert>
          ) : null}

          {notice !== null ? (
            <Alert variant="light" data-testid="render-note-notice">
              {notice}
            </Alert>
          ) : null}

          {compiled.error !== null ? null : !content.enabled ? (
            <Alert color="gray" variant="light" data-testid="render-note-disabled-cta">
              <Stack gap="xs" align="flex-start">
                <Text size="sm">{UI_TEXT.renderFrameDisabled}</Text>
                <Button size="xs" variant="light" onClick={toggleEnabled}>
                  {UI_TEXT.renderNoteEnableRendering}
                </Button>
              </Stack>
            </Alert>
          ) : content.source.trim() === '' ? (
            <EmptyState title={UI_TEXT.renderNoteEmptyPreview} testId="render-note-empty-preview" />
          ) : (
            <RenderErrorBoundary key={compiled.code}>
              <RenderMount
                code={compiled.code}
                mode={content.mode}
                enabled={content.enabled}
                onRequest={handleRequest}
              />
            </RenderErrorBoundary>
          )}
        </div>
      </div>
    </Stack>
  )
}
