import { openSearchPanel } from '@codemirror/search'
import {
  ActionIcon,
  Alert,
  Group,
  Select,
  Stack,
  Text,
  Tooltip,
  useComputedColorScheme
} from '@mantine/core'
import {
  CODE_CONTENT_VERSION_LATEST,
  CODE_PLAIN_TEXT_LANGUAGE,
  type CodePageContent,
  createEmptyCodeContent,
  parseCodeContent,
  serializeCodeContent
} from '@rtwiki/shared/schemas/code-content'
import { IconEye, IconPencil } from '@tabler/icons-react'
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { updatePage } from '../../services/pages-api.js'
import { RTWIKI_SCROLL } from '../../theme/registry.js'
import { CodeEditor } from '../html-editor/code-editor.js'
import { formatSource, hasFormatter } from '../html-editor/format-source.js'
import { createSourceCapabilities } from '../html-editor/source-capabilities.js'
import type { EditorStatus, UseCodeMirrorResult } from '../html-editor/use-codemirror.js'
import { useAutosave } from '../rich-editor/use-autosave.js'
import type { EditorCapabilities } from '../workspace/capabilities.js'
import { setWordWrap, useEditorPreferences } from '../workspace/editor-preferences.js'
import {
  isAutosaveDirty,
  mapAutosaveStatus,
  type StatusSaveState
} from '../workspace/save-state.js'
import { hasEditingGrammar, resolveEditorLanguage } from './code-editor-language.js'
import classes from './code-note-workspace.module.css'
import { CODE_LANGUAGES, type CodeColorScheme, resolveCodeLanguage } from './code-registry.js'
import { detectCodeLanguage, shouldApplyDetection } from './language-detection.js'
import { highlightToTokens } from './shiki-service.js'

/**
 * Dedicated full-page workspace for the Code Note type.
 *
 * The stored document is `{version:1, language, source}`. `source` is the
 * author's verbatim text: it is edited in a CodeMirror pane (with a grammar
 * only where one exists) and autosaved through the shared controller. The
 * read-only preview is rendered by the one Shiki service. Nothing here ever
 * evaluates the source — no `eval`, no script injection, no iframe execution.
 */
export interface CodeNoteWorkspaceProps {
  pageId: string
  storedContent: string
  createdDate?: string
  updatedDate?: string
  onSaveContent?: (id: string, content: string) => Promise<boolean>
  onFlushRef?: (fn: (() => Promise<boolean>) | null) => void
  onSaveStateChange?: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  onEditorStatusChange?: (status: EditorStatus) => void
  /** Hands this surface's editing capabilities to the shared toolbar row. */
  onCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  /** Hands the Edit/Preview/Language/Indent controls to the toolbar trailing slot. */
  onViewSwitchReady?: (node: ReactNode | null) => void
}

interface InitialContent {
  /** Null only for malformed stored JSON; the raw text is preserved separately. */
  content: CodePageContent | null
  raw: string
}

const INDENT_OPTIONS = [
  { value: '  ', label: UI_TEXT.codeIndentTwoSpaces },
  { value: '    ', label: UI_TEXT.codeIndentFourSpaces },
  { value: '\t', label: UI_TEXT.codeIndentTab }
] as const

export default function CodeNoteWorkspace({
  pageId,
  storedContent,
  createdDate: _createdDate,
  updatedDate: _updatedDate,
  onSaveContent,
  onFlushRef,
  onSaveStateChange,
  onEditorStatusChange,
  onCapabilitiesReady,
  onViewSwitchReady
}: CodeNoteWorkspaceProps): JSX.Element {
  /*
   * A freshly created Code Note has empty content (the create dialog writes no
   * body). Treat that as a new empty document rather than a parse failure, so
   * creating a Code Note never opens an error screen.
   */
  const initial = useMemo<InitialContent>(() => {
    if (storedContent.trim() === '') {
      return { content: createEmptyCodeContent(), raw: '' }
    }
    const parsed = parseCodeContent(storedContent)
    return parsed.ok ? { content: parsed.content, raw: '' } : { content: null, raw: storedContent }
  }, [storedContent])

  const [source, setSource] = useState(initial.content?.source ?? '')
  const [language, setLanguage] = useState(initial.content?.language ?? CODE_PLAIN_TEXT_LANGUAGE)
  // Once the user picks a language, detection never runs again for this note.
  const languageTouchedRef = useRef(false)
  const [mode, setMode] = useState<'edit' | 'preview'>('edit')
  const [indentUnit, setIndentUnit] = useState<string>('  ')
  const [fontSize, setFontSize] = useState<number>(14)
  const [formatError, setFormatError] = useState<string | null>(null)
  const [stats, setStats] = useState<EditorStatus>({
    line: 1,
    column: 1,
    selectedChars: 0,
    formatError: null
  })

  const editorPrefs = useEditorPreferences()
  const colorScheme = useComputedColorScheme('light')
  const codeColorScheme: CodeColorScheme = colorScheme === 'dark' ? 'dark' : 'light'

  /*
   * A ref holding the view accessor, not the view: CodeMirror mounts after the
   * toolbar row renders and may remount, so a stored view would be detached.
   */
  const getViewRef = useRef<UseCodeMirrorResult['getView'] | null>(null)
  const editorLanguage = resolveEditorLanguage(language)

  const handleSave = useCallback(
    async (pid: string, content: string): Promise<void> => {
      if (onSaveContent) {
        const ok = await onSaveContent(pid, content)
        if (!ok) throw new Error('Failed to save')
        return
      }
      await updatePage(pid, { content })
    },
    [onSaveContent]
  )

  const { status, error, notifyEdit, flush, save } = useAutosave({ pageId, onSave: handleSave })

  useEffect(() => {
    onSaveStateChange?.({
      isDirty: isAutosaveDirty(status),
      saveState: mapAutosaveStatus(status),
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

  /*
   * One commit path for both source and language edits. Serializing here means
   * the autosave payload is always a canonical document, and the exact source
   * string survives the round-trip untouched.
   */
  const commit = useCallback(
    (nextSource: string, nextLanguage: string): void => {
      setSource(nextSource)
      setLanguage(nextLanguage)
      // A stale format failure must not outlive the edit that supersedes it.
      setFormatError(null)
      notifyEdit(
        serializeCodeContent({
          version: CODE_CONTENT_VERSION_LATEST,
          language: nextLanguage,
          source: nextSource
        })
      )
    },
    [notifyEdit]
  )

  /*
   * Detect the language once when the note opens.
   *
   * The stored language is only corrected when it cannot be trusted (plain
   * text/unknown, no grammar, or JSON that the content provably is not); a
   * manual choice is never second-guessed, and detection never runs again.
   * The corrected value rides the normal autosave, so it is saved with the note.
   */
  const detectionDoneRef = useRef(false)
  // biome-ignore lint/correctness/useExhaustiveDependencies: mount-only detection; later source edits and manual choices are the user's
  useEffect(() => {
    if (detectionDoneRef.current) return
    detectionDoneRef.current = true
    if (languageTouchedRef.current) return
    const stored = resolveCodeLanguage(language) ?? language
    const detected = detectCodeLanguage(source, stored)
    if (detected === null) return
    if (!shouldApplyDetection(stored, detected, source, hasEditingGrammar)) return
    commit(source, detected)
  }, [])

  /*
   * The unified source-editor capabilities — the same adapter the HTML page
   * uses, so Code, HTML and Render toolbars cannot drift apart. Format is
   * declared only where a formatter is wired for the current language;
   * Fullscreen is not declared because this surface has no overlay (a button
   * without one would strand the reader). Find/replace open CodeMirror's own
   * search panel, which hosts both.
   */
  const handleFormat = useCallback(async (): Promise<void> => {
    const view = getViewRef.current?.()
    if (!view || !editorLanguage || !hasFormatter(editorLanguage)) return
    const result = await formatSource(editorLanguage, view.state.doc.toString())
    if (!result.ok) {
      setFormatError(result.error)
      return
    }
    setFormatError(null)
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: result.formatted },
      userEvent: 'input.format'
    })
  }, [editorLanguage])

  const capabilities = useMemo(
    () =>
      createSourceCapabilities({
        getView: () => getViewRef.current?.() ?? null,
        onFormat:
          editorLanguage && hasFormatter(editorLanguage) ? () => void handleFormat() : undefined,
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
    [editorPrefs.wordWrap, fontSize, editorLanguage, handleFormat, save]
  )

  useEffect(() => {
    onCapabilitiesReady?.(capabilities)
    return () => onCapabilitiesReady?.(null)
  }, [capabilities, onCapabilitiesReady])

  const languageOptions = useMemo(
    () => [
      { value: CODE_PLAIN_TEXT_LANGUAGE, label: UI_TEXT.codePlainTextOption },
      ...CODE_LANGUAGES.map((entry) => ({ value: entry.id, label: entry.label }))
    ],
    []
  )

  /*
   * Compact view controls for the shared toolbar's trailing slot.
   *
   * They used to be a wrapping `Group` of two *labelled* selects and two
   * text buttons. The labels made each select 36px tall and the group wrapped
   * to three rows, which grew the shared bar to 58px/123px and pushed it above
   * the tab strip (F1). Labels now live in tooltips and the selects are the
   * compact size, so all four controls sit in the one fixed-height row. The
   * shell measures this group and reserves its width before splitting the
   * formatting controls, so it stays on-screen at both viewports.
   */
  useEffect(() => {
    onViewSwitchReady?.(
      <Group gap="xs" wrap="nowrap">
        <Tooltip label={UI_TEXT.codeLanguageLabel} position="bottom">
          <Select
            size="xs"
            aria-label={UI_TEXT.codeLanguageLabel}
            data={languageOptions}
            value={language}
            onChange={(value) => {
              languageTouchedRef.current = true
              commit(source, value ?? CODE_PLAIN_TEXT_LANGUAGE)
            }}
            allowDeselect={false}
            data-testid="code-note-language"
          />
        </Tooltip>
        <Tooltip label={UI_TEXT.codeEditLabel} position="bottom">
          <ActionIcon
            variant={mode === 'edit' ? 'filled' : 'subtle'}
            color={mode === 'edit' ? 'blue' : undefined}
            aria-label={UI_TEXT.codeEditLabel}
            aria-pressed={mode === 'edit'}
            onClick={() => setMode('edit')}
            data-testid="code-note-edit-button"
          >
            <IconPencil size={14} />
          </ActionIcon>
        </Tooltip>
        <Tooltip label={UI_TEXT.codePreviewLabel} position="bottom">
          <ActionIcon
            variant={mode === 'preview' ? 'filled' : 'subtle'}
            color={mode === 'preview' ? 'blue' : undefined}
            aria-label={UI_TEXT.codePreviewLabel}
            aria-pressed={mode === 'preview'}
            onClick={() => setMode('preview')}
            data-testid="code-note-preview-button"
          >
            <IconEye size={14} />
          </ActionIcon>
        </Tooltip>
        <Tooltip label={UI_TEXT.codeIndentLabel} position="bottom">
          <Select
            size="xs"
            aria-label={UI_TEXT.codeIndentLabel}
            data={INDENT_OPTIONS}
            value={indentUnit}
            onChange={(value) => setIndentUnit(value ?? '  ')}
            allowDeselect={false}
            data-testid="code-note-indent"
          />
        </Tooltip>
      </Group>
    )
    return () => onViewSwitchReady?.(null)
  }, [commit, indentUnit, language, languageOptions, mode, onViewSwitchReady, source])

  /*
   * The preview is derived, never stored. `highlightToTokens` is the one Shiki
   * entry point and is total: an unknown language or a failed grammar returns
   * `plain`, which is rendered as escaped React text rather than HTML.
   */
  const [preview, setPreview] = useState<{ html: string | null; reason: string | null }>({
    html: null,
    reason: null
  })
  useEffect(() => {
    if (mode !== 'preview') return
    let cancelled = false
    void highlightToTokens(source, language, codeColorScheme).then((outcome) => {
      if (cancelled) return
      setPreview(
        outcome.kind === 'highlighted'
          ? { html: outcome.html, reason: null }
          : { html: null, reason: outcome.reason }
      )
    })
    return () => {
      cancelled = true
    }
  }, [mode, source, language, codeColorScheme])

  if (initial.content === null) {
    // Malformed stored content is never overwritten and never executed. The
    // original bytes are shown verbatim so nothing is silently lost.
    return (
      <Stack gap="sm" p="md" data-testid="code-note-workspace">
        <Alert color="red" variant="light">
          {UI_TEXT.codeParseError}
        </Alert>
        <Text component="pre" className={classes.raw} data-testid="code-note-preserved-raw">
          {initial.raw}
        </Text>
      </Stack>
    )
  }

  return (
    <Stack gap="xs" p="md" className={classes.root} data-testid="code-note-workspace">
      {!hasEditingGrammar(language) ? (
        <Text size="xs" c="dimmed" data-testid="code-note-grammar-hint">
          {UI_TEXT.codeGrammarFallbackHint}
        </Text>
      ) : null}

      {/*
       * Both panes stay mounted; the inactive one is hidden by CSS class only,
       * so the editor's undo history, caret and scroll survive a Preview
       * round trip and the toolbar commands stay live in both views — the
       * same pattern the HTML and Render workspaces use.
       */}
      <div
        className={`${classes.editorPane} ${mode === 'preview' ? classes.editorPaneHidden : ''}`}
      >
        <CodeEditor
          value={source}
          onChange={(value) => commit(value, language)}
          language={editorLanguage ?? 'plaintext'}
          label={UI_TEXT.codeEditorLabel}
          wordWrap={editorPrefs.wordWrap}
          fontSize={fontSize}
          indentUnit={indentUnit}
          onStatsChange={(next) => setStats((prev) => ({ ...prev, ...next }))}
          onViewAccessor={(getView) => {
            getViewRef.current = getView
          }}
        />
      </div>
      {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: read-only preview; aria-readonly conveys the state to assistive tech */}
      <div
        className={`${classes.previewPane} ${mode === 'edit' ? classes.previewPaneHidden : ''} ${RTWIKI_SCROLL}`}
        data-testid="code-note-preview"
        aria-readonly="true"
        aria-label={UI_TEXT.codePreviewReadOnly}
      >
        {preview.html !== null ? (
          // Shiki's `codeToHtml` escapes the source itself; the same engine is
          // used by the Markdown viewer and the Rich Editor. No user script
          // can reach the host from this markup.
          // biome-ignore lint/security/noDangerouslySetInnerHtml: Shiki-escaped, read-only highlighted source from the one shared highlighter
          <pre className={classes.code} dangerouslySetInnerHTML={{ __html: preview.html }} />
        ) : (
          <pre className={classes.code} data-testid="code-note-preview-plain">
            {source}
          </pre>
        )}
        {preview.reason !== null ? (
          <Text size="xs" c="dimmed" data-testid="code-note-preview-hint">
            {UI_TEXT.codePreviewPlainHint}
          </Text>
        ) : null}
      </div>
    </Stack>
  )
}
