/**
 * Library-neutral domain model for the RTWiki sidebar page tree.
 *
 * Pure data transforms only — zero React, zero tree-widget imports, zero DOM.
 * Keeps hierarchy assembly, display sorting, cycle/orphan safety, descendant
 * checks, and positional keyboard moves reusable across tree hosts and tests.
 */
import type { BatchMovePageInput, PageSummary } from '@rtwiki/shared/contracts/pages'
import { UI_TEXT } from '../../config/index.js'
import type { TreeSort } from '../workspace/layout-preferences.js'

/** One node in the assembled page hierarchy. Leaf nodes carry `children: []`. */
export interface ForestNode {
  readonly page: PageSummary
  readonly children: ForestNode[]
}

/** Optional display-sort settings for {@link buildForest}. */
export interface BuildForestOptions {
  readonly sort?: TreeSort
  readonly branchSorts?: ReadonlyMap<string, TreeSort>
}

/** Commit payload handed to the controller's positional move endpoint. */
export interface DropMove {
  readonly pageId: string
  readonly newParentId: string | null
  readonly newPosition: number | null
}

/** One sequential move entry for batch-move APIs using final-index-after-removal semantics. */
export interface PlannedBatchMove {
  readonly id: string
  readonly newParentId: string | null
  readonly newPosition: number
}

/** Canonical display-sort key order shared by menus, tests, and preferences. */
export const TREE_SORT_KEYS: readonly TreeSort[] = [
  'manual',
  'title-asc',
  'title-desc',
  'updated',
  'created'
]

/** User-facing labels for every {@link TreeSort} key. */
export const TREE_SORT_LABELS: Record<TreeSort, string> = {
  manual: UI_TEXT.treeSortManual,
  'title-asc': UI_TEXT.treeSortTitleAsc,
  'title-desc': UI_TEXT.treeSortTitleDesc,
  updated: UI_TEXT.treeSortUpdated,
  created: UI_TEXT.treeSortCreated
}

/** Stable manual comparator: server `position`, then title, then id. */
export function comparePages(a: PageSummary, b: PageSummary): number {
  if (a.position !== b.position) return a.position - b.position
  const title = a.title.localeCompare(b.title)
  return title !== 0 ? title : a.id.localeCompare(b.id)
}

/**
 * Display comparator for a given {@link TreeSort}. Never mutates stored
 * positions; equal keys always fall back to `id` for deterministic ordering.
 */
export function comparePagesBySort(a: PageSummary, b: PageSummary, sort: TreeSort): number {
  if (sort === 'manual') return comparePages(a, b)
  const byId = a.id.localeCompare(b.id)
  if (sort === 'title-asc') return a.title.localeCompare(b.title) || byId
  if (sort === 'title-desc') return b.title.localeCompare(a.title) || byId
  if (sort === 'updated') return b.updatedAt.localeCompare(a.updatedAt) || byId
  return b.createdAt.localeCompare(a.createdAt) || byId
}

/** Effective sort for a parent branch: per-branch override wins over global; root always uses global. */
export function effectiveTreeSort(
  parentId: string | null,
  globalSort: TreeSort,
  overrides: ReadonlyMap<string, TreeSort>
): TreeSort {
  if (parentId === null) return globalSort
  return overrides.get(parentId) ?? globalSort
}

/**
 * Builds a stable, orphan-safe, cycle-safe forest from a flat living-page list.
 * Every node carries `children: ForestNode[]` (empty array for leaves).
 * Pages whose ancestors are missing or cyclic are promoted to root rows so no
 * page can ever disappear from the tree.
 */
export function buildForest(
  pages: readonly PageSummary[],
  options?: BuildForestOptions
): ForestNode[] {
  const globalSort: TreeSort = options?.sort ?? 'manual'
  const branchSorts = options?.branchSorts ?? EMPTY_BRANCH_SORTS
  const childrenOf = new Map<string | null, PageSummary[]>()

  for (const page of pages) {
    const key = page.parentId ?? null
    const bucket = childrenOf.get(key)
    if (bucket) bucket.push(page)
    else childrenOf.set(key, [page])
  }

  for (const [parentId, bucket] of childrenOf) {
    const sort = effectiveTreeSort(parentId, globalSort, branchSorts)
    bucket.sort((a, b) => comparePagesBySort(a, b, sort))
  }

  const pageIds = new Set<string>()
  for (const page of pages) pageIds.add(page.id)

  const placed = new Set<string>()
  const nodes: ForestNode[] = []

  // Iterative depth-first assembly so arbitrarily deep chains never overflow the call stack.
  const assemble = (rootPage: PageSummary): ForestNode => {
    const rootNode: ForestNode = { page: rootPage, children: [] }
    placed.add(rootPage.id)
    const stack: ForestNode[] = [rootNode]
    while (stack.length > 0) {
      const current = stack.pop()
      if (!current) continue
      const kids = childrenOf.get(current.page.id) ?? []
      for (const child of kids) {
        if (placed.has(child.id)) continue
        placed.add(child.id)
        current.children.push({ page: child, children: [] })
      }
      for (let i = current.children.length - 1; i >= 0; i--) {
        const entry = current.children[i]
        if (entry) stack.push(entry)
      }
    }
    return rootNode
  }

  for (const root of childrenOf.get(null) ?? []) {
    if (placed.has(root.id)) continue
    nodes.push(assemble(root))
  }

  // Promote orphaned roots (parentId missing from pages) in globalSort order, preserving valid subtrees.
  const orphanedRoots: PageSummary[] = []
  for (const page of pages) {
    if (!placed.has(page.id) && page.parentId !== null && !pageIds.has(page.parentId)) {
      orphanedRoots.push(page)
    }
  }
  orphanedRoots.sort((a, b) => comparePagesBySort(a, b, globalSort))
  for (const orphan of orphanedRoots) {
    if (!placed.has(orphan.id)) nodes.push(assemble(orphan))
  }

  // Promote any remaining disconnected cyclic nodes to root rows so no page ever vanishes.
  for (const page of pages) {
    if (!placed.has(page.id)) {
      placed.add(page.id)
      nodes.push({ page, children: [] })
    }
  }

  return nodes
}

const EMPTY_BRANCH_SORTS: ReadonlyMap<string, TreeSort> = new Map()

/** Parent-id lookup for ancestor walks over a flat page list. */
function parentMap(pages: readonly PageSummary[]): Map<string, string | null> {
  const map = new Map<string, string | null>()
  for (const page of pages) map.set(page.id, page.parentId ?? null)
  return map
}

/**
 * Builds a self-or-descendant checker bound to one snapshot of the page list.
 * Iterative with a visited set so cyclic parent chains cannot loop.
 */
export function buildDescendantChecker(
  pages: readonly PageSummary[]
): (ancestorId: string, candidateId: string) => boolean {
  const parents = parentMap(pages)
  return (ancestorId, candidateId): boolean => {
    let cursor: string | null = candidateId
    const visited = new Set<string>()
    while (cursor !== null && !visited.has(cursor)) {
      visited.add(cursor)
      if (cursor === ancestorId) return true
      cursor = parents.get(cursor) ?? null
    }
    return false
  }
}

/**
 * Drops any id whose ancestor is also in `ids` using an existing `pageById`
 * map (O(D * depth), zero O(N) map rebuild). Cycle-safe via a visited set.
 */
export function dedupeAncestorIdsWithMap(
  pageById: ReadonlyMap<string, PageSummary>,
  ids: readonly string[]
): string[] {
  const set = new Set(ids)
  return ids.filter((id) => {
    let cursor = pageById.get(id)?.parentId ?? null
    const visited = new Set<string>([id])
    while (cursor !== null && !visited.has(cursor)) {
      if (set.has(cursor)) return false
      visited.add(cursor)
      cursor = pageById.get(cursor)?.parentId ?? null
    }
    return true
  })
}

/**
 * Drops any id whose ancestor is also in `ids`, preserving input order and
 * unknown ids. Cycle-safe via a per-walk visited set.
 */
export function dedupeAncestorIds(pages: readonly PageSummary[], ids: readonly string[]): string[] {
  const map = new Map<string, PageSummary>()
  for (const page of pages) map.set(page.id, page)
  return dedupeAncestorIdsWithMap(map, ids)
}

/** Depth-first page ids of an already-assembled forest. */
export function flattenForest(nodes: readonly ForestNode[]): string[] {
  const ids: string[] = []
  const stack: ForestNode[] = []
  for (let i = nodes.length - 1; i >= 0; i--) {
    const node = nodes[i]
    if (node) stack.push(node)
  }
  while (stack.length > 0) {
    const current = stack.pop()
    if (!current) continue
    ids.push(current.page.id)
    for (let i = current.children.length - 1; i >= 0; i--) {
      const child = current.children[i]
      if (child) stack.push(child)
    }
  }
  return ids
}

/** Depth-first page ids in manual forest order. */
export function flattenForestOrder(pages: readonly PageSummary[]): string[] {
  return flattenForest(buildForest(pages))
}

/**
 * Counts strictly nested selected descendants beneath each ancestor page.
 * Used for collapsed-parent selection badges.
 */
export function selectedDescendantCounts(
  pages: readonly PageSummary[],
  selectedIds: Iterable<string>
): Map<string, number> {
  const parents = parentMap(pages)
  const counts = new Map<string, number>()
  const unique = new Set<string>()
  for (const id of selectedIds) {
    if (!parents.has(id) || unique.has(id)) continue
    unique.add(id)
    let cursor = parents.get(id) ?? null
    const visited = new Set<string>([id])
    while (cursor !== null && !visited.has(cursor)) {
      visited.add(cursor)
      counts.set(cursor, (counts.get(cursor) ?? 0) + 1)
      cursor = parents.get(cursor) ?? null
    }
  }
  return counts
}

/**
 * Computes an Indent move: reparents `pageId` as the last child of its
 * previous manual-order sibling. When `visibleIds` is supplied (active
 * filter), only siblings in `visibleIds` are considered.
 */
export function resolveIndentMove(
  pages: readonly PageSummary[],
  pageId: string,
  visibleIds?: ReadonlySet<string>
): DropMove | null {
  const page = pages.find((p) => p.id === pageId)
  if (!page) return null
  if (visibleIds && !visibleIds.has(pageId)) return null
  const parentId = page.parentId ?? null
  const siblings = pages
    .filter((p) => (p.parentId ?? null) === parentId && (!visibleIds || visibleIds.has(p.id)))
    .sort(comparePages)
  const index = siblings.findIndex((p) => p.id === pageId)
  if (index <= 0) return null
  return {
    pageId,
    newParentId: siblings[index - 1].id,
    newPosition: null
  }
}

/**
 * Computes an Outdent move: promotes `pageId` to sit immediately after its
 * current parent among the grandparent's manual-order children.
 * `offsetAfterAnchor` preserves order during top-down multi-outdent batches.
 */
export function resolveOutdentMove(
  pages: readonly PageSummary[],
  pageId: string,
  offsetAfterAnchor = 0
): DropMove | null {
  const page = pages.find((p) => p.id === pageId)
  if (!page?.parentId) return null
  const parent = pages.find((p) => p.id === page.parentId)
  if (!parent) return null
  const grandParentId = parent.parentId ?? null
  const aunts = pages.filter((p) => (p.parentId ?? null) === grandParentId).sort(comparePages)
  const anchorIndex = aunts.findIndex((p) => p.id === parent.id)
  if (anchorIndex < 0) return null
  return {
    pageId,
    newParentId: grandParentId,
    newPosition: anchorIndex + 1 + offsetAfterAnchor
  }
}

/**
 * Plans sequential positional moves for a single-row or multi-row drag drop.
 *
 * Computes the intended final sibling order once from `siblingIds`, `orderedDragIds`
 * (in display order), and Arborist's raw insertion `rawIndex`, then emits sequential
 * `newPosition` values matching the server's final-index-after-removal semantics
 * (the same semantics as `arrangeOptimisticMove`).
 */
export function planBatchDropMoves(
  siblingIds: readonly string[],
  orderedDragIds: readonly string[],
  parentId: string | null,
  rawIndex: number
): PlannedBatchMove[] {
  if (orderedDragIds.length === 0) return []
  const dragSet = new Set(orderedDragIds)
  const clampedRaw = Math.max(0, Math.min(rawIndex, siblingIds.length))
  let draggedBefore = 0
  for (let i = 0; i < clampedRaw; i++) {
    const siblingId = siblingIds[i]
    if (siblingId !== undefined && dragSet.has(siblingId)) draggedBefore++
  }
  const insertIndex = Math.max(0, clampedRaw - draggedBefore)
  const remaining = siblingIds.filter((id) => !dragSet.has(id))
  const afterAnchor = remaining[insertIndex]

  const working = [...siblingIds]
  const moves: PlannedBatchMove[] = []
  for (const id of orderedDragIds) {
    const existingIdx = working.indexOf(id)
    if (existingIdx >= 0) working.splice(existingIdx, 1)
    const pos = afterAnchor !== undefined ? working.indexOf(afterAnchor) : working.length
    const clampedPos = pos >= 0 ? pos : working.length
    moves.push({ id, newParentId: parentId, newPosition: clampedPos })
    working.splice(clampedPos, 0, id)
  }
  return moves
}

/** Collects ancestor ids of `pageId` (excluding `pageId` itself), cycle-safe. */
export function ancestorChain(pages: readonly PageSummary[], pageId: string): Set<string> {
  const parents = parentMap(pages)
  const chain = new Set<string>()
  let cursor = parents.get(pageId) ?? null
  const visited = new Set<string>([pageId])
  while (cursor !== null && !visited.has(cursor)) {
    visited.add(cursor)
    chain.add(cursor)
    cursor = parents.get(cursor) ?? null
  }
  return chain
}

export interface TreeFilterState {
  readonly allowedSelectionIds: Set<string>
  readonly filterMatchDescendantMap: Map<string, number>
  readonly hasFilterMatches: boolean
  readonly matchCount: number
}

/**
 * Computes allowed selection ids, collapsed-parent filter-match badge counts,
 * match count, and match existence in a single O(N * depth) pass using an
 * existing `pageById` map (avoiding duplicate scans and map builds on every
 * search keystroke).
 */
export function computeTreeFilterState(
  pages: readonly PageSummary[],
  pageById: ReadonlyMap<string, PageSummary>,
  trimmedFilter: string,
  filterMode: 'hide' | 'dim'
): TreeFilterState {
  if (trimmedFilter.length === 0) {
    return {
      allowedSelectionIds: new Set(pageById.keys()),
      filterMatchDescendantMap: new Map<string, number>(),
      hasFilterMatches: true,
      matchCount: pages.length
    }
  }
  const q = trimmedFilter.toLowerCase()
  const hideMode = filterMode === 'hide'
  const allowedSelectionIds = hideMode ? new Set<string>() : new Set(pageById.keys())
  const filterMatchDescendantMap = new Map<string, number>()
  let matchCount = 0

  for (const page of pages) {
    if (!(page.title || UI_TEXT.untitledPage).toLowerCase().includes(q)) continue
    matchCount++
    if (hideMode) allowedSelectionIds.add(page.id)
    let cursor = page.parentId ?? null
    const visited = new Set<string>([page.id])
    while (cursor !== null && !visited.has(cursor)) {
      visited.add(cursor)
      if (hideMode) allowedSelectionIds.add(cursor)
      filterMatchDescendantMap.set(cursor, (filterMatchDescendantMap.get(cursor) ?? 0) + 1)
      cursor = pageById.get(cursor)?.parentId ?? null
    }
  }

  return {
    allowedSelectionIds,
    filterMatchDescendantMap,
    hasFilterMatches: matchCount > 0,
    matchCount
  }
}

/**
 * Computes the set of living page ids eligible to remain selected.
 * In `hide` filter mode, only pages matching the filter (plus their ancestors
 * kept visible in Arborist's filtered tree) remain selectable.
 */
export function computeAllowedSelectionIds(
  pages: readonly PageSummary[],
  trimmedFilter: string,
  filterMode: 'hide' | 'dim'
): Set<string> {
  const map = new Map<string, PageSummary>()
  for (const page of pages) map.set(page.id, page)
  return computeTreeFilterState(pages, map, trimmedFilter, filterMode).allowedSelectionIds
}

export interface TreeDropValidationContext {
  pages: readonly PageSummary[]
  pageById: ReadonlyMap<string, PageSummary>
  isDescendant: (ancestorId: string, candidateId: string) => boolean
  treeSort: TreeSort
  branchSorts: ReadonlyMap<string, TreeSort>
  hasBatchMove: boolean
  /** Optional pre-built manual forest to avoid rebuilding on drop. */
  manualForest?: readonly ForestNode[]
}

/**
 * Shared all-or-nothing drop validator used by both `isTreeDropDisabled` (hover
 * eligibility) and `planValidatedTreeDrop` (drop execution) so they never disagree.
 */
function validateDropTargets(
  ctx: TreeDropValidationContext,
  dragIds: readonly string[],
  parentId: string | null
): string[] | null {
  if (effectiveTreeSort(parentId, ctx.treeSort, ctx.branchSorts) !== 'manual') return null
  const deduped = dedupeAncestorIdsWithMap(ctx.pageById, dragIds)
  if (deduped.length === 0) return null
  if (deduped.length > 1 && !ctx.hasBatchMove) return null
  const allValid = deduped.every((id) => {
    const page = ctx.pageById.get(id)
    if (!page) return false
    if (effectiveTreeSort(page.parentId ?? null, ctx.treeSort, ctx.branchSorts) !== 'manual') {
      return false
    }
    return parentId === null || !ctx.isDescendant(id, parentId)
  })
  return allValid ? deduped : null
}

/** Returns true when dropping `dragIds` under `parentId` is disallowed. */
export function isTreeDropDisabled(
  ctx: TreeDropValidationContext,
  dragIds: readonly string[],
  parentId: string | null
): boolean {
  return validateDropTargets(ctx, dragIds, parentId) === null
}

/** Validates an all-or-nothing tree drop and plans sequential batch moves. */
export function planValidatedTreeDrop(
  ctx: TreeDropValidationContext,
  dragIds: readonly string[],
  parentId: string | null,
  index: number
): BatchMovePageInput[] {
  const deduped = validateDropTargets(ctx, dragIds, parentId)
  if (!deduped) return []

  const siblingIds = ctx.pages
    .filter((p) => (p.parentId ?? null) === parentId)
    .sort(comparePages)
    .map((p) => p.id)

  const orderSet = new Set(deduped)
  const flatOrder = ctx.manualForest
    ? flattenForest(ctx.manualForest)
    : flattenForestOrder(ctx.pages)
  const orderedIds = flatOrder.filter((id) => orderSet.has(id))
  return planBatchDropMoves(siblingIds, orderedIds, parentId, index)
}
