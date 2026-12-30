/**
 * Pure Wunderbaum adapter logic: RTWiki page lists -> Wunderbaum node data,
 * plus drop-resolution math. No DOM, no React, no controller access —
 * everything here is unit-testable without a renderer.
 *
 * Corruption safety mirrors the legacy tree-model: manually edited databases
 * could contain cyclic parent chains; orphaned/cyclic nodes surface as extra
 * root rows instead of disappearing or looping forever.
 */

import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { UI_TEXT } from '../../config/index.js'
import type { TreeSort } from '../workspace/layout-preferences.js'

/** Node shape the component passes to Wunderbaum (structural subset). */
export interface RtwNodeData {
  key: string
  title: string
  type: PageSummary['pageType']
  expanded: boolean
  /** RTWiki identity payload; reaches event handlers via node.data. */
  data: {
    kind: 'page'
    pageId: string
    pageType: PageSummary['pageType']
    field: null
    /** Per-page identity, carried to the render hook for the row icon. */
    icon: NoteIcon | null
    color: NoteColor | null
    /** Template/snippet marking, carried to the render hook for the row badge. */
    isTemplate: boolean
    isSnippet: boolean
    /** Incoming-link count from the page list (plan Phase 15); 0 when absent. */
    backlinkCount: number
  }
  children?: RtwNodeData[]
}

export interface ForestNode {
  page: PageSummary
  children: ForestNode[]
}

/** Stable sibling order: position, then title, then id (deterministic). */
export function comparePages(a: PageSummary, b: PageSummary): number {
  if (a.position !== b.position) return a.position - b.position
  const byTitle = a.title.localeCompare(b.title)
  return byTitle !== 0 ? byTitle : a.id.localeCompare(b.id)
}

/** Every display sort key, in switcher order (plan Phase 12). */
export const TREE_SORT_KEYS: readonly TreeSort[] = [
  'manual',
  'title-asc',
  'title-desc',
  'updated',
  'created'
]

/**
 * Display-sort labels keyed by sort key (plan Phase 12). The single
 * definition, beside `TREE_SORT_KEYS`: the header switcher (`sidebar.tsx`)
 * and the per-branch context submenu (`tree-context-menu.tsx`) both import
 * it from here so the two can never drift apart.
 */
export const TREE_SORT_LABELS: Record<TreeSort, string> = {
  manual: UI_TEXT.treeSortManual,
  'title-asc': UI_TEXT.treeSortTitleAsc,
  'title-desc': UI_TEXT.treeSortTitleDesc,
  updated: UI_TEXT.treeSortUpdated,
  created: UI_TEXT.treeSortCreated
}

function byId(a: PageSummary, b: PageSummary): number {
  return a.id.localeCompare(b.id)
}

/**
 * Sibling comparator for a display sort key (plan Phase 12). Display-only:
 * `manual` is the server `position` order (`comparePages`); the other keys
 * order by title or timestamp, newest first for dates. Every key ends in an
 * id tie-break so equal keys render deterministically. Timestamps compare
 * lexicographically, which is chronological for the server's uniform
 * timestamp format.
 */
export function comparePagesBySort(a: PageSummary, b: PageSummary, sort: TreeSort): number {
  switch (sort) {
    case 'manual':
      return comparePages(a, b)
    case 'title-asc':
      return a.title.localeCompare(b.title) || byId(a, b)
    case 'title-desc':
      return b.title.localeCompare(a.title) || byId(a, b)
    case 'updated':
      return b.updatedAt.localeCompare(a.updatedAt) || byId(a, b)
    case 'created':
      return b.createdAt.localeCompare(a.createdAt) || byId(a, b)
  }
}

/**
 * Effective display sort for one branch (plan Phase 12): the per-branch
 * override when set, otherwise the global sort. `parentId === null` is the
 * root branch, which only the global sort governs.
 */
export function effectiveTreeSort(
  parentId: string | null,
  global: TreeSort,
  overrides: ReadonlyMap<string, TreeSort>
): TreeSort {
  if (parentId === null) return global
  return overrides.get(parentId) ?? global
}

/**
 * Builds a forest from a flat living-page list. Nodes whose ancestors are
 * missing or cyclic are promoted to root rows so no page ever disappears.
 */
export function buildForest(pages: PageSummary[]): ForestNode[] {
  const childrenOf = new Map<string | null, PageSummary[]>()
  for (const page of pages) {
    const key = page.parentId ?? null
    const bucket = childrenOf.get(key)
    if (bucket) bucket.push(page)
    else childrenOf.set(key, [page])
  }
  for (const bucket of childrenOf.values()) bucket.sort(comparePages)

  const placed = new Set<string>()
  const nodes: ForestNode[] = []

  const assemble = (page: PageSummary, guard: Set<string>): ForestNode => {
    placed.add(page.id)
    const kids = childrenOf.get(page.id) ?? []
    const childNodes: ForestNode[] = []
    for (const child of kids) {
      if (guard.has(child.id) || placed.has(child.id)) continue
      guard.add(child.id)
      childNodes.push(assemble(child, guard))
    }
    return { page, children: childNodes }
  }

  for (const root of childrenOf.get(null) ?? []) {
    if (placed.has(root.id)) continue
    nodes.push(assemble(root, new Set([root.id])))
  }
  for (const page of pages) {
    if (!placed.has(page.id)) {
      placed.add(page.id)
      nodes.push({ page, children: [] })
    }
  }
  return nodes
}

/**
 * Converts the forest into node data. Expansion flags control visibility,
 * matching Wunderbaum's model.
 */
export function forestToNodeData(
  forest: ForestNode[],
  expandedIds: ReadonlySet<string>,
  untitledLabel: string
): RtwNodeData[] {
  const walk = (nodes: ForestNode[]): RtwNodeData[] => {
    const result: RtwNodeData[] = []
    for (const node of nodes) {
      const children: RtwNodeData[] = []
      for (const child of node.children) {
        children.push(...walk([child]))
      }
      result.push({
        key: node.page.id,
        title: node.page.title || untitledLabel,
        type: node.page.pageType,
        expanded: expandedIds.has(node.page.id),
        data: {
          kind: 'page',
          pageId: node.page.id,
          pageType: node.page.pageType,
          field: null,
          icon: node.page.icon,
          color: node.page.color,
          isTemplate: node.page.isTemplate,
          isSnippet: node.page.isSnippet,
          backlinkCount: node.page.backlinkCount ?? 0
        },
        ...(children.length > 0 ? { children } : {})
      })
    }
    return result
  }
  return walk(forest)
}

/** Parent-id lookup for ancestor walks over a flat page list. */
export function parentMap(pages: PageSummary[]): Map<string, string | null> {
  const map = new Map<string, string | null>()
  for (const page of pages) map.set(page.id, page.parentId ?? null)
  return map
}

/**
 * Builds a self-or-descendant checker bound to one snapshot of the page
 * list. Iterative with a visited set (cyclic parent chains cannot loop).
 * The checker is rebuilt on every page-list change; stale snapshots are
 * replaced wholesale so checks always use fresh truth.
 */
export function buildDescendantChecker(
  pages: PageSummary[]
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

/** Commit payload handed to the controller's positional move. */
export interface DropMove {
  pageId: string
  newParentId: string | null
  /**
   * Final index after removal among destination siblings. `null` means
   * "append at end" (MAX_SAFE_INTEGER clamps to the end server-side).
   */
  newPosition: number | null
}

/** Drop decision input: target identity + region + current page list. */
export interface DropDecisionInput {
  sourcePageId: string
  /** Resolved target: real page id, or null for empty-space/root append. */
  targetPageId: string | null
  region: 'before' | 'after' | 'over'
  pages: PageSummary[]
  isSelfOrDescendant: (ancestorId: string, candidateId: string) => boolean
}

/**
 * Resolves a drop to a positional move using server-truth sibling math.
 *
 * Returns null when the drop must be rejected:
 * - target is a virtual subfile row (the group is untouchable),
 * - self or descendant destinations,
 * - unknown pages.
 *
 * Feature 2 guarantees: dropping "over" an HTML parent appends after the
 * virtual group (append-at-end among real children); before/after an HTML
 * parent places a real sibling page, never inside the group.
 *
 * The sibling index math assumes manual (`position`) order. The host refuses
 * drags into or within a non-manually sorted branch before this is ever
 * called (plan Phase 12); Phase 13 indent/outdent must honour the same guard.
 */
export function resolveDropMove(input: DropDecisionInput): DropMove | null {
  const { sourcePageId, targetPageId, region, pages, isSelfOrDescendant } = input
  const source = pages.find((p) => p.id === sourcePageId)
  if (!source) return null

  // Empty space / root band: append as the last root.
  if (targetPageId === null) {
    return { pageId: sourcePageId, newParentId: null, newPosition: null }
  }

  const target = pages.find((p) => p.id === targetPageId)
  if (!target) return null

  if (isSelfOrDescendant(sourcePageId, targetPageId)) return null

  if (region === 'over') {
    return { pageId: sourcePageId, newParentId: targetPageId, newPosition: null }
  }

  const parentId = target.parentId ?? null
  const siblings = pages
    .filter((p) => (p.parentId ?? null) === parentId && p.id !== sourcePageId)
    .sort(comparePages)
  const index = siblings.findIndex((p) => p.id === targetPageId)
  if (index < 0) return null
  return {
    pageId: sourcePageId,
    newParentId: parentId,
    newPosition: region === 'before' ? index : index + 1
  }
}

/** Multi-drop decision input: the dragged set + target identity + region. */
export interface MultiDropDecisionInput {
  /**
   * Ancestor-deduped dragged page ids, in the order they must land
   * (deterministic display order from the host). Every id must be a real
   * page in `pages`.
   */
  draggedIds: readonly string[]
  /** Resolved target: real page id, or null for empty-space/root append. */
  targetPageId: string | null
  region: 'before' | 'after' | 'over'
  pages: PageSummary[]
  isSelfOrDescendant: (ancestorId: string, candidateId: string) => boolean
}

/**
 * Resolves a multi-page drop to one positional move per dragged page
 * (sidebar-tree Phase 9). `dnd.multiSource` is dead in Wunderbaum 0.15.0, so
 * the host captures the selection at dragStart and this pure resolver turns
 * the whole set into batch moves.
 *
 * Returns null when the drop must be refused wholesale:
 * - any dragged id is unknown,
 * - the target is any dragged page or a descendant of one (for "over" that
 *   would nest a page inside its own subtree; for before/after the target's
 *   parent chain reaches a dragged page, so the destination parent would
 *   too).
 *
 * Destination math mirrors `resolveDropMove`, extended to the set:
 * - "over" appends every dragged page under the target, in input order
 *   (`newPosition: null` = append; sequential appends preserve order).
 * - before/after uses the target's parent for every page. The naive
 *   `base + i` against the siblings excluding every dragged page
 *   interleaves when a not-yet-moved dragged sibling sits before the
 *   insertion point in the destination list: removing it later shifts
 *   the already-inserted pages left, opening a gap an untouched sibling
 *   falls into (measured: siblings [a, d2, X, Y], dragged [a, d2],
 *   before Y landed [a, X, d2, Y] instead of [X, a, d2, Y], with X
 *   between the dragged pair). So the positions
 *   are computed by simulating the server's sequential
 *   remove-then-insert splice: each page is inserted after exactly
 *   `base + i` non-remaining-dragged siblings in the working list, so
 *   later removals of still-unmoved dragged pages cannot shift it
 *   relative to the untouched siblings or its already-placed peers.
 * - a null target (empty space) appends every page at the root.
 *
 * The sibling math assumes manual (`position`) order, exactly like
 * `resolveDropMove`; the host refuses drags into or within a non-manually
 * sorted branch before this is ever called.
 */
export function resolveMultiDropMoves(input: MultiDropDecisionInput): DropMove[] | null {
  const { draggedIds, targetPageId, region, pages, isSelfOrDescendant } = input
  if (draggedIds.length === 0) return null
  const dragged = new Set(draggedIds)
  if (draggedIds.some((id) => !pages.some((page) => page.id === id))) return null

  // Empty space / root band: append every dragged page as the last roots.
  if (targetPageId === null) {
    return draggedIds.map((id) => ({ pageId: id, newParentId: null, newPosition: null }))
  }

  const target = pages.find((page) => page.id === targetPageId)
  if (!target) return null

  // Refuse when the target is any dragged page or inside a dragged subtree.
  for (const id of draggedIds) {
    if (isSelfOrDescendant(id, targetPageId)) return null
  }

  if (region === 'over') {
    return draggedIds.map((id) => ({ pageId: id, newParentId: targetPageId, newPosition: null }))
  }

  const parentId = target.parentId ?? null
  // Belt to the brace above: the destination parent itself must not be a
  // dragged page or inside a dragged subtree.
  if (parentId !== null) {
    for (const id of draggedIds) {
      if (isSelfOrDescendant(id, parentId)) return null
    }
  }
  const destinationIds = pages
    .filter((page) => (page.parentId ?? null) === parentId)
    .sort(comparePages)
    .map((page) => page.id)
  const excluded = destinationIds.filter((id) => !dragged.has(id))
  const index = excluded.indexOf(targetPageId)
  if (index < 0) return null
  const base = region === 'before' ? index : index + 1
  // Simulate the server's sequential remove-then-insert splice (see the
  // doc comment): `working` mirrors the destination sibling list as each
  // move lands. PageSummary i must end up after `base + i` siblings that are not
  // still-unmoved dragged pages, so its insert index counts those
  // remaining dragged siblings that currently sit before it — their later
  // removal then shifts it left into its final contiguous slot instead
  // of stranding an untouched sibling between the dragged pages.
  const working = [...destinationIds]
  const moves: DropMove[] = []
  draggedIds.forEach((id, i) => {
    const at = working.indexOf(id)
    if (at >= 0) working.splice(at, 1)
    const remaining = new Set(draggedIds.slice(i + 1))
    const desired = base + i
    let position = working.length
    if (desired === 0) {
      position = 0
    } else {
      let seen = 0
      for (let idx = 0; idx < working.length; idx += 1) {
        const wid = working[idx] as string
        if (remaining.has(wid)) continue
        seen += 1
        if (seen === desired) {
          position = idx + 1
          break
        }
      }
    }
    working.splice(position, 0, id)
    moves.push({ pageId: id, newParentId: parentId, newPosition: position })
  })
  return moves
}

/**
 * PageSummary ids in tree display order (depth-first pre-order over the forest,
 * siblings in manual `position` order). Keyboard hierarchy operations
 * process a multi-selection in this order — top-down for outdent,
 * bottom-up (reversed) for indent — so the order is defined once here
 * rather than re-derived at each call site.
 */
export function flattenForestOrder(pages: PageSummary[]): string[] {
  const order: string[] = []
  const walk = (nodes: ForestNode[]): void => {
    for (const node of nodes) {
      order.push(node.page.id)
      walk(node.children)
    }
  }
  walk(buildForest(pages))
  return order
}

/**
 * Resolves a keyboard indent (plan Phase 13, Ctrl+ArrowRight): reparent
 * the page under its previous sibling in manual order, appended as that
 * sibling's last child (`newPosition: null` = append, exactly as a drop
 * "over" the sibling resolves). Returns null when there is no previous
 * sibling — the silent no-op case (Q15). The sibling math assumes manual
 * order; callers must refuse the move while either the source or the
 * destination branch is sorted non-manually (the Phase 12 guard).
 *
 * When `visibleIds` is supplied (a sidebar filter is active), the
 * previous sibling is chosen from the FILTER-VISIBLE order only: hidden
 * siblings are skipped, and a source that is itself filter-hidden has
 * no visible predecessor (null). Callers pass the host's visible ids
 * while filtering; with no filter they omit it and the full manual
 * sibling list governs, exactly as before.
 */
export function resolveIndentMove(
  pages: PageSummary[],
  pageId: string,
  visibleIds?: ReadonlySet<string>
): DropMove | null {
  const source = pages.find((p) => p.id === pageId)
  if (!source) return null
  let siblings = pages
    .filter((p) => (p.parentId ?? null) === (source.parentId ?? null))
    .sort(comparePages)
  if (visibleIds) siblings = siblings.filter((p) => visibleIds.has(p.id))
  const index = siblings.findIndex((p) => p.id === pageId)
  if (index <= 0) return null
  const previous = siblings[index - 1]
  if (!previous) return null
  return { pageId, newParentId: previous.id, newPosition: null }
}

/**
 * Selected-descendant counts for collapsed-parent badges (plan Phase 6):
 * ancestor page id -> number of selected descendants under it. The
 * selected page itself never counts toward its own badge (only strict
 * descendants do); a selected root page contributes to no badge (it has
 * no page ancestor — the tree's system root is not a page); duplicate
 * ids in the input count once; unknown ids contribute nothing. Nested
 * selections count at every ancestor: selecting a parent and its child
 * adds 2 to the grandparent and 1 (the child) to the parent. The walk
 * is bounded by a visited set so a cyclic parent chain cannot loop.
 * This is the single definition the host's badge refresh uses.
 */
export function selectedDescendantCounts(
  pages: PageSummary[],
  selectedIds: Iterable<string>
): Map<string, number> {
  const parents = parentMap(pages)
  const counts = new Map<string, number>()
  for (const id of new Set(selectedIds)) {
    if (!parents.has(id)) continue
    let cursor = parents.get(id) ?? null
    const visited = new Set<string>([id])
    while (cursor !== null && parents.has(cursor) && !visited.has(cursor)) {
      visited.add(cursor)
      counts.set(cursor, (counts.get(cursor) ?? 0) + 1)
      cursor = parents.get(cursor) ?? null
    }
  }
  return counts
}

/**
 * Resolves a keyboard outdent (plan Phase 13, Ctrl+ArrowLeft): promote
 * the page to its grandparent, positioned immediately after its current
 * parent among the grandparent's children. Returns null at the root
 * (already top-level) — the silent no-op case (Q15).
 *
 * `offsetAfterAnchor` preserves relative order for a multi-selection
 * processed top-down: each sibling already outdented past the same
 * anchor occupies the slot right after it, so the next one must land
 * one slot further on instead of reversing the group. The anchor index
 * itself is read from the supplied (working) page list, so insertions
 * from earlier steps in the same operation are already accounted for.
 */
export function resolveOutdentMove(
  pages: PageSummary[],
  pageId: string,
  offsetAfterAnchor = 0
): DropMove | null {
  const source = pages.find((p) => p.id === pageId)
  if (!source) return null
  const parentId = source.parentId ?? null
  if (parentId === null) return null
  const parent = pages.find((p) => p.id === parentId)
  if (!parent) return null
  const grandparentId = parent.parentId ?? null
  const grandSiblings = pages
    .filter((p) => (p.parentId ?? null) === grandparentId)
    .sort(comparePages)
  const anchorIndex = grandSiblings.findIndex((p) => p.id === parentId)
  if (anchorIndex < 0) return null
  return {
    pageId,
    newParentId: grandparentId,
    newPosition: anchorIndex + 1 + offsetAfterAnchor
  }
}

/**
 * Drops ids whose ancestor is also in the set (plan Phase 13 paste):
 * moving the ancestor carries the descendant's whole subtree with it,
 * so moving the descendant separately would tear it out of the subtree
 * it was just carried along in. Input order is preserved; unknown ids
 * are kept here (callers filter stale ids against the live page list)
 * because an unknown id has no ancestor chain to dedupe against.
 */
export function dedupeAncestorIds(pages: PageSummary[], ids: readonly string[]): string[] {
  const wanted = new Set(ids)
  const parents = parentMap(pages)
  return ids.filter((id) => {
    let cursor = parents.get(id) ?? null
    const visited = new Set<string>()
    while (cursor !== null && !visited.has(cursor)) {
      if (wanted.has(cursor)) return false
      visited.add(cursor)
      cursor = parents.get(cursor) ?? null
    }
    return true
  })
}
