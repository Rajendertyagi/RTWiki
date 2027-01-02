import type {
  BatchMovePageInput,
  PageDocument,
  PageSummary,
  PageType
} from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { pageDocumentToSummary } from '@rtwiki/shared/schemas/pages'
import type { QueryClient } from '@tanstack/react-query'
import type { MoveReconciliation, PagesResult } from '../services/pages-api.js'
import { getConflictRecord, recordConflict } from '../services/pages-conflict.js'
import { pageQueryKeys } from '../services/query-options.js'

export type MutationStatus = 'idle' | 'saving' | 'saved' | 'error'

export interface PagesController {
  pages: PageSummary[]
  selectedPageId: string | null
  selectedPage: PageDocument | null
  selectedPageLoading: boolean
  selectedPageError: string | null
  loading: boolean
  error: string | null
  searchQuery: string
  setSearchQuery: (query: string) => void
  /** True while showing previous search results via `keepPreviousData` during a new search fetch. */
  isSearchPlaceholder: boolean
  /** Local, client-only sidebar tree filter (never triggers server search). */
  sidebarFilter: string
  setSidebarFilter: (value: string) => void
  selectPage: (id: string | null) => void
  createPage: (
    title: string,
    pageType: PageType,
    content?: string,
    templateId?: string
  ) => Promise<PageDocument | null>
  moveTo: (id: string, newParentId: string | null) => Promise<boolean>
  moveRelative: (id: string, delta: number) => Promise<boolean>
  moveToPosition: (id: string, newParentId: string | null, newPosition: number) => Promise<boolean>
  movePagesBatch: (
    moves: BatchMovePageInput[],
    options?: { preserveSubtrees?: boolean }
  ) => Promise<boolean>
  createChild: (parentId: string, pageType?: PageType) => Promise<void>
  /** Creates a sibling of `pageId` of the given type, placed directly after it. */
  createSiblingAfter: (pageId: string, pageType: PageType) => Promise<void>
  savePageContent: (
    id: string,
    content: string,
    expectedVersion?: number,
    source?: 'main' | 'quick-edit'
  ) => Promise<PageDocument>
  savePageIdentity: (
    id: string,
    icon: NoteIcon | null,
    color: NoteColor | null,
    expectedVersion?: number,
    source?: 'main' | 'quick-edit'
  ) => Promise<PageDocument | null>
  savePageFlags: (
    id: string,
    flags: { isTemplate?: boolean; isSnippet?: boolean },
    expectedVersion?: number
  ) => Promise<boolean>
  applyServerPage: (page: PageDocument, source?: 'main' | 'quick-edit') => void
  insertPages: (pages: Array<PageSummary | PageDocument>) => void
  renamePage: (
    id: string,
    title: string,
    expectedVersion?: number,
    source?: 'main' | 'quick-edit'
  ) => Promise<PageDocument | null>
  duplicatePage: (id: string) => Promise<PageDocument | null>
  deletePage: (id: string) => Promise<boolean>
  deletePages: (ids: string[]) => Promise<string[] | null>
  mutationStatus: MutationStatus
  mutationError: string | null
  refreshPages: () => void
}

export interface PagesControllerOptions {
  /** Flush gate run before controller-initiated selection changes. */
  flushBeforeNavigate?: () => Promise<boolean>
  /** Returns true when the currently mounted main editor holds unsaved edits. */
  isSelectedPageDirty?: () => boolean
}

export function toSummaryPreservingBacklinks(
  doc: PageDocument,
  existing?: PageSummary
): PageSummary {
  const summary = pageDocumentToSummary(doc)
  if (existing?.backlinkCount !== undefined) {
    return { ...summary, backlinkCount: existing.backlinkCount }
  }
  return summary
}

/**
 * Pure optimistic arrangement for a positional move: mirrors the server's
 * final-index-after-removal semantics so the UI does not wait for the
 * round trip. The authoritative reconciliation replaces this afterwards.
 */
export function arrangeOptimisticMove<T extends PageSummary>(
  pages: T[],
  id: string,
  newParentId: string | null,
  newPosition: number
): T[] {
  const moved = pages.find((p) => p.id === id)
  if (!moved) return pages
  const originParentId = moved.parentId ?? null
  const others = pages.filter((p) => p.id !== id)

  // Destination siblings (excluding the moved page), insert at the clamped slot.
  const destination = others
    .filter((p) => (p.parentId ?? null) === newParentId)
    .sort((a, b) => a.position - b.position)
  const clamped = Math.max(0, Math.min(newPosition, destination.length))
  const destinationPositions = new Map<string, number>()
  destination.forEach((page, index) => {
    destinationPositions.set(page.id, index)
  })

  // Remaining origin siblings compact back to contiguous positions.
  const originPositions = new Map<string, number>()
  if (newParentId !== originParentId) {
    const remainingOrigin = others
      .filter((p) => (p.parentId ?? null) === originParentId && !destinationPositions.has(p.id))
      .sort((a, b) => a.position - b.position)
    remainingOrigin.forEach((page, index) => {
      originPositions.set(page.id, index)
    })
  }

  return pages.map((page) => {
    if (page.id === id) {
      return { ...moved, parentId: newParentId, position: clamped }
    }
    const destinationPosition = destinationPositions.get(page.id)
    if (destinationPosition !== undefined) return { ...page, position: destinationPosition }
    const originPosition = originPositions.get(page.id)
    if (originPosition !== undefined) return { ...page, position: originPosition }
    return page
  })
}

export function applyMoveToSummaryList(
  prev: PageSummary[],
  result: MoveReconciliation
): PageSummary[] {
  const positions = new Map<string, number>()
  for (const s of result.originSiblings) positions.set(s.id, s.position)
  for (const s of result.destinationSiblings) positions.set(s.id, s.position)
  return prev.map((page) => {
    if (page.id === result.page.id) {
      return result.page.version >= page.version
        ? toSummaryPreservingBacklinks(result.page, page)
        : page
    }
    const position = positions.get(page.id)
    return position === undefined ? page : { ...page, position }
  })
}

export function updateSummaryListFromDocument(
  prev: PageSummary[],
  doc: PageDocument
): PageSummary[] {
  return prev.map((p) =>
    p.id === doc.id && doc.version >= p.version ? toSummaryPreservingBacklinks(doc, p) : p
  )
}

export function mergeInsertedPageSummaries(
  current: PageSummary[],
  incoming: Array<PageSummary | PageDocument>,
  onDocument: (doc: PageDocument) => void
): PageSummary[] {
  const summaries: PageSummary[] = incoming.map((item) => {
    if ('content' in item) {
      onDocument(item)
      return pageDocumentToSummary(item)
    }
    return item
  })
  const incomingIds = new Set(summaries.map((p) => p.id))
  return [...summaries, ...current.filter((p) => !incomingIds.has(p.id))]
}

export function resolveRelativeMoveTarget(
  pages: readonly PageSummary[],
  id: string,
  delta: number
): { parentId: string | null; target: number } | null {
  const page = pages.find((p) => p.id === id)
  if (!page) return null
  const siblings = pages
    .filter((p) => (p.parentId ?? null) === (page.parentId ?? null))
    .sort((a, b) => a.position - b.position)
  const index = siblings.findIndex((p) => p.id === id)
  const target = Math.min(Math.max(index + delta, 0), siblings.length - 1)
  if (target === index) return null
  return { parentId: page.parentId, target }
}

/**
 * Merges a server summary/tree snapshot with existing local summaries without
 * allowing an older response to overwrite a strictly newer local version.
 */
export function mergeSummariesPreservingNewer(
  prev: PageSummary[],
  incoming: PageSummary[]
): PageSummary[] {
  if (prev.length === 0) return incoming
  const prevById = new Map<string, PageSummary>()
  for (const page of prev) {
    prevById.set(page.id, page)
  }
  return incoming.map((item) => {
    const existing = prevById.get(item.id)
    return existing && existing.version > item.version ? existing : item
  })
}
export function recordEditorVersionConflict(
  pageId: string,
  editorId: 'main' | 'quick-edit',
  offeredVersion: number,
  serverVersion: number,
  pageType: PageDocument['pageType']
): void {
  const existing = getConflictRecord(pageId, editorId)
  if (!existing || existing.serverVersion !== serverVersion) {
    recordConflict({
      pageId,
      editorId,
      actionKind: 'content',
      offeredVersion,
      serverVersion,
      localContent: null,
      pageType,
      localRevision: 0,
      message: 'This page was changed elsewhere, so your changes were not saved.'
    })
  }
}

export function recordMainEditorVersionConflict(
  pageId: string,
  offeredVersion: number,
  serverVersion: number,
  pageType: PageDocument['pageType']
): void {
  recordEditorVersionConflict(pageId, 'main', offeredVersion, serverVersion, pageType)
}

export function recordEditorMissingConflict(
  pageId: string,
  editorId: 'main' | 'quick-edit',
  offeredVersion: number,
  pageType: PageDocument['pageType']
): void {
  recordConflict({
    pageId,
    editorId,
    actionKind: 'content',
    offeredVersion,
    serverVersion: null,
    localContent: null,
    pageType,
    localRevision: 0,
    serverMissing: true,
    message: 'This page was deleted elsewhere. Your unsaved edits are still here.'
  })
}

export function recordMainEditorMissingConflict(
  pageId: string,
  offeredVersion: number,
  pageType: PageDocument['pageType']
): void {
  recordEditorMissingConflict(pageId, 'main', offeredVersion, pageType)
}

export function shouldRetainSelectedDocument(
  selectedPage: PageDocument | null,
  selectedPageId: string | null,
  isError: boolean,
  isDirty: boolean,
  isCurrent: boolean
): boolean {
  return (
    selectedPage !== null &&
    selectedPage.id === selectedPageId &&
    (!isError || isDirty || isCurrent)
  )
}

export function resolveSelectedPageView(args: {
  selectedPageId: string | null
  selectedPage: PageDocument | null
  queryDoc: PageDocument | null
  isError: boolean
  error: unknown
  isDirty: boolean
  isCurrent: boolean
}): {
  selectedPage: PageDocument | null
  selectedPageError: string | null
  selectedPageLoading: boolean
} {
  const retain = shouldRetainSelectedDocument(
    args.selectedPage,
    args.selectedPageId,
    args.isError,
    args.isDirty,
    args.isCurrent
  )
  const effective = args.selectedPageId === null ? null : retain ? args.selectedPage : args.queryDoc
  const selectedPageError =
    args.selectedPageId !== null && effective === null && args.error instanceof Error
      ? args.error.message
      : null
  const selectedPageLoading =
    args.selectedPageId !== null && effective === null && selectedPageError === null
  return { selectedPage: effective, selectedPageError, selectedPageLoading }
}

export function reconcileSelectedDocument(
  prev: PageDocument | null,
  incoming: PageDocument,
  options: {
    allowHydrateFromNull: boolean
    isDirty: boolean
    bypassDirtyProtection?: boolean
    recordVersionConflict?: boolean
  }
): PageDocument | null {
  if (!prev || prev.id !== incoming.id) {
    return options.allowHydrateFromNull ? incoming : prev
  }
  if (incoming.version < prev.version) return prev
  if (incoming.version > prev.version && !options.bypassDirtyProtection && options.isDirty) {
    if (options.recordVersionConflict) {
      recordMainEditorVersionConflict(incoming.id, prev.version, incoming.version, prev.pageType)
    }
    return prev
  }
  return incoming
}

export function patchTreeCache(
  queryClient: QueryClient,
  updater: (prev: PageSummary[]) => PageSummary[]
): void {
  queryClient.setQueryData<PagesResult>(pageQueryKeys.tree(), (prev) => {
    const nextPages = updater(prev?.pages ?? [])
    return { pages: nextPages, total: nextPages.length }
  })
}

export function cancelAffectedTreeAndDoc(queryClient: QueryClient, id?: string): void {
  void queryClient.cancelQueries({ queryKey: pageQueryKeys.tree(), exact: true }, { silent: true })
  if (id !== undefined) {
    void queryClient.cancelQueries(
      { queryKey: pageQueryKeys.document(id), exact: true },
      { silent: true }
    )
  }
}

export function invalidateDerivedAfterPageWrite(queryClient: QueryClient, id?: string): void {
  void queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() })
  void queryClient.invalidateQueries({ queryKey: pageQueryKeys.links() })
  if (id !== undefined) {
    void queryClient.invalidateQueries({
      queryKey: pageQueryKeys.pageHistory(id),
      exact: true
    })
  }
}
