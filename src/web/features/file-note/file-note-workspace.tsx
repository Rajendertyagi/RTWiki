import {
  ActionIcon,
  Alert,
  Button,
  Group,
  Loader,
  Menu,
  Modal,
  Stack,
  Text,
  useComputedColorScheme
} from '@mantine/core'
import type { Page } from '@rtwiki/shared/contracts/pages'
import {
  BLANK_OFFICE_MIME,
  type BlankOfficeKind,
  blankOfficeDisplayName,
  buildBlankOfficeFile
} from '@rtwiki/shared/office/blank-office-file.js'
import { type FilePageContent, parseFileContent } from '@rtwiki/shared/schemas/file-content'
import {
  HTML_CONTENT_VERSION_LATEST,
  type HtmlPageContentV3
} from '@rtwiki/shared/schemas/html-content'
import {
  IconAlertCircle,
  IconDeviceFloppy,
  IconDots,
  IconDownload,
  IconEdit,
  IconExternalLink,
  IconFileAlert,
  IconInfoCircle,
  IconUpload,
  IconWorld
} from '@tabler/icons-react'
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { convertPage } from '../../services/pages-api.js'
import { RTWIKI_SCROLL } from '../../theme/registry.js'
import { highlightToTokens } from '../code/shiki-service.js'
import { PreviewFrame } from '../html/preview-frame.js'
import { renderMarkdown } from '../markdown/markdown-render.js'
import { renderDiagramSvg } from '../rich-editor/blocks/diagram-render.js'
import { DiagramView } from '../rich-editor/blocks/diagram-view.js'
import type { StatusSaveState } from '../workspace/save-state.js'
import { DocumentViewer, type DocumentViewerHandle } from './document-viewer.js'
import {
  blobToFile,
  fetchAttachmentBytes,
  fetchAttachmentText,
  replaceFileNoteRevision
} from './file-note-api.js'
import classes from './file-note-workspace.module.css'
import {
  type FilePreviewStrategy,
  fileNoteFormatLabel,
  fileNoteOpenUrl,
  resolvePreviewStrategy
} from './preview-strategy.js'

/**
 * Dedicated full-page workspace for the File Note type.
 *
 * The stored document is `{version:1, attachmentUrl, displayName?, detectedFormat}`.
 * It holds one canonical attachment reference and never a copy of the bytes.
 * The workspace fetches those bytes from the one attachment store and hands
 * them to the appropriate renderer; Download, Open externally, Upload new
 * revision and (Phase 2, DOCX/XLSX/PPTX only) in-app editing are the only
 * mutations. A revision is one atomic server request:
 * the new bytes and the version-checked page reference commit together, so a
 * stored attachment can never be orphaned by a failed page save.
 *
 * Nothing here executes file content in the host origin. PDF/Office go to the
 * sandboxed-by-design viewer; Markdown goes through RTWiki's Micromark +
 * DOMPurify; code/JSON through the one Shiki service; raw HTML through RTWiki's
 * opaque-origin preview iframe. Legacy Office and unknown formats get a clear
 * refusal plus Download rather than a misleading preview.
 */
export interface FileNoteWorkspaceProps {
  pageId: string
  /** The version this workspace read, used as the revision's compare-and-swap baseline. */
  version: number
  storedContent: string
  createdDate?: string
  updatedDate?: string
  /** Merges the server-returned page into controller state after a revision. */
  onPageReplaced?: (page: Page) => void
  onFlushRef?: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSaveStateChange?: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  /**
   * Publishes this page's file actions into the shared toolbar shell. A File
   * Note has no formatting commands, but it must still show the one bar every
   * other page type shows — with its own actions in the trailing slot.
   */
  onToolbarTrailingReady?: (node: ReactNode | null) => void
  /** Reports format + size for the global status-bar badge; null clears it. */
  onFileNoteStatusChange?: (status: FileNoteStatus | null) => void
  /** Open straight into Edit mode once the viewer is ready (just-created blank). */
  startEditing?: boolean
  /** Called once start-editing has taken effect, so the owner can clear its one-shot id. */
  onStartEditingHandled?: () => void
}

/** Status-bar badge payload: short format label plus size once bytes load. */
export interface FileNoteStatus {
  format: string
  sizeBytes: number | null
}

interface InitialContent {
  /** Null for empty (not yet uploaded) or malformed stored content. */
  content: FilePageContent | null
  raw: string
}

interface HighlightedCode {
  html: string | null
  plain: string
}

/** Whether the local runtime can play a media MIME type at all. */
function canPlayMedia(mediaType: 'audio' | 'video', mimeType: string): boolean {
  if (typeof document === 'undefined') return false
  const element = document.createElement(mediaType)
  return typeof element.canPlayType === 'function' && element.canPlayType(mimeType) !== ''
}

export default function FileNoteWorkspace({
  pageId,
  version,
  storedContent,
  createdDate: _createdDate,
  updatedDate: _updatedDate,
  onPageReplaced,
  onFlushRef,
  onSaveStateChange,
  onToolbarTrailingReady,
  onFileNoteStatusChange,
  startEditing: startEditingOnMount,
  onStartEditingHandled
}: FileNoteWorkspaceProps): JSX.Element {
  const initial = useMemo<InitialContent>(() => {
    if (storedContent.trim() === '') return { content: null, raw: '' }
    const parsed = parseFileContent(storedContent)
    return parsed.ok ? { content: parsed.content, raw: '' } : { content: null, raw: storedContent }
  }, [storedContent])

  const content = initial.content
  const strategy = useMemo<FilePreviewStrategy | null>(
    () =>
      content === null ? null : resolvePreviewStrategy(content.detectedFormat, content.displayName),
    [content]
  )

  const [bytes, setBytes] = useState<Uint8Array | null>(null)
  const [text, setText] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [revisionBusy, setRevisionBusy] = useState(false)
  const [actionError, setActionError] = useState<string | null>(null)
  const [conversionWarning, setConversionWarning] = useState<string | null>(null)
  const [highlighted, setHighlighted] = useState<HighlightedCode>({ html: null, plain: '' })
  // Diagram-source preview (E4): sanitized SVG from the host dispatcher, or
  // the contained generic error (+ bounded detail) when it cannot draw.
  const [diagramSvg, setDiagramSvg] = useState<string | null>(null)
  const [diagramError, setDiagramError] = useState<string | null>(null)
  const [diagramErrorDetail, setDiagramErrorDetail] = useState<string | null>(null)
  // Phase 2 editing state, reported by the viewer seam (ADR-038).
  const [editing, setEditing] = useState(false)
  // One-shot open-in-Edit request (just-created blank): seeded from the prop
  // on mount, cleared once edit mode is entered, on dirty, or on page change.
  const [startEditing, setStartEditing] = useState(() => !!startEditingOnMount)
  const startEditingRef = useRef(!!startEditingOnMount)
  useEffect(() => {
    startEditingRef.current = startEditing
  }, [startEditing])
  const [dirty, setDirty] = useState(false)
  const [engineSaving, setEngineSaving] = useState(false)
  const [saveBusy, setSaveBusy] = useState(false)
  const [flushPromptOpen, setFlushPromptOpen] = useState(false)

  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const viewerHandleRef = useRef<DocumentViewerHandle | null>(null)
  const dirtyRef = useRef(false)
  const editingRef = useRef(false)
  const saveResolverRef = useRef<((ok: boolean) => void) | null>(null)
  // A failed save (e.g. 409) must keep the workspace dirty even if the engine
  // clears its own dirty flag after a save attempt, so edits are never lost.
  const saveFailedRef = useRef(false)
  // Set when a save fails after saveViaController exited edit mode for the
  // snapshot: the first post-failure viewer report must restore edit mode
  // (the engine's own late post-save report would otherwise win the race and
  // leave the workspace read-only over preserved, still-editable edits).
  const restoreEditingRef = useRef(false)
  // In-flight save guard: the Save button is disabled while saving, but the
  // Ctrl+S path is not — a second save must never start over a running one.
  const savingRef = useRef(false)
  // Convert-to-HTML single-flight guard, mutually exclusive with save/upload
  // via savingRef: a second convert (or one during a save/upload) is ignored.
  const convertingRef = useRef(false)
  // Latest known server version: prop-synced below and updated synchronously
  // on every successful revision (save/upload/convert) so the convert guard
  // can tell whether a flush-triggered save moved the version. The sync
  // effect only fires when the prop changes, and success paths set the ref
  // to result.page.version before the parent re-renders with that same
  // version as the prop — so the effect re-sets the identical value and
  // cannot clobber a newer ref with a stale one.
  const currentVersionRef = useRef(version)
  useEffect(() => {
    currentVersionRef.current = version
  }, [version])
  const flushResolverRef = useRef<((choice: 'save' | 'discard' | 'cancel') => void) | null>(null)
  // Single-flight flush: concurrent navigation sources (e.g. a popstate
  // flush plus a finder navigation) must share one dialog/promise instead
  // of overwriting flushResolverRef and orphaning the first awaiter.
  const flushPromiseRef = useRef<Promise<boolean | 'cancelled'> | null>(null)
  const colorScheme = useComputedColorScheme('light')
  const viewerTheme: 'light' | 'dark' = colorScheme === 'dark' ? 'dark' : 'light'
  const saving = engineSaving || saveBusy

  // One load per canonical reference. Aborting on change/unmount means a slow
  // document cannot overwrite the preview of a newer revision or a closed tab.
  useEffect(() => {
    if (content === null || strategy === null) return
    const controller = new AbortController()
    setLoading(true)
    setLoadError(null)
    setBytes(null)
    setText(null)
    setDiagramSvg(null)
    setDiagramError(null)
    setDiagramErrorDetail(null)

    // Diagram sources read raw bytes, not extracted text: `/text` returns
    // whitespace-flattened search text, which destroys diagram line breaks.
    const needsBytes =
      strategy.kind === 'viewer' ||
      strategy.kind === 'image' ||
      strategy.kind === 'media' ||
      strategy.kind === 'diagram'
    const needsText =
      strategy.kind === 'markdown' ||
      strategy.kind === 'code' ||
      strategy.kind === 'text' ||
      strategy.kind === 'html'
    const tasks: Array<Promise<void>> = []
    if (needsBytes) {
      tasks.push(
        fetchAttachmentBytes(content.attachmentUrl, controller.signal).then((loaded) => {
          if (!controller.signal.aborted) setBytes(loaded)
        })
      )
    }
    if (needsText) {
      tasks.push(
        fetchAttachmentText(content.attachmentUrl, controller.signal).then((loaded) => {
          if (!controller.signal.aborted) setText(loaded)
        })
      )
    }

    void Promise.all(tasks)
      .then(() => {
        if (!controller.signal.aborted) setLoading(false)
      })
      .catch((err: unknown) => {
        if (controller.signal.aborted) return
        setLoadError(err instanceof Error ? err.message : UI_TEXT.fileNotePreviewError)
        setLoading(false)
      })

    return () => controller.abort()
  }, [content, strategy])

  // Shiki is the one highlighter, shared with Code Notes and Markdown. The
  // result is derived, never stored, and an unknown language falls back to
  // escaped plain text rather than executing anything.
  useEffect(() => {
    if (strategy?.kind !== 'code' || text === null) return
    let cancelled = false
    void highlightToTokens(text, strategy.language, viewerTheme).then((outcome) => {
      if (cancelled) return
      setHighlighted(
        outcome.kind === 'highlighted'
          ? { html: outcome.html, plain: text }
          : { html: null, plain: text }
      )
    })
    return () => {
      cancelled = true
    }
  }, [strategy, text, viewerTheme])

  // Diagram sources render through the host dispatcher (E4), never the
  // office-engine viewer: one diagram pipeline and one sanitizer. View-only;
  // failures stay contained to this preview with the generic error + detail.
  // Source text is decoded from the raw bytes fetched above.
  const diagramText = useMemo(
    () => (strategy?.kind === 'diagram' && bytes !== null ? new TextDecoder().decode(bytes) : null),
    [strategy, bytes]
  )
  useEffect(() => {
    if (strategy?.kind !== 'diagram' || diagramText === null) return
    let cancelled = false
    void renderDiagramSvg(strategy.language, diagramText, {
      blockId: pageId,
      theme: viewerTheme === 'dark' ? 'dark' : 'default',
      blockType: 'diagram'
    }).then((result) => {
      if (cancelled) return
      if (result.ok) {
        setDiagramSvg(result.svg)
        setDiagramError(null)
        setDiagramErrorDetail(null)
      } else if (result.code !== 'cancelled' && result.code !== 'empty_source') {
        setDiagramSvg(null)
        setDiagramError(result.code)
        setDiagramErrorDetail(result.detail ?? null)
      }
    })
    return () => {
      cancelled = true
    }
  }, [strategy, diagramText, viewerTheme, pageId])

  // Status-bar badge (Track C3): format is known from the stored content,
  // size joins once bytes load. Cleared on unmount so a stale badge cannot
  // outlive this page.
  useEffect(() => {
    if (content === null) {
      onFileNoteStatusChange?.(null)
      return
    }
    onFileNoteStatusChange?.({
      format: fileNoteFormatLabel(content.detectedFormat, content.displayName),
      sizeBytes: bytes?.byteLength ?? null
    })
  }, [content, bytes, onFileNoteStatusChange])
  useEffect(() => () => onFileNoteStatusChange?.(null), [onFileNoteStatusChange])

  const handleViewerError = useCallback((message: string) => {
    setLoadError(message)
  }, [])

  /** Viewer state transitions: dirty/editing/saving drive badge, buttons and flush. */
  const handleViewerState = useCallback(
    (state: { dirty: boolean; editing: boolean; saving: boolean }) => {
      if (state.editing || state.dirty) {
        if (startEditingRef.current) {
          startEditingRef.current = false
          onStartEditingHandled?.()
        }
        setStartEditing(false)
      }
      const effectiveDirty = state.dirty || saveFailedRef.current
      dirtyRef.current = effectiveDirty
      const restoreEditing = restoreEditingRef.current && !state.saving
      if (restoreEditing) {
        restoreEditingRef.current = false
        if (!state.editing) viewerHandleRef.current?.setEditing(true)
      }
      const effectiveEditing = state.editing || restoreEditing
      editingRef.current = effectiveEditing
      setDirty(effectiveDirty)
      setEditing(effectiveEditing)
      // After a failed save the engine may leave its saving flag set; the
      // workspace owns the failure state, so do not let it stick.
      setEngineSaving(state.saving && !saveFailedRef.current)
      onSaveStateChange?.({
        isDirty: effectiveDirty || state.saving,
        saveState: state.saving ? 'saving' : effectiveDirty ? 'pending' : 'clean'
      })
    },
    [onSaveStateChange, onStartEditingHandled]
  )

  /**
   * Engine save-back: wrap the Blob as a File and commit through the one
   * atomic revision endpoint (version lock, revision history and search
   * re-indexing ride the same transaction). A 409 surfaces the conflict
   * message and rejects, so the engine stays dirty and no edit is lost.
   */
  const handleEngineSave = useCallback(
    async (blob: Blob, name: string): Promise<void> => {
      setSaveBusy(true)
      setActionError(null)
      try {
        const displayName = name || content?.displayName || 'document'
        const file = blobToFile(blob, displayName)
        const result = await replaceFileNoteRevision(file, pageId, version, displayName, file.type)
        onPageReplaced?.(result.page)
        currentVersionRef.current = result.page.version
        saveFailedRef.current = false
        onSaveStateChange?.({ isDirty: false, saveState: 'saved' })
        saveResolverRef.current?.(true)
      } catch (err) {
        const message = err instanceof Error ? err.message : UI_TEXT.fileNoteUploadFailed
        saveFailedRef.current = true
        dirtyRef.current = true
        setDirty(true)
        setEngineSaving(false)
        setActionError(message)
        onSaveStateChange?.({ isDirty: true, saveState: 'error', error: message })
        saveResolverRef.current?.(false)
        throw err
      } finally {
        setSaveBusy(false)
        saveResolverRef.current = null
      }
    },
    [pageId, version, content?.displayName, onPageReplaced, onSaveStateChange]
  )

  /** Saves through the host controller; resolves only when the endpoint answers. */
  const saveViaController = useCallback(async (): Promise<boolean> => {
    const handle = viewerHandleRef.current
    if (!handle) return false
    if (savingRef.current) return false
    savingRef.current = true
    try {
      // Bound the restore flag to this save attempt: a stale flag from an
      // earlier failure must not survive into (or past) this save.
      restoreEditingRef.current = false
      let resolveSave: ((ok: boolean) => void) | null = null
      const done = new Promise<boolean>((resolve) => {
        resolveSave = resolve
        saveResolverRef.current = resolve
      })
      try {
        // Exit edit mode BEFORE save() takes its snapshot, synchronously and
        // with no await between the two calls. The snapshot is taken at save()
        // time, so leaving edit mode first makes the save window deterministic:
        // keystrokes after this point land in view mode and cannot be silently
        // lost when the saved bytes reload. The user re-enters Edit mode after
        // saving (explicit-save model). On failure, restore edit mode so the
        // preserved edits stay editable for a retry.
        handle.setEditing(false)
        await handle.save()
      } catch {
        restoreEditingRef.current = true
        handle.setEditing(true)
        editingRef.current = true
        setEditing(true)
        setEngineSaving(false)
        saveResolverRef.current?.(false)
        saveResolverRef.current = null
        return false
      }
      let timer: ReturnType<typeof setTimeout> | undefined
      const timeout = new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), 20_000)
      })
      const result = await Promise.race([done, timeout])
      if (timer !== undefined) clearTimeout(timer)
      if (resolveSave !== null && saveResolverRef.current === resolveSave) {
        saveResolverRef.current = null
      }
      if (!result) {
        // The engine swallows onSave failures (save() resolves, the resolver
        // answers false), so failure also arrives here — restore edit mode on
        // this path too, or a failed save would strand preserved edits in
        // view mode.
        restoreEditingRef.current = true
        handle.setEditing(true)
        editingRef.current = true
        setEditing(true)
      } else {
        restoreEditingRef.current = false
      }
      return result
    } finally {
      savingRef.current = false
    }
  }, [])

  const handleToggleEditing = useCallback(() => {
    restoreEditingRef.current = false
    viewerHandleRef.current?.setEditing(!editingRef.current)
  }, [])

  const resolveFlush = useCallback((choice: 'save' | 'discard' | 'cancel') => {
    setFlushPromptOpen(false)
    const resolve = flushResolverRef.current
    flushResolverRef.current = null
    resolve?.(choice)
  }, [])

  /**
   * Navigation guard: clean resolves immediately; dirty prompts
   * Save/Discard/Cancel. Cancel resolves 'cancelled' so App stops navigation
   * without showing the pending-flush error banner (genuine failures still do).
   */
  const flush = useCallback((): Promise<boolean | 'cancelled'> => {
    if (flushPromiseRef.current) return flushPromiseRef.current
    if (!dirtyRef.current) return Promise.resolve(true)
    const promise = (async (): Promise<boolean | 'cancelled'> => {
      const choice = await new Promise<'save' | 'discard' | 'cancel'>((resolve) => {
        flushResolverRef.current = resolve
        setFlushPromptOpen(true)
      })
      if (choice === 'cancel') return 'cancelled'
      if (choice === 'discard') {
        dirtyRef.current = false
        saveFailedRef.current = false
        restoreEditingRef.current = false
        setDirty(false)
        return true
      }
      return saveViaController()
    })()
    flushPromiseRef.current = promise
    const clear = (): void => {
      if (flushPromiseRef.current === promise) flushPromiseRef.current = null
    }
    void promise.then(clear, clear)
    return promise
  }, [saveViaController])

  useEffect(() => {
    onFlushRef?.(flush)
    return () => onFlushRef?.(null)
  }, [flush, onFlushRef])

  // Unmount while a flush prompt is pending: resolve it as cancel so
  // awaiters (e.g. App's popstate flush) never hang on a gone workspace.
  // Raw resolver, not resolveFlush: that would setState on an unmounted
  // component. Mount-only effect: resolving in the registration cleanup
  // above would also fire on re-registration churn (new onFlushRef identity
  // per App render) and cancel a live dialog.
  useEffect(() => {
    return () => {
      flushResolverRef.current?.('cancel')
      flushResolverRef.current = null
    }
  }, [])

  // Ctrl+S saves while editing (explicit save only — no binary autosave).
  // Capture phase + stopPropagation: the engine's own Ctrl+S handler must not
  // start a competing save that bypasses saveViaController's
  // exit-edit-mode-before-snapshot step.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (
        (event.ctrlKey || event.metaKey) &&
        event.key.toLowerCase() === 's' &&
        editingRef.current
      ) {
        event.preventDefault()
        event.stopPropagation()
        if (dirtyRef.current) void saveViaController()
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [saveViaController])

  const handleFileChosen = useCallback(
    async (file: File | undefined): Promise<void> => {
      if (!file) return
      // Upload and save are mutually exclusive under savingRef: an upload
      // must never interleave with an in-flight save (or vice versa) — two
      // revision requests for the same page/version would conflict.
      if (savingRef.current) return
      savingRef.current = true
      // Exit edit mode synchronously BEFORE the upload request, for the same
      // snapshot-determinism reason as save: otherwise the engine stays in
      // edit mode over the new bytes while the success path below clears the
      // dirty flags, desyncing editing/dirty state. On failure, restore edit
      // mode (same restoreEditingRef pattern as save failure) for a retry.
      const wasEditing = editingRef.current
      const wasDirty = dirtyRef.current
      viewerHandleRef.current?.setEditing(false)
      editingRef.current = false
      setEditing(false)
      restoreEditingRef.current = false
      setRevisionBusy(true)
      setActionError(null)
      onSaveStateChange?.({ isDirty: false, saveState: 'saving' })
      try {
        // One request carries the bytes and the version-checked reference. The
        // server commits the attachment, the before_update revision, the page
        // write and the operation together; a stale version leaves nothing
        // behind. The browser's type is only an advisory hint — byte detection
        // decides the stored format, exactly as on creation.
        const result = await replaceFileNoteRevision(
          file,
          pageId,
          version,
          file.name,
          file.type || 'application/octet-stream'
        )
        onPageReplaced?.(result.page)
        currentVersionRef.current = result.page.version
        // A fresh uploaded revision supersedes any failed-save state; clear it
        // explicitly so the gated reset below cannot leave it stuck.
        saveFailedRef.current = false
        restoreEditingRef.current = false
        dirtyRef.current = false
        setDirty(false)
        onSaveStateChange?.({ isDirty: false, saveState: 'saved' })
      } catch (err) {
        if (wasEditing) {
          restoreEditingRef.current = true
          viewerHandleRef.current?.setEditing(true)
          editingRef.current = true
          setEditing(true)
        }
        if (wasDirty) {
          dirtyRef.current = true
          setDirty(true)
        }
        const message = err instanceof Error ? err.message : UI_TEXT.fileNoteUploadFailed
        setActionError(message)
        onSaveStateChange?.({ isDirty: wasDirty, saveState: 'error', error: message })
      } finally {
        setRevisionBusy(false)
        savingRef.current = false
      }
    },
    [pageId, version, onPageReplaced, onSaveStateChange]
  )

  /**
   * Blank quick-create on an empty File Note (Track B): build the blank
   * client-side and commit it through the same atomic revision endpoint as
   * an upload, then open straight into Edit mode.
   */
  const quickCreateBlank = useCallback(
    async (kind: BlankOfficeKind): Promise<void> => {
      if (savingRef.current) return
      savingRef.current = true
      setRevisionBusy(true)
      setActionError(null)
      try {
        const name = blankOfficeDisplayName(kind)
        const mime = BLANK_OFFICE_MIME[kind]
        const file = new File([buildBlankOfficeFile(kind)], name, { type: mime })
        const result = await replaceFileNoteRevision(
          file,
          pageId,
          currentVersionRef.current,
          name,
          mime
        )
        onPageReplaced?.(result.page)
        currentVersionRef.current = result.page.version
        setStartEditing(true)
      } catch (err) {
        setActionError(err instanceof Error ? err.message : UI_TEXT.fileNoteUploadFailed)
      } finally {
        setRevisionBusy(false)
        savingRef.current = false
      }
    },
    [pageId, onPageReplaced]
  )

  const openFilePicker = useCallback(() => {
    fileInputRef.current?.click()
  }, [])

  /**
   * "Convert to HTML page" is an explicit, version-checked action. The server
   * keeps the original attachment and captures a restorable revision; a lossy
   * conversion returns a warning that is shown here rather than silently
   * dropped. A stale version is refused with no mutation.
   */
  const handleConvertToHtml = useCallback(async (): Promise<void> => {
    if (convertingRef.current || savingRef.current) return
    convertingRef.current = true
    setRevisionBusy(true)
    setActionError(null)
    setConversionWarning(null)
    try {
      // Converting discards the engine's live document, so unsaved edits must
      // go through the flush guard first. If the flush saved, the version
      // moved: stop with a notice instead of converting against a stale
      // version (which would 409) — the user clicks Convert again.
      const versionBefore = currentVersionRef.current
      if (dirtyRef.current || editingRef.current) {
        const ok = await flush()
        if (ok !== true) return
        if (currentVersionRef.current !== versionBefore) {
          setConversionWarning(UI_TEXT.fileNoteConvertAfterSave)
          return
        }
      }
      const result = await convertPage(pageId, 'html', currentVersionRef.current)
      currentVersionRef.current = result.page.version
      onPageReplaced?.(result.page)
      if (result.warning) setConversionWarning(result.warning)
    } catch (err) {
      setActionError(err instanceof Error ? err.message : UI_TEXT.convertFailedLabel)
    } finally {
      setRevisionBusy(false)
      convertingRef.current = false
    }
  }, [pageId, flush, onPageReplaced])

  const onInputChange = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>): void => {
      const file = event.target.files?.[0]
      event.target.value = ''
      void handleFileChosen(file)
    },
    [handleFileChosen]
  )

  const attachmentUrl = content?.attachmentUrl ?? ''
  const viewUrl = strategy === null ? '' : fileNoteOpenUrl(attachmentUrl, strategy)

  // Reset edit/dirty state when the underlying file changes, so stale dirty
  // or failure state from a previous attachment (or page) cannot bleed into
  // this one. Editing itself only resets on a page change: after a save-back
  // the attachment URL changes but the engine is still in edit mode. On the
  // same page, skip the reset entirely while editing or dirty: edits typed
  // during a save flight exist only in the engine, and clearing dirtyRef
  // here would let a later navigation flush drop them silently. Only a
  // clean, non-editing same-page change may clear stale state.
  const prevPageIdRef = useRef(pageId)
  // biome-ignore lint/correctness/useExhaustiveDependencies: `attachmentUrl` is a trigger, not a value read in the body — the reset must run when the underlying file changes; `onSaveStateChange` is deliberately excluded because App passes a new inline handler each render (including it would re-run the reset every render and emit clean over active states).
  useEffect(() => {
    const pageChanged = prevPageIdRef.current !== pageId
    prevPageIdRef.current = pageId
    if (!pageChanged && (editingRef.current || dirtyRef.current)) return
    dirtyRef.current = false
    saveFailedRef.current = false
    setDirty(false)
    setEngineSaving(false)
    setSaveBusy(false)
    // Emit clean so a previous page's pending/error/saving status cannot
    // linger in the shared status bar after mount or a page change.
    onSaveStateChange?.({ isDirty: false, saveState: 'clean' })
    if (pageChanged) {
      editingRef.current = false
      setEditing(false)
      restoreEditingRef.current = false
      setStartEditing(false)
    }
  }, [pageId, attachmentUrl])

  const htmlContent = useMemo<HtmlPageContentV3 | null>(() => {
    if (strategy?.kind !== 'html' || text === null) return null
    return {
      version: HTML_CONTENT_VERSION_LATEST,
      html: text,
      jsEnabled: false
    }
  }, [strategy, text])

  const markdownHtml = useMemo(() => {
    if (strategy?.kind !== 'markdown' || text === null) return null
    return renderMarkdown(text)
  }, [strategy, text])

  const mediaPlayable =
    strategy?.kind === 'media' && canPlayMedia(strategy.mediaType, content?.detectedFormat ?? '')

  // Phase 2 edit allowlist (ADR-038): DOCX/XLSX/PPTX only. PDF and CSV stay
  // strictly view-only — no Edit toggle is rendered for them.
  const canEdit =
    strategy?.kind === 'viewer' &&
    (strategy.docType === 'docx' || strategy.docType === 'xlsx' || strategy.docType === 'pptx')

  /*
   * The file actions are view-level operations, not formatting commands, so
   * they ride in the shared shell's trailing slot exactly like the HTML page's
   * back arrow and the JSX Note's enable toggle. Built here because every
   * value they need (the canonical reference, the preview URL, the busy flag)
   * lives in this component; the parent only hosts the node.
   */
  const toolbarTrailing = useMemo<ReactNode>(
    () => (
      <Group gap="xs" wrap="nowrap">
        {canEdit && content !== null ? (
          <>
            <Button
              size="compact-xs"
              variant="light"
              leftSection={<IconEdit size={12} />}
              onClick={handleToggleEditing}
              aria-pressed={editing}
              data-testid="file-note-edit-toggle"
            >
              {editing ? UI_TEXT.fileNoteDone : UI_TEXT.fileNoteEdit}
            </Button>
            <Button
              size="compact-xs"
              variant="filled"
              leftSection={<IconDeviceFloppy size={12} />}
              onClick={() => void saveViaController()}
              loading={saving}
              disabled={!dirty || saving}
              data-testid="file-note-save-button"
            >
              {UI_TEXT.fileNoteSaveChanges}
            </Button>
          </>
        ) : null}
        <Menu trigger="click" position="bottom-end">
          <Menu.Target>
            <ActionIcon
              size="sm"
              variant="light"
              aria-label={UI_TEXT.fileNoteMoreActions}
              data-testid="file-note-more-menu"
            >
              <IconDots size={16} />
            </ActionIcon>
          </Menu.Target>
          <Menu.Dropdown>
            <Menu.Item
              leftSection={<IconUpload size={14} />}
              rightSection={revisionBusy ? <Loader size="xs" /> : undefined}
              onClick={openFilePicker}
              disabled={saving || revisionBusy}
              data-testid="file-note-revision-button"
            >
              {content === null ? UI_TEXT.fileNoteUpload : UI_TEXT.fileNoteReplace}
            </Menu.Item>
            {content !== null ? (
              <>
                <Menu.Item
                  component="a"
                  href={attachmentUrl}
                  download={content.displayName}
                  leftSection={<IconDownload size={14} />}
                  data-testid="file-note-download"
                >
                  {UI_TEXT.fileNoteDownload}
                </Menu.Item>
                {viewUrl !== '' ? (
                  <Menu.Item
                    component="a"
                    href={viewUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    leftSection={<IconExternalLink size={14} />}
                    data-testid="file-note-open-externally"
                  >
                    {UI_TEXT.fileNoteOpenExternally}
                  </Menu.Item>
                ) : null}
                <Menu.Item
                  leftSection={<IconWorld size={14} />}
                  rightSection={revisionBusy ? <Loader size="xs" /> : undefined}
                  onClick={() => void handleConvertToHtml()}
                  disabled={saving || revisionBusy}
                  data-testid="file-note-convert-html"
                >
                  {UI_TEXT.convertToHtmlLabel}
                </Menu.Item>
              </>
            ) : null}
          </Menu.Dropdown>
        </Menu>
        <input
          ref={fileInputRef}
          type="file"
          className={classes.hiddenInput}
          onChange={onInputChange}
          data-testid="file-note-file-input"
          aria-label={UI_TEXT.fileNoteUpload}
        />
      </Group>
    ),
    [
      content,
      attachmentUrl,
      viewUrl,
      revisionBusy,
      openFilePicker,
      handleConvertToHtml,
      onInputChange,
      canEdit,
      editing,
      dirty,
      saving,
      handleToggleEditing,
      saveViaController
    ]
  )

  useEffect(() => {
    onToolbarTrailingReady?.(toolbarTrailing)
  }, [toolbarTrailing, onToolbarTrailingReady])
  useEffect(() => () => onToolbarTrailingReady?.(null), [onToolbarTrailingReady])

  const renderPreview = (): JSX.Element | null => {
    if (content === null || strategy === null) return null
    if (loading) {
      return (
        <Text size="sm" c="dimmed" data-testid="file-note-loading">
          {UI_TEXT.fileNoteLoading}
        </Text>
      )
    }
    if (loadError !== null) {
      return (
        <Alert
          icon={<IconAlertCircle size={16} />}
          color="red"
          variant="light"
          data-testid="file-note-viewer-error"
        >
          {loadError}
        </Alert>
      )
    }

    switch (strategy.kind) {
      case 'viewer': {
        if (bytes === null) return null
        const viewer = (
          <DocumentViewer
            ref={viewerHandleRef}
            bytes={bytes}
            docType={strategy.docType}
            theme={viewerTheme}
            name={content.displayName ?? `document.${strategy.docType}`}
            editable={canEdit}
            startEditing={startEditing}
            onError={handleViewerError}
            onSave={handleEngineSave}
            onStateChange={handleViewerState}
          />
        )
        // Legacy binary Office (.doc/.xls/.ppt) is stored view-only with no
        // extracted text (Track A2): say so above the viewer rather than
        // letting the file silently be unsearchable.
        if (
          strategy.docType === 'doc' ||
          strategy.docType === 'xls' ||
          strategy.docType === 'ppt'
        ) {
          return (
            <Stack gap="sm">
              <Alert
                icon={<IconInfoCircle size={16} />}
                color="blue"
                variant="light"
                data-testid="file-note-no-searchable-text"
              >
                {UI_TEXT.fileNoteNoSearchableText}
              </Alert>
              {viewer}
            </Stack>
          )
        }
        return viewer
      }
      case 'diagram':
        if (diagramError !== null) {
          return (
            <Alert
              icon={<IconAlertCircle size={16} />}
              color="red"
              variant="light"
              data-testid="file-note-diagram-error"
            >
              <Text size="sm">{UI_TEXT.diagramErrorTitle}</Text>
              {diagramErrorDetail !== null ? <Text size="xs">{diagramErrorDetail}</Text> : null}
            </Alert>
          )
        }
        return diagramSvg === null ? (
          <pre
            className={`${classes.document} ${RTWIKI_SCROLL}`}
            data-testid="file-note-diagram-source"
          >
            {diagramText ?? ''}
          </pre>
        ) : (
          <DiagramView testIdPrefix="file-note-diagram">
            <div
              data-testid="file-note-diagram-svg"
              // Sanitized by the host dispatcher (sanitizeDiagramSvg) before it reaches this state.
              // biome-ignore lint/security/noDangerouslySetInnerHtml: contained sanitized SVG rendering
              dangerouslySetInnerHTML={{ __html: diagramSvg }}
            />
          </DiagramView>
        )
      case 'markdown':
        return markdownHtml === null ? null : (
          // renderMarkdown() is Micromark + the one DOMPurify profile; no user
          // script can reach the host from this markup.
          <div
            className={`${classes.document} ${RTWIKI_SCROLL}`}
            data-testid="file-note-markdown"
            // biome-ignore lint/security/noDangerouslySetInnerHtml: Micromark output sanitized by the one shared DOMPurify profile
            dangerouslySetInnerHTML={{ __html: markdownHtml }}
          />
        )
      case 'code':
        return (
          <div className={`${classes.document} ${RTWIKI_SCROLL}`} data-testid="file-note-code">
            {highlighted.html !== null ? (
              // Shiki escapes the source itself; the same engine is used by the
              // Markdown viewer and the Code Note preview.
              // biome-ignore lint/security/noDangerouslySetInnerHtml: Shiki-escaped source from the one shared highlighter
              <pre dangerouslySetInnerHTML={{ __html: highlighted.html }} />
            ) : (
              <pre>{highlighted.plain}</pre>
            )}
          </div>
        )
      case 'text':
        return (
          <pre className={`${classes.document} ${RTWIKI_SCROLL}`} data-testid="file-note-text">
            {text ?? ''}
          </pre>
        )
      case 'html':
        return htmlContent === null ? null : (
          <div className={classes.htmlFrame} data-testid="file-note-html">
            <PreviewFrame content={htmlContent} execution="inert" />
          </div>
        )
      case 'image':
        return (
          <div className={classes.imagePane} data-testid="file-note-image">
            <img src={attachmentUrl} alt={content.displayName ?? UI_TEXT.fileNote} />
          </div>
        )
      case 'media':
        return mediaPlayable ? (
          <div className={classes.imagePane} data-testid="file-note-media">
            {strategy.mediaType === 'audio' ? (
              // biome-ignore lint/a11y/useMediaCaption: user-uploaded attachment; no caption track is available
              <audio controls src={attachmentUrl} />
            ) : (
              // biome-ignore lint/a11y/useMediaCaption: user-uploaded attachment; no caption track is available
              <video controls src={attachmentUrl} />
            )}
          </div>
        ) : (
          <Alert icon={<IconInfoCircle size={16} />} color="blue" variant="light">
            {UI_TEXT.fileNoteMediaUnsupported}
          </Alert>
        )
      case 'unsupported':
        return (
          <Alert
            icon={<IconFileAlert size={16} />}
            color="orange"
            variant="light"
            data-testid="file-note-unsupported"
          >
            {UI_TEXT.fileNoteUnsupported}
          </Alert>
        )
    }
  }

  if (content === null && initial.raw !== '') {
    return (
      <Stack gap="sm" p="md" data-testid="file-note-workspace">
        <Alert color="red" variant="light">
          {UI_TEXT.fileNoteParseError}
        </Alert>
        <Text component="pre" className={classes.raw} data-testid="file-note-preserved-raw">
          {initial.raw}
        </Text>
      </Stack>
    )
  }

  return (
    <Stack gap="xs" p="md" className={classes.root} data-testid="file-note-workspace">
      {/*
       * The file actions live in the shared toolbar shell now, not in a second
       * row here. Every page type shows the same bar; only the controls slotted
       * into it differ.
       */}

      {actionError !== null ? (
        <Alert icon={<IconAlertCircle size={16} />} color="red" variant="light">
          {actionError}
        </Alert>
      ) : null}

      {conversionWarning !== null ? (
        <Alert icon={<IconInfoCircle size={16} />} color="orange" variant="light" role="status">
          {conversionWarning}
        </Alert>
      ) : null}

      {content === null ? (
        <>
          <Alert icon={<IconInfoCircle size={16} />} color="blue" variant="light">
            {UI_TEXT.fileNoteNoAttachment}
          </Alert>
          <Group gap="sm" wrap="wrap">
            <Button
              size="compact-sm"
              variant="light"
              disabled={revisionBusy || saving}
              onClick={() => void quickCreateBlank('docx')}
              data-testid="file-note-new-docx"
            >
              {UI_TEXT.fileNoteNewDocument}
            </Button>
            <Button
              size="compact-sm"
              variant="light"
              disabled={revisionBusy || saving}
              onClick={() => void quickCreateBlank('xlsx')}
              data-testid="file-note-new-xlsx"
            >
              {UI_TEXT.fileNoteNewSpreadsheet}
            </Button>
            <Button
              size="compact-sm"
              variant="light"
              disabled={revisionBusy || saving}
              onClick={() => void quickCreateBlank('pptx')}
              data-testid="file-note-new-pptx"
            >
              {UI_TEXT.fileNoteNewPresentation}
            </Button>
          </Group>
        </>
      ) : (
        <>
          {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: preview state; aria-readonly conveys edit mode to assistive tech */}
          <div
            className={classes.preview}
            aria-readonly={!editing}
            aria-label={editing ? UI_TEXT.fileNoteEditing : UI_TEXT.fileNoteReadOnly}
          >
            {renderPreview()}
          </div>
        </>
      )}

      <Modal
        opened={flushPromptOpen}
        onClose={() => {
          if (!saving) resolveFlush('cancel')
        }}
        title={UI_TEXT.fileNoteUnsavedTitle}
        data-testid="file-note-flush-prompt"
      >
        <Stack gap="md">
          <Text size="sm">{UI_TEXT.fileNoteUnsavedPrompt}</Text>
          <Group justify="flex-end">
            <Button
              variant="light"
              onClick={() => resolveFlush('cancel')}
              data-testid="file-note-flush-cancel"
            >
              {UI_TEXT.cancelButton}
            </Button>
            <Button
              variant="light"
              color="red"
              onClick={() => resolveFlush('discard')}
              data-testid="file-note-flush-discard"
            >
              {UI_TEXT.fileNoteDiscardChanges}
            </Button>
            <Button
              onClick={() => resolveFlush('save')}
              loading={saving}
              data-testid="file-note-flush-save"
            >
              {UI_TEXT.fileNoteSaveChanges}
            </Button>
          </Group>
        </Stack>
      </Modal>
    </Stack>
  )
}
