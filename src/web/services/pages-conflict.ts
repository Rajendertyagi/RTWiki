import type { Page } from '@rtwiki/shared/contracts/pages'
import { replaceFileNoteRevision } from '../features/file-note/file-note-api.js'
import { ApiError } from './http.js'
import { confirmImport, previewImport } from './import-api.js'
import {
  createPage,
  getPage,
  observeConfirmedPage,
  PageVersionConflictError,
  resolveConflictedConvert,
  resolveConflictedUpdate
} from './pages-api.js'
import {
  __resetConflictRegistryForTests,
  bumpEditorGeneration,
  type ConflictActionKind,
  type ConflictRecord,
  clearEditorConflict,
  getConflictRecord,
  getEditorGeneration,
  hasAnyConflictForPage,
  type PendingFileNotePayload,
  recordConflict,
  subscribeConflicts,
  updateConflictRecord
} from './pages-conflict-registry.js'

export type { ConflictActionKind, ConflictRecord, PendingFileNotePayload }
export {
  bumpEditorGeneration,
  clearEditorConflict,
  getConflictRecord,
  getEditorGeneration,
  hasAnyConflictForPage,
  recordConflict,
  subscribeConflicts
}

export type ConflictChoice = 'overwrite' | 'reload' | 'duplicate' | 'dismiss' | 'reopen'

export interface PendingContentSnapshot {
  readonly pageId: string
  readonly content: string
  readonly revision: number
}

export type ConflictResolutionOutcome =
  | {
      kind: 'resolved'
      choice: 'overwrite' | 'reload'
      page: Page
      generation: number
      acknowledgedRevision: number | null
      actionKind: ConflictActionKind
    }
  | { kind: 'duplicated'; page: Page }
  | { kind: 'dismissed'; record: ConflictRecord }
  | { kind: 'reopened'; record: ConflictRecord }
  | { kind: 'stale-generation'; record: ConflictRecord; serverPage?: Page }
  | { kind: 'second-conflict'; record: ConflictRecord; serverPage: Page }
  | { kind: 'server-missing'; record: ConflictRecord }
  | { kind: 'missing-content'; record: ConflictRecord }
  | { kind: 'no-conflict' }

const pageLocks = new Map<string, Promise<unknown>>()

/** @internal Test helper to reset conflict registry and locks. */
export function __resetConflictsForTests(): void {
  pageLocks.clear()
  __resetConflictRegistryForTests()
}

function isNotFoundError(err: unknown): boolean {
  return err instanceof ApiError && err.status === 404
}

async function withPageLock<T>(pageId: string, task: () => Promise<T>): Promise<T> {
  const prior = pageLocks.get(pageId) ?? Promise.resolve()
  const run = prior.then(task, task)
  pageLocks.set(pageId, run)
  try {
    return await run
  } finally {
    if (pageLocks.get(pageId) === run) {
      pageLocks.delete(pageId)
    }
  }
}

async function fetchLatestOrMissing(
  pageId: string,
  signal?: AbortSignal
): Promise<{ ok: true; page: Page } | { ok: false; missing: true }> {
  try {
    const page = await getPage(pageId, signal)
    return { ok: true, page }
  } catch (err) {
    if (isNotFoundError(err)) {
      return { ok: false, missing: true }
    }
    throw err
  }
}

async function createDuplicateForConflict(
  record: ConflictRecord,
  baseTitle: string,
  content: string | null,
  signal?: AbortSignal
): Promise<Page | null> {
  if (record.actionKind === 'file-note-revision' && record.pendingFileNote) {
    const { file, displayName } = record.pendingFileNote
    const preview = await previewImport([file], {
      intent: 'file-note',
      title: `${baseTitle} (Copy)` || displayName
    })
    const confirmed = await confirmImport(preview.previewId)
    const created = confirmed.pages[0]
    if (!created) {
      throw new Error('Could not save duplicate File Note.')
    }
    return created
  }

  if (content === null) {
    return null
  }

  return createPage(
    {
      title: `${baseTitle} (Copy)`,
      pageType: record.pageType,
      content
    },
    signal
  )
}

export interface ConflictAdoptionContext {
  readonly choice: 'overwrite' | 'reload'
  readonly page: Page
  readonly generation: number
  readonly acknowledgedRevision: number | null
  readonly actionKind: ConflictActionKind
}

export interface ResolveConflictOptions {
  readonly baseTitle: string
  readonly waitForIdle?: () => Promise<void>
  readonly getPendingSnapshot?: () => PendingContentSnapshot | null
  /**
   * Invoked BEFORE clearing the editor conflict record. Return `false` if
   * adoption was aborted (e.g. stale generation) or replaced with a new
   * content conflict so the registry never loses protection mid-transition.
   */
  readonly beforeClear?: (ctx: ConflictAdoptionContext) => boolean
  readonly signal?: AbortSignal
}

/**
 * Per-page serialized conflict resolution. Never retries automatically on a
 * second 409, never substitutes missing content with `""`, revalidates editor
 * generation after every async boundary, and never clears another editor's
 * conflict record.
 */
export async function resolveConflict(
  pageId: string,
  editorId: string,
  choice: ConflictChoice,
  options: ResolveConflictOptions
): Promise<ConflictResolutionOutcome> {
  return withPageLock(pageId, async () => {
    const record = getConflictRecord(pageId, editorId)
    if (!record) return { kind: 'no-conflict' }

    if (choice === 'dismiss') {
      const updated = updateConflictRecord(pageId, editorId, (prev) => ({
        ...prev,
        dismissed: true
      }))
      return { kind: 'dismissed', record: updated ?? record }
    }

    if (choice === 'reopen') {
      const updated = updateConflictRecord(pageId, editorId, (prev) => ({
        ...prev,
        dismissed: false
      }))
      return { kind: 'reopened', record: updated ?? record }
    }

    if (options.waitForIdle) {
      await options.waitForIdle()
    }

    // Snapshot generation and live (content, revision) pair together AFTER
    // any in-flight save settles, while the editor is read-only for resolution.
    const startGen = getEditorGeneration(pageId, editorId)
    const liveSnapshot = options.getPendingSnapshot?.() ?? null
    const validLive = liveSnapshot && liveSnapshot.pageId === pageId ? liveSnapshot : null
    const effectiveContent = validLive ? validLive.content : record.localContent
    const effectiveRevision = validLive ? validLive.revision : record.localRevision

    if (choice === 'duplicate') {
      const duplicated = await createDuplicateForConflict(
        record,
        options.baseTitle,
        effectiveContent,
        options.signal
      )
      if (!duplicated) {
        return { kind: 'missing-content', record }
      }
      return { kind: 'duplicated', page: duplicated }
    }

    const latestResult = await fetchLatestOrMissing(pageId, options.signal)
    if (!latestResult.ok) {
      const missingRecord = updateConflictRecord(pageId, editorId, (prev) => ({
        ...prev,
        serverMissing: true,
        dismissed: false
      }))
      return { kind: 'server-missing', record: missingRecord ?? record }
    }

    const serverPage = latestResult.page
    // Revalidate editor generation after the async GET round-trip.
    if (getEditorGeneration(pageId, editorId) !== startGen) {
      const updated = updateConflictRecord(pageId, editorId, (prev) => ({
        ...prev,
        serverVersion: serverPage.version,
        dismissed: false
      }))
      return { kind: 'stale-generation', record: updated ?? record, serverPage }
    }

    if (choice === 'reload') {
      observeConfirmedPage(serverPage)
      const ctx: ConflictAdoptionContext = {
        choice: 'reload',
        page: serverPage,
        generation: startGen,
        acknowledgedRevision: effectiveRevision > 0 ? effectiveRevision : null,
        actionKind: record.actionKind
      }
      if (options.beforeClear && !options.beforeClear(ctx)) {
        const updated = updateConflictRecord(pageId, editorId, (prev) => ({
          ...prev,
          serverVersion: serverPage.version,
          dismissed: false
        }))
        return { kind: 'stale-generation', record: updated ?? record, serverPage }
      }
      clearEditorConflict(pageId, editorId)
      return { kind: 'resolved', ...ctx }
    }

    // Explicit Overwrite with freshly fetched expected version.
    try {
      let confirmed: Page
      if (record.actionKind === 'convert' && record.pendingConvertTarget) {
        const res = await resolveConflictedConvert(
          pageId,
          record.pendingConvertTarget,
          serverPage.version,
          options.signal
        )
        confirmed = res.page
      } else if (record.actionKind === 'file-note-revision' && record.pendingFileNote) {
        const res = await replaceFileNoteRevision(
          record.pendingFileNote.file,
          pageId,
          serverPage.version,
          record.pendingFileNote.displayName,
          record.pendingFileNote.detectedFormat,
          { resolveConflict: true }
        )
        confirmed = res.page
      } else if (record.actionKind === 'rename' && record.pendingTitle !== undefined) {
        confirmed = await resolveConflictedUpdate(
          pageId,
          { title: record.pendingTitle, version: serverPage.version },
          options.signal
        )
      } else if (record.actionKind === 'identity' && record.pendingIdentity) {
        confirmed = await resolveConflictedUpdate(
          pageId,
          {
            icon: record.pendingIdentity.icon,
            color: record.pendingIdentity.color,
            version: serverPage.version
          },
          options.signal
        )
      } else {
        if (effectiveContent === null) {
          return { kind: 'missing-content', record }
        }
        confirmed = await resolveConflictedUpdate(
          pageId,
          { content: effectiveContent, version: serverPage.version },
          options.signal
        )
      }

      // Revalidate editor generation after the async write completes.
      if (getEditorGeneration(pageId, editorId) !== startGen) {
        const updated = updateConflictRecord(pageId, editorId, (prev) => ({
          ...prev,
          serverVersion: confirmed.version,
          dismissed: false
        }))
        return { kind: 'stale-generation', record: updated ?? record, serverPage: confirmed }
      }

      const ctx: ConflictAdoptionContext = {
        choice: 'overwrite',
        page: confirmed,
        generation: startGen,
        acknowledgedRevision:
          record.actionKind === 'content' && effectiveRevision > 0 ? effectiveRevision : null,
        actionKind: record.actionKind
      }
      if (options.beforeClear && !options.beforeClear(ctx)) {
        const current = getConflictRecord(pageId, editorId) ?? record
        return { kind: 'stale-generation', record: current, serverPage: confirmed }
      }
      clearEditorConflict(pageId, editorId)
      return { kind: 'resolved', ...ctx }
    } catch (err) {
      if (err instanceof PageVersionConflictError) {
        // Second 409: refetch once to update serverVersion, keep latch + local content, stop.
        const refetched = await fetchLatestOrMissing(pageId, options.signal)
        if (!refetched.ok) {
          const missingRecord = updateConflictRecord(pageId, editorId, (prev) => ({
            ...prev,
            serverMissing: true,
            dismissed: false
          }))
          return { kind: 'server-missing', record: missingRecord ?? record }
        }
        const updated = updateConflictRecord(pageId, editorId, (prev) => ({
          ...prev,
          serverVersion: refetched.page.version,
          dismissed: false
        }))
        return { kind: 'second-conflict', record: updated ?? record, serverPage: refetched.page }
      }
      throw err
    }
  })
}

export { getPage }
