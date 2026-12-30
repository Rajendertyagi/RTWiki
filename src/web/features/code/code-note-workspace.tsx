import { openSearchPanel } from '@codemirror/search'
import {
  Alert,
  Button,
  Group,
  Select,
  Stack,
  Text,
  Tooltip,
  useComputedColorScheme
} from '@mantine/core'
import type { Page } from '@rtwiki/shared/contracts/pages'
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
import type { AutosaveConflictHandle } from '../pages/use-workspace-conflict.js'
import { useAutosave } from '../rich-editor/use-autosave.js'
import type { LinkablePage } from '../rich-editor/wiki-link.js'
import { listTextSnippets } from '../snippets/snippet-sources.js'
import { useSnippetDocuments } from '../snippets/use-snippet-documents.js'
import { createCapabilityNotifier, type EditorCapabilities } from '../workspace/capabilities.js'
import { setWordWrap, useEditorPreferences } from '../workspace/editor-preferences.js'
import {
  isAutosaveDirty,
  mapAutosaveStatus,
  type StatusSaveState
} from '../workspace/save-state.js'
import { hasEditingGrammar, resolveEditorLanguage } from './code-editor-language.js'
import classes from './code-note-workspace.module.css'
import { CODE_LANGUAGES, type CodeColorScheme, resolveCodeLanguage } from './code-registry.js'
import { codeSnippetCompletionExtension } from './code-snippet-completion.js'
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
  onEditorStatusChange?: (status: EditorStatus) => void
  onCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  onViewSwitchReady?: (node: ReactNode | null) => void
  linkablePages?: LinkablePage[]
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

/*
 * Module-level so the toolbar node below is keyed only on the values it
 * displays (mode/language/indentUnit): a per-render options array would be
 * a new identity on every keystroke and re-publish the node with it.
 */
const LANGUAGE_OPTIONS = [
  { value: CODE_PLAIN_TEXT_LANGUAGE, label: UI_TEXT.codePlainTextOption },
  ...CODE_LANGUAGES.map((entry) => ({ value: entry.id, label: entry.label }))
]

export default function CodeNoteWorkspace({
  pageId,
  storedContent,
  createdDate: _createdDate,
  updatedDate: _updatedDate,
  readOnly = false,
  onAutosaveHandle,
  onLocalEdit,
  onSaveContent,
  onFlushRef,
  onSaveStateChange,
  onEditorStatusChange,
  onCapabilitiesReady,
  onViewSwitchReady,
  linkablePages = []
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

  /*
   * The current linkable pages, mirrored into a ref for the snippet source —
   * the same pattern the Markdown workspace uses for its wiki-link and
   * snippet completions. The extension array below is memoized once (M0's
   * contract keys the extra-extensions compartment on array identity), so
   * it cannot close over the `linkablePages` prop without freezing the
   * first render's list; reading through this ref keeps the extension
   * identity stable while the source always offers the current snippets.
   */
  const snippetPages = useSnippetDocuments(linkablePages, 'code')
  const snippetPagesRef = useRef(snippetPages)
  useEffect(() => {
    snippetPagesRef.current = snippetPages
  }, [snippetPages])

  /*
   * `/snippet` completion for Code snippet pages (plan F2 / T3), registered
   * through `CodeEditor`'s existing `extraExtensions` seam — the same seam
   * the Markdown workspace uses. Memoized with `[]` for the identity
   * contract above; the factory reads the hydrated snippet list from the ref
   * on every invocation.
   */
  const extraExtensions = useMemo(
    () => [codeSnippetCompletionExtension(() => listTextSnippets(snippetPagesRef.current, 'code'))],
    []
  )

  const handleSave = useCallback(
    async (pid: string, content: string): Promise<void> => {
      if (onSaveContent) {
        const ok = await onSaveContent(pid, content)
        if (ok === false) throw new Error('Failed to save')
        return
      }
      await updatePage(pid, { content })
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

  const commit = useCallback(
    (nextSource: string, nextLanguage: string): void => {
      setSource(nextSource)
      setLanguage(nextLanguage)
      setFormatError(null)
      onLocalEdit?.()
      notifyEdit(
        serializeCodeContent({
          version: CODE_CONTENT_VERSION_LATEST,
          language: nextLanguage,
          source: nextSource
        })
      )
    },
    [notifyEdit, onLocalEdit]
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
      subscribe: capabilityNotifier.subscribe
    }),
    [capabilityNotifier, editorPrefs.wordWrap, fontSize, editorLanguage, handleFormat, save]
  )

  // Publish without withdrawing on identity change (null only on unmount):
  // the previous cleanup-on-change shape flashed the skeleton row whenever
  // font size, word wrap, or language changed the capabilities identity.
  useEffect(() => {
    onCapabilitiesReady?.(capabilities)
  }, [capabilities, onCapabilitiesReady])
  useEffect(() => () => onCapabilitiesReady?.(null), [onCapabilitiesReady])

  /*
   * The current source and commit path, mirrored into refs for the toolbar
   * node below. The sync runs in an effect — the same pattern the Markdown
   * workspace uses for its `modeRef` view switch — so no ref is written
   * during render. The node is keyed on mode/language/indentUnit only;
   * reading the source through a ref means a keystroke no longer
   * re-publishes the node (and re-renders the shared toolbar row in
   * PageWorkspace) on every edit.
   */
  const sourceRef = useRef(source)
  useEffect(() => {
    sourceRef.current = source
  }, [source])
  const commitRef = useRef(commit)
  useEffect(() => {
    commitRef.current = commit
  }, [commit])

  /*
   * Compact view controls for the shared toolbar's trailing slot.
   *
   * They used to be a wrapping `Group` of two *labelled* selects and two
   * text buttons. The labels made each select 36px tall and the group wrapped
   * to three rows, which grew the shared bar to 58px/123px and pushed it above
   * the tab strip (F1). Labels now live in tooltips and the selects are the
   * compact size, so all controls sit in the one fixed-height row. The
   * shell measures this group and reserves its width before splitting the
   * formatting controls, so it stays on-screen at both viewports. The
   * Edit/Preview switch is the same single toggle the HTML and Render
   * surfaces use, not a pair of buttons.
   */
  useEffect(() => {
    onViewSwitchReady?.(
      <Group gap="xs" wrap="nowrap">
        <Tooltip label={UI_TEXT.codeLanguageLabel} position="bottom">
          <Select
            size="xs"
            aria-label={UI_TEXT.codeLanguageLabel}
            data={LANGUAGE_OPTIONS}
            value={language}
            onChange={(value) => {
              languageTouchedRef.current = true
              commitRef.current(sourceRef.current, value ?? CODE_PLAIN_TEXT_LANGUAGE)
            }}
            allowDeselect={false}
            data-testid="code-note-language"
          />
        </Tooltip>
        <Button
          size="xs"
          variant="subtle"
          leftSection={mode === 'preview' ? <IconPencil size={14} /> : <IconEye size={14} />}
          onClick={() => setMode(mode === 'preview' ? 'edit' : 'preview')}
          data-testid="code-note-view-toggle"
          aria-pressed={mode === 'edit'}
        >
          {mode === 'preview' ? UI_TEXT.codeEditLabel : UI_TEXT.codePreviewLabel}
        </Button>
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
  }, [indentUnit, language, mode, onViewSwitchReady])
  useEffect(() => () => onViewSwitchReady?.(null), [onViewSwitchReady])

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
          extraExtensions={extraExtensions}
          wordWrap={editorPrefs.wordWrap}
          fontSize={fontSize}
          indentUnit={indentUnit}
          readOnly={readOnly}
          onStatsChange={(next) => {
            setStats((prev) => ({ ...prev, ...next }))
            capabilityNotifier.notify()
          }}
          onViewAccessor={handleViewAccessor}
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
