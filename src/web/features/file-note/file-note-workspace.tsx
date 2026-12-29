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
import { themeStyle, useThemeRoot } from '@p10node/office-engine'
import { FILE_NOTE_SAVE_TIMEOUT_MS } from '@rtwiki/shared/constants'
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
  IconExternalLink,
  IconFileAlert,
  IconInfoCircle,
  IconUpload,
  IconWorld
} from '@tabler/icons-react'
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { LoadingState } from '../../components/workspace-state.js'
import { UI_TEXT } from '../../config/index.js'
import { type FileNoteSurfaceSettlement, isCloseQuiesced } from '../../services/close-quiesce.js'
import { convertPage, PageVersionConflictError } from '../../services/pages-api.js'
import type { PendingFileNotePayload } from '../../services/pages-conflict.js'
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
  FileNoteAmbiguousUploadError,
  fetchAttachmentBytes,
  fetchAttachmentText,
  reconcileAmbiguousFileNoteRevision,
  replaceFileNoteRevision
} from './file-note-api.js'
import { fileNoteEngineTheme } from './file-note-engine-theme.js'
import classes from './file-note-workspace.module.css'
import {
  type FilePreviewStrategy,
  fileNoteFormatLabel,
  fileNoteOpenUrl,
  isMacroOrTemplateFormat,
  resolvePreviewStrategy
} from './preview-strategy.js'

/** Dedicated full-page workspace for the File Note type (atomic revision & sandboxed preview). */
export interface FileNoteWorkspaceProps {
  pageId: string
  version: number
  storedContent: string
  createdDate?: string
  updatedDate?: string
  readOnly?: boolean
  onPageReplaced?: (page: Page) => void
  onReportConflict?: (
    offeredVersion: number,
    pendingFileNote: PendingFileNotePayload | undefined,
    message: string,
    actionKind?: 'file-note-revision' | 'convert',
    pendingConvertTarget?: string
  ) => void
  onFlushRef?: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSettlementRef?: (fn: (() => FileNoteSurfaceSettlement) | null) => void
  onSaveStateChange?: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  onFileNoteStatusChange?: (status: FileNoteStatus | null) => void
  onToolbarReady?: (node: ReactNode | null) => void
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
  readOnly = false,
  onPageReplaced,
  onReportConflict,
  onFlushRef,
  onSettlementRef,
  onSaveStateChange,
  onFileNoteStatusChange,
  onToolbarReady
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
  // Phase 2 editing state, reported by the viewer seam (ADR-038). Office
  // documents are always editable (Track H): the engine reports editing from
  // load, and there is no toggle to change it.
  const [editing, setEditing] = useState(false)
  // True from the moment saveViaController starts until it settles: drives
  // the viewer's inert input-blocking overlay for the whole flight (ADR-045).
  const [saveInFlight, setSaveInFlight] = useState(false)
  const [dirty, setDirty] = useState(false)
  const [engineSaving, setEngineSaving] = useState(false)
  const [saveBusy, setSaveBusy] = useState(false)
  const [flushPromptOpen, setFlushPromptOpen] = useState(false)
  const [pendingRetry, setPendingRetry] = useState<PendingFileNotePayload | null>(null)
  const pendingRetryRef = useRef<PendingFileNotePayload | null>(null)
  const setPendingRetryPayload = useCallback((payload: PendingFileNotePayload | null): void => {
    pendingRetryRef.current = payload
    setPendingRetry(payload)
  }, [])

  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const viewerHandleRef = useRef<DocumentViewerHandle | null>(null)
  const dirtyRef = useRef(false)
  const editingRef = useRef(false)
  const saveResolverRef = useRef<((ok: boolean) => void) | null>(null)
  const saveFailedRef = useRef(false)
  const savingRef = useRef(false)
  const convertingRef = useRef(false)
  const currentVersionRef = useRef(version)
  const versionPageIdRef = useRef(pageId)
  useEffect(() => {
    if (versionPageIdRef.current !== pageId) {
      versionPageIdRef.current = pageId
      currentVersionRef.current = version
      return
    }
    if (
      !dirtyRef.current &&
      pendingRetryRef.current === null &&
      version > currentVersionRef.current
    ) {
      currentVersionRef.current = version
    }
  }, [pageId, version])
  const flushResolverRef = useRef<((choice: 'save' | 'discard' | 'cancel') => void) | null>(null)
  const flushPromiseRef = useRef<Promise<boolean | 'cancelled'> | null>(null)
  const colorScheme = useComputedColorScheme('light')
  const viewerTheme: 'light' | 'dark' = colorScheme === 'dark' ? 'dark' : 'light'
  const saving = engineSaving || saveBusy
  const ebarSlotRef = useRef<HTMLDivElement | null>(null)
  const ebarEngineTheme = useMemo(() => fileNoteEngineTheme(viewerTheme), [viewerTheme])
  const { className: ebarSlotClassName } = useThemeRoot(ebarEngineTheme, undefined, {
    host: true
  })
  const ebarSlotStyle = useMemo(
    () => themeStyle(ebarEngineTheme, viewerTheme === 'dark'),
    [ebarEngineTheme, viewerTheme]
  )
  const inputBlocked = saveInFlight || revisionBusy || readOnly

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
      const effectiveDirty = state.dirty || saveFailedRef.current
      dirtyRef.current = effectiveDirty
      editingRef.current = state.editing
      setDirty(effectiveDirty)
      setEditing(state.editing)
      // After a failed save the engine may leave its saving flag set; the
      // workspace owns the failure state, so do not let it stick.
      setEngineSaving(state.saving && !saveFailedRef.current)
      onSaveStateChange?.({
        isDirty: effectiveDirty || state.saving,
        saveState: state.saving ? 'saving' : effectiveDirty ? 'pending' : 'clean'
      })
    },
    [onSaveStateChange]
  )

  const handleRevisionFailure = useCallback(
    async (
      err: unknown,
      pending: PendingFileNotePayload,
      keepDirty: boolean
    ): Promise<'committed' | 'failed'> => {
      if (err instanceof FileNoteAmbiguousUploadError) {
        try {
          const expectedVer = pending.expectedVersion ?? currentVersionRef.current
          const outcome = await reconcileAmbiguousFileNoteRevision(
            pageId,
            expectedVer,
            pending.file,
            { displayName: pending.displayName, detectedFormat: pending.detectedFormat }
          )
          if (outcome.kind === 'committed') {
            currentVersionRef.current = outcome.page.version
            onPageReplaced?.(outcome.page)
            saveFailedRef.current = false
            dirtyRef.current = false
            setDirty(false)
            setPendingRetryPayload(null)
            setActionError(null)
            onSaveStateChange?.({ isDirty: false, saveState: 'saved' })
            return 'committed'
          }
          if (outcome.kind === 'conflict' || outcome.kind === 'missing') {
            const msg =
              outcome.kind === 'missing' ? 'This page no longer exists on the server.' : err.message
            setPendingRetryPayload(null)
            onReportConflict?.(expectedVer, pending, msg, 'file-note-revision')
            saveFailedRef.current = true
            dirtyRef.current = true
            setDirty(true)
            setActionError(msg)
            onSaveStateChange?.({ isDirty: true, saveState: 'error', error: msg })
            return 'failed'
          }
          setPendingRetryPayload(pending)
        } catch {
          setPendingRetryPayload(pending)
        }
      } else if (err instanceof PageVersionConflictError) {
        setPendingRetryPayload(null)
        onReportConflict?.(err.offeredVersion, pending, err.message, 'file-note-revision')
      } else {
        setPendingRetryPayload(pending)
      }
      const message = err instanceof Error ? err.message : UI_TEXT.fileNoteUploadFailed
      saveFailedRef.current = true
      if (keepDirty) {
        dirtyRef.current = true
        setDirty(true)
      }
      setActionError(message)
      onSaveStateChange?.({ isDirty: keepDirty, saveState: 'error', error: message })
      return 'failed'
    },
    [pageId, onPageReplaced, onReportConflict, onSaveStateChange, setPendingRetryPayload]
  )

  const handleEngineSave = useCallback(
    async (blob: Blob, name: string): Promise<void> => {
      setSaveBusy(true)
      setActionError(null)
      const displayName = name || content?.displayName || 'document'
      const file = blobToFile(blob, displayName)
      const expectedVersion = currentVersionRef.current
      const pending: PendingFileNotePayload = {
        file,
        displayName,
        detectedFormat: file.type,
        expectedVersion
      }
      try {
        const result = await replaceFileNoteRevision(
          file,
          pageId,
          expectedVersion,
          displayName,
          file.type
        )
        currentVersionRef.current = result.page.version
        onPageReplaced?.(result.page)
        saveFailedRef.current = false
        setPendingRetryPayload(null)
        onSaveStateChange?.({ isDirty: false, saveState: 'saved' })
        saveResolverRef.current?.(true)
      } catch (err) {
        const status = await handleRevisionFailure(err, pending, true)
        if (status === 'committed') {
          saveResolverRef.current?.(true)
          return
        }
        setEngineSaving(false)
        saveResolverRef.current?.(false)
        throw err
      } finally {
        setSaveBusy(false)
        saveResolverRef.current = null
      }
    },
    [
      pageId,
      content?.displayName,
      onPageReplaced,
      onSaveStateChange,
      handleRevisionFailure,
      setPendingRetryPayload
    ]
  )

  const saveViaController = useCallback(async (): Promise<boolean> => {
    const handle = viewerHandleRef.current
    if (!handle) return false
    if (savingRef.current) return false
    savingRef.current = true
    setSaveInFlight(true)
    try {
      let resolveSave: ((ok: boolean) => void) | null = null
      const done = new Promise<boolean>((resolve) => {
        resolveSave = resolve
        saveResolverRef.current = resolve
      })
      try {
        await handle.save()
      } catch {
        setEngineSaving(false)
        saveResolverRef.current?.(false)
        saveResolverRef.current = null
        return false
      }
      let timer: ReturnType<typeof setTimeout> | undefined
      const timeout = new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), FILE_NOTE_SAVE_TIMEOUT_MS)
      })
      const result = await Promise.race([done, timeout])
      if (timer !== undefined) clearTimeout(timer)
      if (resolveSave !== null && saveResolverRef.current === resolveSave) {
        saveResolverRef.current = null
      }
      return result
    } finally {
      savingRef.current = false
      setSaveInFlight(false)
    }
  }, [])

  const resolveFlush = useCallback((choice: 'save' | 'discard' | 'cancel') => {
    setFlushPromptOpen(false)
    const resolve = flushResolverRef.current
    flushResolverRef.current = null
    resolve?.(choice)
  }, [])

  const flush = useCallback((): Promise<boolean | 'cancelled'> => {
    if (flushPromiseRef.current) {
      if (isCloseQuiesced() && flushResolverRef.current) resolveFlush('save')
      return flushPromiseRef.current
    }
    if (savingRef.current || convertingRef.current || readOnly || pendingRetryRef.current !== null) {
      return Promise.resolve(false)
    }
    if (!dirtyRef.current) return Promise.resolve(true)
    const promise = isCloseQuiesced() ? saveViaController()
      : (async (): Promise<boolean | 'cancelled'> => {
          const choice = await new Promise<'save' | 'discard' | 'cancel'>((resolve) => {
            flushResolverRef.current = resolve
            setFlushPromptOpen(true)
          })
          if (choice === 'cancel') return 'cancelled'
          if (choice === 'discard') {
            dirtyRef.current = false
            saveFailedRef.current = false
            setPendingRetryPayload(null)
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
  }, [readOnly, resolveFlush, saveViaController, setPendingRetryPayload])

  useEffect(() => {
    onFlushRef?.(flush)
    onSettlementRef?.(() => ({
      kind: 'file', pageId, dirty: dirtyRef.current, saving: savingRef.current,
      converting: convertingRef.current, hasPendingRetry: pendingRetryRef.current !== null
    }))
    return () => { onFlushRef?.(null); onSettlementRef?.(null) }
  }, [flush, onFlushRef, onSettlementRef, pageId])

  // Resolve any pending flush prompt as cancel on unmount.
  useEffect(() => {
    return () => {
      flushResolverRef.current?.('cancel')
      flushResolverRef.current = null
    }
  }, [])

  // Capture-phase Ctrl+S routes through saveViaController when dirty.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (!((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's')) return
      if (isCloseQuiesced()) { event.preventDefault(); event.stopPropagation(); return }
      if (!dirtyRef.current || readOnly) return
      event.preventDefault()
      event.stopPropagation()
      void saveViaController()
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [saveViaController, readOnly])

  const uploadFileRevision = useCallback(
    async (
      file: File,
      displayName: string,
      detectedFormat: string,
      expectedVersionOverride?: number
    ): Promise<void> => {
      if (savingRef.current || readOnly || isCloseQuiesced()) return
      savingRef.current = true
      const wasDirty = dirtyRef.current
      const expectedVersion = expectedVersionOverride ?? currentVersionRef.current
      const pending: PendingFileNotePayload = { file, displayName, detectedFormat, expectedVersion }
      setRevisionBusy(true)
      setActionError(null)
      onSaveStateChange?.({ isDirty: true, saveState: 'saving' })
      try {
        const result = await replaceFileNoteRevision(file, pageId, expectedVersion, displayName, detectedFormat)
        currentVersionRef.current = result.page.version
        onPageReplaced?.(result.page)
        saveFailedRef.current = false
        dirtyRef.current = false
        setDirty(false)
        setPendingRetryPayload(null)
        onSaveStateChange?.({ isDirty: false, saveState: 'saved' })
      } catch (err) {
        await handleRevisionFailure(err, pending, wasDirty || true)
      } finally {
        setRevisionBusy(false)
        savingRef.current = false
      }
    },
    [pageId, readOnly, onPageReplaced, onSaveStateChange, handleRevisionFailure, setPendingRetryPayload]
  )

  const handleFileChosen = useCallback(
    async (file: File | undefined): Promise<void> => {
      if (!file) return
      await uploadFileRevision(file, file.name, file.type || 'application/octet-stream')
    },
    [uploadFileRevision]
  )

  const retryPendingUpload = useCallback(async (): Promise<void> => {
    const pending = pendingRetryRef.current
    if (!pending) return
    await uploadFileRevision(pending.file, pending.displayName, pending.detectedFormat, pending.expectedVersion)
  }, [uploadFileRevision])

  const quickCreateBlank = useCallback(
    async (kind: BlankOfficeKind): Promise<void> => {
      const name = blankOfficeDisplayName(kind)
      const mime = BLANK_OFFICE_MIME[kind]
      const file = new File([buildBlankOfficeFile(kind)], name, { type: mime })
      await uploadFileRevision(file, name, mime)
    },
    [uploadFileRevision]
  )

  const openFilePicker = useCallback(() => {
    fileInputRef.current?.click()
  }, [])

  const handleConvertToHtml = useCallback(async (): Promise<void> => {
    if (convertingRef.current || savingRef.current || readOnly || isCloseQuiesced()) return
    const versionBefore = currentVersionRef.current
    if (dirtyRef.current || editingRef.current) {
      const ok = await flush()
      if (ok !== true) return
      if (currentVersionRef.current !== versionBefore) {
        setConversionWarning(UI_TEXT.fileNoteConvertAfterSave)
        return
      }
    }
    if (convertingRef.current || savingRef.current || readOnly) return
    convertingRef.current = true
    setRevisionBusy(true)
    setActionError(null)
    setConversionWarning(null)
    try {
      const result = await convertPage(pageId, 'html', currentVersionRef.current)
      currentVersionRef.current = result.page.version
      onPageReplaced?.(result.page)
      if (result.warning) setConversionWarning(result.warning)
    } catch (err) {
      if (err instanceof PageVersionConflictError) {
        onReportConflict?.(err.offeredVersion, undefined, err.message, 'convert', 'html')
      }
      setActionError(err instanceof Error ? err.message : UI_TEXT.convertFailedLabel)
    } finally {
      setRevisionBusy(false)
      convertingRef.current = false
    }
  }, [pageId, readOnly, flush, onPageReplaced, onReportConflict])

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

  // Phase 2 edit allowlist: DOCX/XLSX/PPTX only (non-macro/non-template).
  const canEdit =
    strategy?.kind === 'viewer' &&
    (strategy.docType === 'docx' || strategy.docType === 'xlsx' || strategy.docType === 'pptx') &&
    content !== null &&
    !isMacroOrTemplateFormat(content.detectedFormat, content.displayName)

  const toolbarNode = useMemo(
    () => (
      <Group gap="xs" wrap="nowrap" className={classes.toolbarActions}>
        <div
          ref={ebarSlotRef}
          className={`${ebarSlotClassName} rtwiki-file-note-ebar-slot ${classes.ebarSlot}`}
          style={ebarSlotStyle}
          data-testid="file-note-ebar-slot"
          inert={inputBlocked}
          aria-busy={inputBlocked || undefined}
        />
        {canEdit && content !== null ? (
          <Button
            size="compact-xs"
            variant="filled"
            leftSection={<IconDeviceFloppy size={12} />}
            onClick={() => void saveViaController()}
            loading={saving}
            disabled={!dirty || saving || inputBlocked}
            data-testid="file-note-save-button"
          >
            {UI_TEXT.fileNoteSaveChanges}
          </Button>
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
              disabled={saving || inputBlocked}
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
                  disabled={saving || inputBlocked}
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
      canEdit,
      content,
      saving,
      dirty,
      revisionBusy,
      attachmentUrl,
      viewUrl,
      saveViaController,
      openFilePicker,
      handleConvertToHtml,
      onInputChange,
      ebarSlotClassName,
      ebarSlotStyle,
      inputBlocked
    ]
  )

  // Publish into the shared toolbar row (HTML page precedent): withdraw only
  // on unmount, never on node identity change, so the row cannot flash empty
  // while the workspace re-renders.
  useEffect(() => {
    onToolbarReady?.(toolbarNode)
  }, [toolbarNode, onToolbarReady])
  useEffect(() => () => onToolbarReady?.(null), [onToolbarReady])

  const renderPreview = (): JSX.Element | null => {
    if (content === null || strategy === null) return null
    if (loading) {
      return <LoadingState label={UI_TEXT.fileNoteLoading} testId="file-note-loading" />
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
            inputBlocked={inputBlocked}
            ebarSlotRef={ebarSlotRef}
            onError={handleViewerError}
            onSave={handleEngineSave}
            onStateChange={handleViewerState}
          />
        )
        // Legacy binary Office (.doc/.xls/.ppt) has no extracted text (Track A2).
        if (
          strategy.docType === 'doc' ||
          strategy.docType === 'xls' ||
          strategy.docType === 'ppt'
        ) {
          return (
            <Stack gap="sm">
              <Alert
                icon={<IconInfoCircle size={16} />}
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
          <Alert icon={<IconInfoCircle size={16} />} variant="light">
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
    // ADR-052: the office viewer sits flush edge-to-edge on the canvas (no
    // page padding, no card framing); text-kind previews keep their padded
    // document inset unchanged.
    <Stack
      gap="xs"
      p={strategy?.kind === 'viewer' ? 0 : 'md'}
      className={classes.root}
      data-testid="file-note-workspace"
    >
      {actionError !== null ? (
        <Alert icon={<IconAlertCircle size={16} />} color="red" variant="light">
          <Group justify="space-between" gap="xs" wrap="nowrap">
            <span>{actionError}</span>
            {pendingRetry !== null ? (
              <Button
                size="compact-xs"
                variant="light"
                color="red"
                disabled={inputBlocked}
                onClick={() => void retryPendingUpload()}
                data-testid="file-note-retry-upload"
              >
                Retry upload
              </Button>
            ) : null}
          </Group>
        </Alert>
      ) : null}

      {conversionWarning !== null ? (
        <Alert icon={<IconInfoCircle size={16} />} color="orange" variant="light" role="status">
          {conversionWarning}
        </Alert>
      ) : null}

      {content === null ? (
        <>
          <Alert icon={<IconInfoCircle size={16} />} variant="light">
            {UI_TEXT.fileNoteNoAttachment}
          </Alert>
          <Group gap="sm" wrap="wrap">
            <Button
              size="compact-sm"
              variant="light"
              disabled={inputBlocked || saving}
              onClick={() => void quickCreateBlank('docx')}
              data-testid="file-note-new-docx"
            >
              {UI_TEXT.fileNoteNewDocument}
            </Button>
            <Button
              size="compact-sm"
              variant="light"
              disabled={inputBlocked || saving}
              onClick={() => void quickCreateBlank('xlsx')}
              data-testid="file-note-new-xlsx"
            >
              {UI_TEXT.fileNoteNewSpreadsheet}
            </Button>
            <Button
              size="compact-sm"
              variant="light"
              disabled={inputBlocked || saving}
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
            className={
              strategy?.kind === 'viewer'
                ? `${classes.preview} ${classes.previewFlush}`
                : classes.preview
            }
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
