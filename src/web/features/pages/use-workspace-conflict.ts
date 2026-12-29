import type { Page } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { isCloseQuiesced } from '../../services/close-quiesce.js'
import { PageVersionConflictError } from '../../services/pages-api.js'
import {
  bumpEditorGeneration,
  type ConflictChoice,
  type ConflictRecord,
  getConflictRecord,
  getEditorGeneration,
  type PendingContentSnapshot,
  type PendingFileNotePayload,
  recordConflict,
  resolveConflict,
  subscribeConflicts
} from '../../services/pages-conflict.js'

export interface AutosaveConflictHandle {
  setPaused: (paused: boolean) => void
  waitForIdle: () => Promise<void>
  acknowledgeOrDiscardRevision: (
    pageId: string,
    revision: number,
    mode: 'acknowledge' | 'discard'
  ) => boolean
  getCurrentRevision: () => number
  getPendingSnapshot: () => PendingContentSnapshot | null
}

export interface UseWorkspaceConflictOptions {
  readonly page: Page
  readonly editorId: string
  readonly onSaveContent?: (id: string, content: string, expectedVersion: number) => Promise<Page>
  readonly onRenamePage: (
    id: string,
    title: string,
    expectedVersion?: number
  ) => Promise<Page | null>
  readonly onSaveIdentity: (
    id: string,
    icon: NoteIcon | null,
    color: NoteColor | null,
    expectedVersion?: number
  ) => Promise<Page | null>
  readonly onPageReplaced?: (page: Page, source?: 'main' | 'quick-edit') => void
  readonly onDuplicateCreated?: (page: Page) => void
}

/**
 * Per-editor version ownership and conflict coordinator shared by `PageWorkspace`
 * (covering all six text workspaces, File Note, and QuickEditDialog).
 *
 * Each mounted workspace owns its own `(baseVersionRef, baseContentRef)` baseline
 * and advances it ONLY on its own confirmed server `Page`, clean external sync,
 * or explicit Reload adoption.
 */
export function useWorkspaceConflict(options: UseWorkspaceConflictOptions) {
  const {
    page,
    editorId,
    onSaveContent,
    onRenamePage,
    onSaveIdentity,
    onPageReplaced,
    onDuplicateCreated
  } = options

  const baseVersionRef = useRef<number>(page.version)
  const baseContentRef = useRef<string>(page.content)
  const prevPageIdRef = useRef<string>(page.id)
  const autosaveHandleRef = useRef<AutosaveConflictHandle | null>(null)
  const [adoptedPage, setAdoptedPage] = useState<Page | null>(null)
  const [resolving, setResolving] = useState(false)
  const [resolveError, setResolveError] = useState<string | null>(null)
  const [reloadEpoch, setReloadEpoch] = useState(0)

  // Reset baseline ONLY when switching to a different page id.
  if (prevPageIdRef.current !== page.id) {
    prevPageIdRef.current = page.id
    baseVersionRef.current = page.version
    baseContentRef.current = page.content
  }

  const effectivePage =
    adoptedPage !== null && adoptedPage.id === page.id && adoptedPage.version >= page.version
      ? adoptedPage
      : page

  const conflict = useSyncExternalStore<ConflictRecord | null>(
    subscribeConflicts,
    () => getConflictRecord(page.id, editorId),
    () => getConflictRecord(page.id, editorId)
  )

  // Pause autosave whenever this editor holds a conflict or is actively resolving.
  useEffect(() => {
    autosaveHandleRef.current?.setPaused(conflict !== null || resolving)
  }, [conflict, resolving])

  // Keep a CLEAN mounted text editor synchronized when a strictly newer server
  // version arrives (e.g. from QuickEdit or background refresh). Dirty or
  // conflicted editors are never touched here.
  useEffect(() => {
    if (conflict !== null || resolving || isCloseQuiesced()) return
    if (page.version <= baseVersionRef.current) return
    const handle = autosaveHandleRef.current
    if (!handle) return
    const pending = handle.getPendingSnapshot()
    if (pending !== null && pending.pageId === page.id) return
    const contentChanged = page.content !== baseContentRef.current
    baseVersionRef.current = page.version
    baseContentRef.current = page.content
    if (contentChanged) {
      setReloadEpoch((n) => n + 1)
    }
  }, [page.id, page.version, page.content, conflict, resolving])

  const registerAutosaveHandle = useCallback(
    (handle: AutosaveConflictHandle | null): void => {
      autosaveHandleRef.current = handle
      if (handle) {
        handle.setPaused(getConflictRecord(page.id, editorId) !== null)
      }
    },
    [page.id, editorId]
  )

  const notifyLocalEdit = useCallback((): void => {
    bumpEditorGeneration(page.id, editorId)
  }, [page.id, editorId])

  const saveContent = useCallback(
    async (id: string, content: string): Promise<Page> => {
      if (!onSaveContent) {
        return { ...page, content }
      }
      const expectedVersion = baseVersionRef.current
      const startGen = getEditorGeneration(id, editorId)
      const snapBefore = autosaveHandleRef.current?.getPendingSnapshot() ?? null
      const revisionAtSave =
        snapBefore && snapBefore.pageId === id
          ? snapBefore.revision
          : (autosaveHandleRef.current?.getCurrentRevision() ?? 0)
      try {
        const confirmed = await onSaveContent(id, content, expectedVersion)
        if (confirmed.id === page.id && confirmed.version > baseVersionRef.current) {
          baseVersionRef.current = confirmed.version
          if (getEditorGeneration(id, editorId) === startGen) {
            baseContentRef.current = confirmed.content
          }
        }
        return confirmed
      } catch (err) {
        if (err instanceof PageVersionConflictError) {
          autosaveHandleRef.current?.setPaused(true)
          const liveSnap = autosaveHandleRef.current?.getPendingSnapshot() ?? null
          const validLive = liveSnap && liveSnap.pageId === id ? liveSnap : null
          recordConflict({
            pageId: id,
            editorId,
            actionKind: 'content',
            offeredVersion: err.offeredVersion,
            serverVersion: null,
            localContent: validLive ? validLive.content : content,
            pageType: page.pageType,
            localRevision: validLive ? validLive.revision : revisionAtSave,
            message: err.message
          })
        }
        throw err
      }
    },
    [onSaveContent, page, editorId]
  )

  const rename = useCallback(
    async (title: string): Promise<boolean> => {
      const expectedVersion = baseVersionRef.current
      try {
        const confirmed = await onRenamePage(page.id, title, expectedVersion)
        if (confirmed && confirmed.version > baseVersionRef.current) {
          baseVersionRef.current = confirmed.version
        }
        return confirmed !== null
      } catch (err) {
        if (err instanceof PageVersionConflictError) {
          const liveSnap = autosaveHandleRef.current?.getPendingSnapshot() ?? null
          const validLive = liveSnap && liveSnap.pageId === page.id ? liveSnap : null
          recordConflict({
            pageId: page.id,
            editorId,
            actionKind: 'rename',
            offeredVersion: err.offeredVersion,
            serverVersion: null,
            localContent: validLive ? validLive.content : null,
            pendingTitle: title,
            pageType: page.pageType,
            localRevision: validLive ? validLive.revision : 0,
            message: err.message
          })
          return false
        }
        return false
      }
    },
    [onRenamePage, page.id, page.pageType, editorId]
  )

  const saveIdentity = useCallback(
    async (icon: NoteIcon | null, color: NoteColor | null): Promise<boolean> => {
      const expectedVersion = baseVersionRef.current
      try {
        const confirmed = await onSaveIdentity(page.id, icon, color, expectedVersion)
        if (confirmed && confirmed.version > baseVersionRef.current) {
          baseVersionRef.current = confirmed.version
        }
        return confirmed !== null
      } catch (err) {
        if (err instanceof PageVersionConflictError) {
          const liveSnap = autosaveHandleRef.current?.getPendingSnapshot() ?? null
          const validLive = liveSnap && liveSnap.pageId === page.id ? liveSnap : null
          recordConflict({
            pageId: page.id,
            editorId,
            actionKind: 'identity',
            offeredVersion: err.offeredVersion,
            serverVersion: null,
            localContent: validLive ? validLive.content : null,
            pendingIdentity: { icon, color },
            pageType: page.pageType,
            localRevision: validLive ? validLive.revision : 0,
            message: err.message
          })
          return false
        }
        return false
      }
    },
    [onSaveIdentity, page.id, page.pageType, editorId]
  )

  const reportFileNoteConflict = useCallback(
    (
      offeredVersion: number,
      pendingFileNote: PendingFileNotePayload | undefined,
      message: string,
      actionKind: 'file-note-revision' | 'convert' = 'file-note-revision',
      pendingConvertTarget?: string
    ): void => {
      recordConflict({
        pageId: page.id,
        editorId,
        actionKind,
        offeredVersion,
        serverVersion: null,
        localContent: page.content,
        pendingFileNote,
        pendingConvertTarget,
        pageType: page.pageType,
        localRevision: 0,
        message
      })
    },
    [page.id, page.content, page.pageType, editorId]
  )

  const adoptConfirmedPage = useCallback(
    (confirmed: Page): void => {
      if (confirmed.id === page.id && confirmed.version > baseVersionRef.current) {
        baseVersionRef.current = confirmed.version
        baseContentRef.current = confirmed.content
      }
      onPageReplaced?.(confirmed, editorId === 'quick-edit' ? 'quick-edit' : 'main')
    },
    [page.id, editorId, onPageReplaced]
  )

  const handleResolve = useCallback(
    async (choice: ConflictChoice): Promise<void> => {
      if (resolving) return
      setResolving(true)
      setResolveError(null)
      const source = editorId === 'quick-edit' ? 'quick-edit' : 'main'
      let splitMetadataConflict = false
      try {
        const outcome = await resolveConflict(page.id, editorId, choice, {
          baseTitle: page.title || 'Untitled',
          waitForIdle: () => autosaveHandleRef.current?.waitForIdle() ?? Promise.resolve(),
          getPendingSnapshot: () => autosaveHandleRef.current?.getPendingSnapshot() ?? null,
          beforeClear: (ctx) => {
            const genMatches = getEditorGeneration(page.id, editorId) === ctx.generation
            if (ctx.choice === 'reload') {
              if (!genMatches) return false
              if (ctx.acknowledgedRevision !== null) {
                const settled = autosaveHandleRef.current?.acknowledgeOrDiscardRevision(
                  page.id,
                  ctx.acknowledgedRevision,
                  'discard'
                )
                if (settled === false) return false
              }
              baseVersionRef.current = ctx.page.version
              baseContentRef.current = ctx.page.content
              setAdoptedPage(ctx.page)
              onPageReplaced?.(ctx.page, source)
              setReloadEpoch((n) => n + 1)
              return true
            }
            if (ctx.actionKind === 'content') {
              if (!genMatches) return false
              if (ctx.acknowledgedRevision !== null) {
                const settled = autosaveHandleRef.current?.acknowledgeOrDiscardRevision(
                  page.id,
                  ctx.acknowledgedRevision,
                  'acknowledge'
                )
                if (settled === false) return false
              }
              baseVersionRef.current = ctx.page.version
              baseContentRef.current = ctx.page.content
              setAdoptedPage(ctx.page)
              onPageReplaced?.(ctx.page, source)
              return true
            }
            if (ctx.actionKind === 'rename' || ctx.actionKind === 'identity') {
              // Resolving metadata must NEVER silently authorize overwriting
              // independently changed server content.
              const pending = autosaveHandleRef.current?.getPendingSnapshot() ?? null
              const hasLocalContent = pending !== null && pending.pageId === page.id
              const serverContentChanged = ctx.page.content !== baseContentRef.current
              if (hasLocalContent && serverContentChanged) {
                autosaveHandleRef.current?.setPaused(true)
                recordConflict({
                  pageId: page.id,
                  editorId,
                  actionKind: 'content',
                  offeredVersion: baseVersionRef.current,
                  serverVersion: ctx.page.version,
                  localContent: pending.content,
                  pageType: ctx.page.pageType,
                  localRevision: pending.revision,
                  message:
                    'Metadata was saved, but the page content also changed elsewhere. Review before saving your edits.'
                })
                splitMetadataConflict = true
                onPageReplaced?.(ctx.page, source)
                return false
              }
              baseVersionRef.current = ctx.page.version
              setAdoptedPage(ctx.page)
              if (!hasLocalContent && serverContentChanged) {
                baseContentRef.current = ctx.page.content
                onPageReplaced?.(ctx.page, source)
                setReloadEpoch((n) => n + 1)
              } else {
                onPageReplaced?.(ctx.page, source)
              }
              return true
            }
            baseVersionRef.current = ctx.page.version
            baseContentRef.current = ctx.page.content
            setAdoptedPage(ctx.page)
            onPageReplaced?.(ctx.page, source)
            setReloadEpoch((n) => n + 1)
            return true
          }
        })

        if (outcome.kind === 'duplicated') {
          onDuplicateCreated?.(outcome.page)
        } else if (outcome.kind === 'second-conflict') {
          setResolveError(
            `The page changed again on the server (version ${outcome.serverPage.version}). Review and try again.`
          )
        } else if (outcome.kind === 'stale-generation' && !splitMetadataConflict) {
          setResolveError(
            'Newer local edits were detected; conflict resolution was stopped to protect them.'
          )
        } else if (outcome.kind === 'missing-content') {
          setResolveError(
            'No unsaved local content is available to write. Reload the server version instead.'
          )
        }
      } catch (err) {
        setResolveError(err instanceof Error ? err.message : 'Conflict resolution failed.')
      } finally {
        setResolving(false)
      }
    },
    [resolving, page.id, page.title, editorId, onPageReplaced, onDuplicateCreated]
  )

  return {
    effectivePage,
    baseVersionRef,
    conflict,
    resolving,
    resolveError,
    reloadEpoch,
    registerAutosaveHandle,
    getAutosaveHandle: () => autosaveHandleRef.current,
    notifyLocalEdit,
    saveContent,
    rename,
    saveIdentity,
    reportFileNoteConflict,
    adoptConfirmedPage,
    handleResolve
  }
}
