/**
 * Wunderbaum tree host — the imperative mount layer between React and the
 * Wunderbaum instance (tree foundation, ADR-008).
 *
 * Division of responsibility:
 * - `wb-adapter.ts` holds ALL pure logic (model building, subfile keys,
 *   drop resolution) and is unit-tested without a DOM.
 * - This module owns exactly one Wunderbaum instance per mount, wires its
 *   event callbacks into RTWiki's controller callbacks, and enforces the
 *   tree interaction contract:
 *     • the disclosure control expands/collapses only — never opens a page,
 *     • plain click routes through RTWiki's navigation flow and clears the
 *       multi-selection; Ctrl/Cmd+click toggles selection without navigating;
 *       Shift+click selects the visible range from the anchor (Ctrl+Shift
 *       adds),
 *     • virtual subfile rows open their source workspace and are inert for
 *       drag, selection, and lifecycle actions,
 *     • a collapsed parent carries a count badge for its selected
 *       descendants (or, while filtering, its matching descendants),
 *     • a row carries a backlink/reference count pill after its title when
 *       the `showBacklinkCounts` preference is on and the page has
 *       incoming links (plan Phase 15),
 *     • context menu requests are delegated to RTWiki's portalled menu (the
 *       browser native menu is suppressed on every row region),
 *     • drop destinations are resolved by the pure adapter, which rejects
 *       self/descendant/virtual targets before indicators are offered.
 *
 * React strict-mode safety: mount -> destroy -> mount re-creates the
 * instance; Wunderbaum's `destroy()` removes its delegated listeners and
 * viewport markup, so no duplicate listeners survive a double-mount.
 *
 * Only `Wunderbaum` itself is imported from the package: the bundled public
 * d.ts exports the class (plus runtime helpers) but not the internal event
 * payload types, so structural local types are used at the boundaries.
 */

import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { isNoteColor, isNoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { isPageType } from '@rtwiki/shared/schemas/pages'
import { IconPlus, IconScissors, IconTemplate } from '@tabler/icons-react'
import {
  noteIdentityColorVar,
  pageIdentityIconElement
} from '../../components/page-identity-badge.js'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { LAYOUT, UI_TEXT } from '../../config/index.js'
// The library stylesheet ships the row/viewport geometry (absolute-positioned
// rows inside a relative list container); without it rows never lay out. The
// layered wrapper places it in `@layer third-party` (see theme/layers.css).
import './wunderbaum-layered.css'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { Wunderbaum } from 'wunderbaum'
import type { TreeDensity, TreeSort } from '../workspace/layout-preferences.js'
import {
  buildForest,
  comparePagesBySort,
  type DropMove,
  dedupeAncestorIds,
  effectiveTreeSort,
  flattenForestOrder,
  forestToNodeData,
  resolveDropMove,
  resolveMultiDropMoves,
  selectedDescendantCounts
} from './wb-adapter.js'

export type { DropMove } from './wb-adapter.js'

/**
 * The library's `ChangeType` enum type, derived from the public
 * `Wunderbaum.update` signature: the package exports only the
 * `Wunderbaum` class at runtime (the enum lives in its internal
 * `types` module), so the string literals `'any'` / `'scroll'` —
 * whose values equal the enum members — are cast to this real type
 * instead of `never`.
 */
type WbChangeType = Parameters<Wunderbaum['update']>[0]

export interface PageTreeHostCallbacks {
  /** Opens a persisted page through RTWiki's controller/tab flow. */
  onOpenPage: (pageId: string) => void
  /** Commits a positional move resolved by the pure adapter. */
  onDropMove: (move: DropMove) => void
  /**
   * Commits a multi-page drag (sidebar-tree Phase 9): one positional move
   * per ancestor-deduped dragged page, in landing order, plus the actual
   * drag source page id (the row the gesture started on, which is not
   * necessarily the first move). Optional so hosts built without a
   * batch-move hook fall back to the single move for that source.
   */
  onDropMoves?: (moves: DropMove[], sourcePageId?: string) => void
  /**
   * Creates a child page under the given parent (row hover quick-create
   * `+`, plan Phase 11). The host guards against double-clicks firing this
   * twice for the same parent.
   */
  onCreateChild: (pageId: string) => void
  /** Requests RTWiki's portalled context menu at pointer coordinates. */
  onContextMenu: (
    payload:
      | { kind: 'page'; pageId: string; x: number; y: number }
      | { kind: 'root'; x: number; y: number }
  ) => void
  /**
   * Opens Quick Edit for a row on Ctrl/Cmd+right-click, instead of the menu.
   * Absent when the host was built without a quick-edit hook.
   */
  onQuickEditPage?: (pageId: string) => void
  /** Commits an inline rename with the title Wunderbaum's editor collected. */
  onRenameCommit: (pageId: string, title: string) => void
  /** Expansion observation for session persistence. */
  onExpandedChange?: (ids: ReadonlySet<string>) => void
  /**
   * Multi-selection mirror for React. The host's synchronous Set is
   * authoritative; this fires once per selection change with the full id
   * list. Optional so hosts built without a React mirror still work.
   */
  onSelectionChange?: (ids: string[]) => void
  /**
   * Escape priority hook (plan Phase 13): consulted before the host
   * clears the selection on Escape. Return true when the keypress was
   * handled elsewhere (PageTree cancels an active cut first) so the
   * host leaves the selection untouched; return false (or omit) for
   * the default clear-selection behaviour.
   */
  onEscapeKey?: () => boolean
}

export interface PageTreeHostOptions {
  pages: Page[]
  activePageId: string | null
  untitledLabel: string
  callbacks: PageTreeHostCallbacks
  /** Self-or-descendant check from the controller's parent map. */
  isSelfOrDescendant: (ancestorId: string, candidateId: string) => boolean
  /**
   * Native filter display mode (owner option, plan Q8): `'hide'` (default)
   * removes non-matching rows; `'dim'` keeps them greyed. Applied in place by
   * `setFilter()` via Wunderbaum's `filterNodes` — React no longer
   * pre-filters the page list, so a filter change never reloads the tree.
   */
  filterMode?: 'hide' | 'dim'
  /**
   * Global display sort (plan Phase 12) and per-branch overrides keyed by
   * parent page id. Display-only: the server `position` order is never
   * rewritten. Applied in place via the library's native `sort()` (see
   * `applySorts`) and re-applied after every `load()`.
   */
  treeSort?: TreeSort
  branchSorts?: ReadonlyMap<string, TreeSort>
  /**
   * Row density (plan Phase 14): `'relaxed'` (default) rows are
   * `LAYOUT.treeRowHeight` tall, `'dense'` rows are
   * `LAYOUT.treeRowHeightDense` tall. Applied live by `setDensity`
   * (mutating `rowHeightPx` + the inline `--wb-row-*` vars) and re-applied
   * after every `load()`; also exposed as `data-density` on the tree
   * element so CSS can select the dense inner/subfile tokens.
   */
  treeDensity?: TreeDensity
  /**
   * Ids currently on the internal cut clipboard (plan Phase 13). The
   * render hook cannot read React state, so PageTree passes the cut
   * ids here (and keeps them current via `setCutIds`); rows in the set
   * render with `data-cut="true"` (dimmed in the CSS module).
   */
  cutIds?: ReadonlySet<string> | readonly string[]
  /**
   * Backlink/reference count pill (plan Phase 15): when true, rows whose
   * page has incoming links render a small count pill after the title.
   * Default off (Q16). Applied live by `setShowBacklinkCounts` (a row
   * re-render, no reload) and re-applied after every `load()`.
   */
  showBacklinkCounts?: boolean
  /**
   * Follow Active Page (plan Phase 10): when false, the active apply in
   * `mount`/`init` and `reload` must not scroll or expand ancestors to
   * reveal the active page (`applyActive(..., { scroll: false })`).
   * Absent keeps the current value (default true).
   */
  followActive?: boolean
}

/** Stable signature of a sort configuration, for reload deduplication. */
function sortSignature(global: TreeSort, overrides: ReadonlyMap<string, TreeSort>): string {
  const entries = [...overrides.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([key, value]) => `${key}=${value}`)
    .join(',')
  return `${global}|${entries}`
}

/**
 * Real-page row height in px for a density. Single source: `LAYOUT`
 * (config/index.ts), which the theme resolver also publishes as
 * `--rtwiki-tree-row-height` (and its `-dense` sibling) — Wunderbaum needs
 * the number for its viewport layout math and cannot read it from the
 * stylesheet, so both sides read LAYOUT instead of mirroring a literal.
 *
 * `tests/browser/tree-geometry.pwspec.ts` renders rows under both
 * densities and compares their measured heights against the published
 * CSS variable, so the two cannot drift apart silently — a mismatch
 * shows up as overlapping or gapped rows rather than as a clean list.
 */
function rowHeightPxForDensity(density: TreeDensity): number {
  return density === 'dense' ? LAYOUT.treeRowHeightDense : LAYOUT.treeRowHeight
}

/** Row inner height in px for a density (row height minus 2px, as LAYOUT derives). */
function rowInnerHeightPxForDensity(density: TreeDensity): number {
  return density === 'dense' ? LAYOUT.treeRowInnerHeightDense : LAYOUT.treeRowInnerHeight
}

/**
 * Double-click guard window for the row quick-create `+` button (plan
 * Phase 11, note 13). A physical double-click fires two `click` events
 * before the `dblclick` event, and Wunderbaum's own dblclick handler does
 * not synthesize clicks — so without this guard a double-click on `+`
 * would create two children. A second click on the same parent within
 * this window is ignored; clicks on other parents are unaffected.
 */
const CREATE_CHILD_CLICK_GUARD_MS = 500

/** Minimal structural shape of a Wunderbaum node used by the host. */
interface WbNodeData {
  kind: 'page'
  pageId: string
  pageType: PageType | null
  field: null
  icon: NoteIcon | null
  color: NoteColor | null
  isTemplate: boolean
  isSnippet: boolean
  backlinkCount: number
}
interface WbNodeLike {
  key: string
  title: string
  parent: WbNodeLike | null
  children: WbNodeLike[] | null
  /**
   * Wunderbaum copies unknown top-level source props into node.data —
   * including our `data` object itself — so the adapter payload lives at
   * node.data.data, never node.data.pageType directly. Read it only through
   * nodePageType below (verified against wunderbaum 0.14.1 Node).
   */
  data?: { data?: WbNodeData } | null
  getLevel(): number
  isActive(): boolean
  isExpanded(): boolean
  /** Tristate: true selected, undefined partly selected, false otherwise. */
  isSelected(): boolean | undefined
  isVisible(): boolean
  /** Matching descendants while a native filter is active (library bookkeeping). */
  subMatchCount?: number
  /** Re-renders this row only ('data' re-runs the render hook; 'status' does not). */
  update(change?: 'data' | 'status'): void
  setActive(flag: boolean, options?: { noEvents?: boolean; focusTree?: boolean }): unknown
  setExpanded(flag: boolean, options?: { noEvents?: boolean; scrollIntoView?: boolean }): unknown
  setFocus(flag?: boolean): void
  setSelected(flag?: boolean, options?: { noEvents?: boolean }): unknown
  toggleSelected(options?: { noEvents?: boolean }): unknown
  startEditTitle(): unknown
  /** Native in-place sort (plan Phase 12); options are the library's SortOptions. */
  sort(options: WbSortOptions): void
}

/**
 * Structural subset of Wunderbaum's `SortOptions` (d.ts:2465) covering
 * exactly the fields this host passes: a property sort for manual order
 * (`propName` + `order`) or the deprecated `cmp` comparator for the
 * display sorts, each with `deep`. Typed structurally against
 * `WbNodeLike` (the same subset the rest of the host uses) instead of
 * importing the library's node type, so no `as never` cast is needed at
 * the call sites.
 */
interface WbSortOptions {
  propName?: string
  order?: 'asc' | 'desc'
  deep?: boolean
  cmp?: (a: WbNodeLike, b: WbNodeLike) => number
}

/**
 * Our page type for a node, or null when unknown. Never trust a bare
 * `node.data?.pageType` read — see WbNodeLike.data. Validation goes through the
 * shared `isPageType` guard so every canonical type (including code/file/render)
 * resolves to itself instead of silently falling back to 'rich' at the callers.
 */
export function nodePageType(node: WbNodeLike): PageType | null {
  const value: unknown = node.data?.data?.pageType
  return isPageType(value) ? value : null
}

/** The page's own icon, or null when it uses the page-type default. */
export function nodeNoteIcon(node: WbNodeLike): NoteIcon | null {
  const value: unknown = node.data?.data?.icon
  return isNoteIcon(value) ? value : null
}

/** The page's own Mantine colour token, or null when it has no override. */
export function nodeNoteColor(node: WbNodeLike): NoteColor | null {
  const value: unknown = node.data?.data?.color
  return isNoteColor(value) ? value : null
}

/** Template marking carried on the node; anything but literal true is false. */
export function nodeIsTemplate(node: WbNodeLike): boolean {
  return node.data?.data?.isTemplate === true
}

/** Snippet marking carried on the node; anything but literal true is false. */
export function nodeIsSnippet(node: WbNodeLike): boolean {
  return node.data?.data?.isSnippet === true
}

/** Incoming-link count carried on the node (plan Phase 15); non-numbers are 0. */
export function nodeBacklinkCount(node: WbNodeLike): number {
  const value: unknown = node.data?.data?.backlinkCount
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0
}

export class PageTreeHost {
  private tree: Wunderbaum | null = null
  private element: HTMLElement | null = null
  private options: PageTreeHostOptions | null = null
  private lastExpandedKey: string | null = null
  private contextMenuDismiss: (() => void) | null = null
  /**
   * Timestamp until which container-level contextmenu events are swallowed.
   * The ContextMenu key and Shift+F10 fire a native contextmenu event in
   * addition to keydown; the keydown handler below already opens RTWiki's
   * menu at the focused row, so the echo must not open it a second time.
   */
  private suppressNextContextMenuUntil = 0
  /**
   * Latest pages list, mirrored for drop resolution at event time. Since
   * Phase 5 this always holds the FULL, unfiltered set (filtering happens
   * in place inside the tree), which is what descendant checks and drop
   * position math want — they no longer see a React-pre-filtered subset.
   */
  private pagesRef: Page[] = []
  /**
   * Expansion snapshot taken when a local sidebar filter becomes active.
   * The library collapses its own auto-expanded nodes on clear, but a
   * `tree.load()` under an active filter recreates nodes without that
   * marking, so a reload must seed expansion from this snapshot (then
   * re-apply the filter) for the clear-restore to survive the reload.
   */
  private preFilterExpanded: ReadonlySet<string> | null = null
  /** Scroll position captured at filter entry, restored on clear. */
  private preFilterScrollTop: number | null = null
  /** Last trimmed filter text passed to `setFilter` ('' = no filter). */
  private filterText = ''
  /** Display mode for the native filter (owner option, default 'hide'). */
  private filterDisplayMode: 'hide' | 'dim' = 'hide'
  /**
   * Authoritative multi-selection set, updated synchronously in the library
   * `select` handler (and by bulk operations) before React is notified once
   * via `onSelectionChange`. React holds only a mirror of this set.
   */
  private selectedIds = new Set<string>()
  /** Range anchor for Shift+click; set by plain and Ctrl/Cmd clicks. */
  private anchorKey: string | null = null
  /**
   * Ancestor-deduped ids captured at dragStart for a multi-page drag
   * (sidebar-tree Phase 9), or null for a single-node drag. Wunderbaum's
   * `dnd.multiSource` is dead in 0.15.0 (typed `false`, never read), so the
   * host reads `getSelectedNodes()` itself; the selection is NOT cleared
   * for a multi-drag (the drop path clears it only after the batch move
   * commits). Consumed by `drop`, reset by `dragEnd`.
   */
  private draggedIds: string[] | null = null
  /**
   * Collapsed-parent selection badge counts: ancestor page id -> number of
   * selected descendants (the ancestor itself excluded). Recomputed once
   * per selection change by walking each selected node's parent chain
   * (ancestor-increment), never by walking every row's subtree.
   */
  private selectedDescendantCounts = new Map<string, number>()
  /**
   * Last quick-create click timestamp per parent page id, for the
   * double-click guard (see CREATE_CHILD_CLICK_GUARD_MS). Host-level (not
   * per-button) so it survives the row re-render the first click causes.
   */
  private lastCreateChildAt = new Map<string, number>()
  /**
   * Display sort configuration (plan Phase 12): the persisted global sort
   * plus session-only per-branch overrides (parent page id -> sort). The
   * effective sort for a branch is override ?? global (`effectiveTreeSort`).
   */
  private sortGlobal: TreeSort = 'manual'
  private branchSorts: ReadonlyMap<string, TreeSort> = new Map()
  /** Last applied sort signature; lets `reload()` skip its dedupe shortcut. */
  private lastSortSignature = ''
  /**
   * Ids on the internal cut clipboard (plan Phase 13), mirrored from
   * PageTree state so the render hook can mark those rows `data-cut`
   * without reading React state. Updated via `setCutIds` and the
   * mount/reload options.
   */
  private cutIds = new Set<string>()
  /**
   * Current row density (plan Phase 14). Mirrored from the mount/reload
   * options and `setDensity`; the constructor's `rowHeightPx` and the
   * inline `--wb-row-*` custom properties are kept in step with it.
   */
  private density: TreeDensity = 'relaxed'
  /**
   * Backlink-count pill visibility (plan Phase 15). Mirrored from the
   * mount/reload options and `setShowBacklinkCounts`; the render hook
   * reads it, so a toggle is a plain row re-render with no data reload.
   */
  private showBacklinkCounts = false
  /**
   * Follow Active Page preference (plan Phase 10), mirrored from the
   * mount/reload options so the `init` and `reload` active applies can
   * honour follow-off (`{ scroll: followActive }`) instead of always
   * scrolling to the active page.
   */
  private followActive = true

  /** Creates and mounts the instance (exactly one per element lifetime). */
  mount(element: HTMLElement, options: PageTreeHostOptions): void {
    if (this.tree) throw new Error('PageTreeHost is already mounted')
    this.element = element
    this.options = options
    this.pagesRef = options.pages
    this.filterDisplayMode = options.filterMode ?? 'hide'
    this.sortGlobal = options.treeSort ?? 'manual'
    this.branchSorts = options.branchSorts ?? new Map()
    this.density = options.treeDensity ?? 'relaxed'
    this.showBacklinkCounts = options.showBacklinkCounts ?? false
    this.followActive = options.followActive ?? true
    this.cutIds = new Set(options.cutIds ?? [])
    this.lastSortSignature = sortSignature(this.sortGlobal, this.branchSorts)
    this.tree = this.createInstance(element, options)
    // A fresh host starts with an empty selection; emit it so a React mirror
    // surviving a StrictMode remount cannot diverge from the tree (B5).
    this.emitSelection()
  }

  destroy(): void {
    this.contextMenuDismiss?.()
    this.contextMenuDismiss = null
    this.tree?.destroy()
    this.tree = null
    this.element = null
    this.options = null
    this.lastExpandedKey = null
    this.preFilterExpanded = null
    this.preFilterScrollTop = null
    this.filterText = ''
    this.filterDisplayMode = 'hide'
    this.selectedIds.clear()
    this.anchorKey = null
    this.draggedIds = null
    this.selectedDescendantCounts.clear()
    this.lastCreateChildAt.clear()
    this.sortGlobal = 'manual'
    this.branchSorts = new Map()
    this.lastSortSignature = ''
    this.cutIds.clear()
    this.density = 'relaxed'
    this.showBacklinkCounts = false
    this.followActive = true
  }

  getInstance(): Wunderbaum | null {
    return this.tree
  }

  /**
   * Reloads data while preserving expansion; re-applies active selection.
   *
   * Filtering is NOT a reload input any more: the filter text lives in the
   * host (`setFilter`) and is applied in place. After every `tree.load()`
   * below, the last filter text is re-applied (B2) — new nodes carry no
   * match state, so without this a reload under an active hide filter
   * blanks the tree.
   */
  reload(options: PageTreeHostOptions): void {
    // Guard against React Strict Mode: destroy() may clear this.tree between
    // the check and the mutations below — use this.tree directly so we never
    // operate on a stale local snapshot.
    const tree = this.tree
    if (!tree) return
    this.options = options

    const prevFilterDisplayMode = this.filterDisplayMode
    this.filterDisplayMode = options.filterMode ?? this.filterDisplayMode
    // Follow Active (plan Phase 10): an absent option keeps the current
    // preference; a present one replaces it and governs both active
    // applies below (dedupe shortcut and full reload).
    if (options.followActive !== undefined) this.followActive = options.followActive
    if (options.treeSort !== undefined) this.sortGlobal = options.treeSort
    if (options.branchSorts !== undefined) this.branchSorts = options.branchSorts
    const sortSignatureNow = sortSignature(this.sortGlobal, this.branchSorts)
    const sortChanged = sortSignatureNow !== this.lastSortSignature
    this.lastSortSignature = sortSignatureNow
    // Density (plan Phase 14): an absent option keeps the current density.
    // The dedupe path below applies it live via setDensity; the full-reload
    // path mutates the option before load() so the fresh nodes render at
    // the new height (see applyDensityOption).
    const densityChanged = options.treeDensity !== undefined && options.treeDensity !== this.density
    const nextDensity = options.treeDensity ?? this.density
    const selectionBefore = new Set(this.selectedIds)
    // Cut-clipboard ids (plan Phase 13): an absent option keeps the
    // current set (PageTree also pushes updates via `setCutIds`); a
    // present one replaces it. The full-reload path below re-renders
    // every row through the render hook, which reads the new set; the
    // dedupe shortcut must refresh the affected rows itself.
    const cutBefore = this.cutIds
    if (options.cutIds !== undefined) this.cutIds = new Set(options.cutIds)
    const cutChanged =
      cutBefore.size !== this.cutIds.size || [...this.cutIds].some((id) => !cutBefore.has(id))
    // Backlink pill visibility (plan Phase 15): an absent option keeps the
    // current value. The dedupe path applies it live via
    // setShowBacklinkCounts; the full-reload path sets the field before
    // load() so the recreated rows render with the right pill state.
    const backlinkChanged =
      options.showBacklinkCounts !== undefined &&
      options.showBacklinkCounts !== this.showBacklinkCounts
    const nextShowBacklinkCounts = options.showBacklinkCounts ?? this.showBacklinkCounts

    // Deduplication check: if the pages array is identical to what was already
    // loaded (e.g. initial mount or redundant renders), skip the expensive
    // and destructive tree.load() pass and only update active node selection.
    // A filter-mode change still re-applies the in-place filter (no reload),
    // and a sort change still re-applies the in-place display sort (plan
    // Phase 12) — the sort signature is part of the dedupe key so a sort-only
    // change can never be swallowed by the same-pages shortcut.
    if (this.pagesRef === options.pages) {
      if (prevFilterDisplayMode !== this.filterDisplayMode && this.filterText !== '') {
        this.applyFilterToTree()
        this.pruneHiddenSelection()
      }
      if (sortChanged) this.applySorts()
      if (densityChanged) this.setDensity(nextDensity)
      if (backlinkChanged) this.setShowBacklinkCounts(nextShowBacklinkCounts)
      if (cutChanged) this.refreshCutMarkers(new Set([...cutBefore, ...this.cutIds]))
      this.applyActive(options.activePageId, { scroll: this.followActive })
      const selectionChanged =
        selectionBefore.size !== this.selectedIds.size ||
        [...selectionBefore].some((id) => !this.selectedIds.has(id))
      if (selectionChanged) this.emitSelection()
      return
    }

    this.pagesRef = options.pages
    const expanded = this.expandedForReload()
    // Capture the viewport position before load(): Wunderbaum's clear()
    // removes all row markup, the list height collapses, and the browser
    // clamps scrollTop to 0 — so the immediate update below would render
    // the TOP virtual window while the container later returns to the old
    // scrollTop (scroll anchoring / applyActive), leaving blank rows.
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScrollTop = scroller?.scrollTop ?? 0
    const oldRowHeight = rowHeightPxForDensity(this.density)
    // Mutate the row-height option before load() so the recreated nodes
    // render at the new density (plan Phase 14); the update('any') below
    // then paints them without a second density pass.
    if (densityChanged) this.applyDensityOption(nextDensity)
    if (backlinkChanged) this.showBacklinkCounts = nextShowBacklinkCounts
    tree.load({
      children: forestToNodeData(
        buildForest(options.pages),
        expanded,
        options.untitledLabel
      ) as never
    })
    // Data swaps discard and re-create row markup; the throttled viewport
    // update would briefly leave rows unpositioned (stale `top` offsets,
    // pointer interception). Force the render synchronously.
    // Read this.tree again here: Strict Mode may have destroyed the instance
    // while load() ran asynchronously.
    if (this.tree !== tree) return
    this.tree.update('any' as WbChangeType, { immediate: true })
    // Resync the virtualizer to the pre-reload scroll position: restore
    // scrollTop (the browser clamps it to the new maximum if rows were
    // removed) and force an immediate scroll update — the same path a
    // native scroll event takes — so the rendered window matches the
    // viewport instead of the top window load() clamped us to. Position
    // is preserved (consistent with applyActive's keepScroll intent);
    // applyActive below may still scroll to an off-screen active node.
    if (this.tree !== tree) return
    const targetScrollTop =
      densityChanged && oldRowHeight > 0
        ? Math.round((savedScrollTop * rowHeightPxForDensity(nextDensity)) / oldRowHeight)
        : savedScrollTop
    if (scroller && targetScrollTop !== 0) {
      scroller.scrollTop = targetScrollTop
      this.tree.update('scroll' as WbChangeType, { immediate: true })
    }
    if (this.tree !== tree) return
    // load() recreated every node in manual order (and renumbered the
    // library's `_nativeIndex` to match), so re-apply the display sort on
    // the fresh nodes (plan Phase 12). Selection/active restore below is
    // id-based and order-independent.
    this.applySorts()
    if (this.tree !== tree) return
    // tree.load() recreated every node with selected=false. Prune ids that
    // no longer exist, then restore the surviving selection by id so a
    // reload (rename, duplicate, refresh) never silently drops it (B5).
    const survivingIds = new Set(options.pages.map((page) => page.id))
    for (const id of [...this.selectedIds]) {
      if (!survivingIds.has(id)) this.selectedIds.delete(id)
    }
    if (this.anchorKey !== null && !survivingIds.has(this.anchorKey)) {
      this.anchorKey = null
    }
    if (this.selectedIds.size > 0) {
      tree.runWithDeferredUpdate(() => {
        for (const id of this.selectedIds) {
          tree.findKey(id)?.setSelected(true, { noEvents: true })
        }
      })
    }
    if (this.tree !== tree) return
    // B2: re-apply the last filter text after load(). Without this the new
    // nodes have no match state and an active hide filter blanks the tree.
    // This internal re-apply does not clear the selection restored above
    // (that is `setFilter`'s job on a filter *change*); it only prunes ids
    // the re-applied filter now hides, so Trash can never act on them.
    if (this.filterText !== '') {
      this.applyFilterToTree()
      this.pruneHiddenSelection()
    }
    if (this.tree !== tree) return
    this.applyActive(options.activePageId, { scroll: this.followActive })
    this.observeExpansion(true)
    // Badge counts must reflect the pruned/restored selection, not the
    // pre-reload one the load redraw rendered with. Diff-based: a no-op
    // when the selection survived unchanged.
    this.refreshSelectionBadges()
    const selectionChanged =
      selectionBefore.size !== this.selectedIds.size ||
      [...selectionBefore].some((id) => !this.selectedIds.has(id))
    if (selectionChanged) this.emitSelection()
  }

  /**
   * Updates the display sort (global + per-branch overrides, plan Phase 12)
   * and applies it in place. The global value is the persisted layout
   * preference; overrides are session-only React state (Q14).
   */
  setTreeSort(global: TreeSort, branchSorts: ReadonlyMap<string, TreeSort>): void {
    this.sortGlobal = global
    this.branchSorts = branchSorts
    this.lastSortSignature = sortSignature(global, branchSorts)
    this.applySorts()
  }

  /**
   * Applies a row-density change live (plan Phase 14), without recreating
   * the tree: Wunderbaum reads `tree.options.rowHeightPx` on every layout
   * pass (esm:2245,4697,7000), so mutating the option, updating the inline
   * `--wb-row-outer/inner-height` custom properties the constructor set
   * (esm:6519-6521 — inline styles beat the stylesheet bridge in
   * page-tree.module.css), exposing `data-density` for the CSS inner
   * tokens, and forcing an immediate `update('any')` re-renders the
   * virtual window at the new height. Expansion, selection, focus and
   * the active page are node state, not layout state, so they all survive
   * untouched — no snapshot/re-seed recreate is needed. The scroll
   * position is re-pinned to the same logical row offset: pixel scrollTop
   * is scaled by the row-height ratio so the same rows stay in the
   * viewport when row heights change.
   */
  setDensity(density: TreeDensity): void {
    if (density === this.density) return
    const oldRowHeight = rowHeightPxForDensity(this.density)
    const newRowHeight = rowHeightPxForDensity(density)
    this.applyDensityOption(density)
    const tree = this.tree
    if (!tree) return
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScrollTop = scroller?.scrollTop ?? 0
    tree.update('any' as WbChangeType, { immediate: true })
    if (this.tree !== tree) return
    // Preserve logical scroll position across row-height changes. Restoring the
    // old pixel offset shifts the viewport when rows shrink/grow, which can
    // virtualize previously-visible rows out of the DOM.
    const targetScrollTop =
      oldRowHeight > 0 ? Math.round((savedScrollTop * newRowHeight) / oldRowHeight) : savedScrollTop
    if (scroller && scroller.scrollTop !== targetScrollTop) {
      scroller.scrollTop = targetScrollTop
      tree.update('scroll' as WbChangeType, { immediate: true })
    }
  }

  /**
   * Mutates the live row-height inputs for a density without rendering:
   * the `rowHeightPx` option, the inline `--wb-row-outer/inner-height`
   * properties, and the `data-density` attribute the dense CSS tokens
   * key off. Callers render afterwards (`setDensity`'s update, or a
   * reload's load + update).
   */
  private applyDensityOption(density: TreeDensity): void {
    this.density = density
    const tree = this.tree
    if (!tree) return
    tree.options.rowHeightPx = rowHeightPxForDensity(density)
    const treeElement = (tree as unknown as { element?: HTMLElement }).element ?? this.element
    treeElement?.setAttribute('data-density', density)
    treeElement?.style.setProperty('--wb-row-outer-height', `${rowHeightPxForDensity(density)}px`)
    treeElement?.style.setProperty(
      '--wb-row-inner-height',
      `${rowInnerHeightPxForDensity(density)}px`
    )
  }

  /**
   * Replaces the cut-clipboard id set (plan Phase 13) and re-marks the
   * affected rows. PageTree calls this whenever its clipboard state
   * changes; the render hook reads the set, so a per-node `data`
   * update re-runs it for exactly the rows whose marker may have
   * flipped (the union of the old and new sets).
   */
  setCutIds(ids: ReadonlySet<string> | readonly string[]): void {
    const next = new Set(ids)
    const changed = next.size !== this.cutIds.size || [...next].some((id) => !this.cutIds.has(id))
    if (!changed) return
    const affected = new Set([...this.cutIds, ...next])
    this.cutIds = next
    this.refreshCutMarkers(affected)
  }

  /**
   * Applies a backlink-pill visibility change live (plan Phase 15): the
   * render hook reads `showBacklinkCounts` on every row render, so forcing
   * an immediate `update('any')` repaints the virtual window with or
   * without the pills — no data reload, and expansion, selection, focus
   * and scroll all survive (scroll is re-pinned afterwards, as in
   * `setDensity`). Rows outside the virtual window pick the state up when
   * they next render.
   */
  setShowBacklinkCounts(next: boolean): void {
    if (next === this.showBacklinkCounts) return
    this.showBacklinkCounts = next
    const tree = this.tree
    if (!tree) return
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScrollTop = scroller?.scrollTop ?? 0
    tree.update('any' as WbChangeType, { immediate: true })
    if (this.tree !== tree) return
    if (scroller && scroller.scrollTop !== savedScrollTop) {
      scroller.scrollTop = savedScrollTop
      tree.update('scroll' as WbChangeType, { immediate: true })
    }
  }

  /**
   * Re-renders the given rows so the render hook re-applies (or
   * removes) their `data-cut` marker, then mirrors the attribute
   * directly onto any rendered row element as a belt to that brace:
   * a row the virtualizer has not repainted yet still shows the
   * correct marker immediately.
   */
  private refreshCutMarkers(affected: ReadonlySet<string>): void {
    const tree = this.tree
    if (!tree) return
    for (const key of affected) {
      this.asNode(tree.findKey(key))?.update('data')
      const row = this.rowElement(key)
      if (!row) continue
      if (this.cutIds.has(key)) row.setAttribute('data-cut', 'true')
      else row.removeAttribute('data-cut')
    }
  }

  /**
   * Applies the display sort in place via Wunderbaum's native `sort()`
   * (plan Phase 12 spike, d.ts:1158): nodes are reordered, never recreated,
   * so expansion, scroll, selection, focus and the active page all survive
   * a sort change — no reload, no dedupe trap. The global sort runs deep
   * from the root; each per-branch override then re-sorts just that
   * branch's children (`deep: false`), so an override always wins over the
   * global for its branch. Manual order is restored from `_nativeIndex`,
   * which the library renumbers on every `load()` from the manual-ordered
   * data `buildForest` produced (`_loadSourceObject` →
   * `resetNativeChildOrder`, esm:4176,4217); sorting itself
   * never touches it, so it always holds the server `position` order.
   *
   * The comparator is the library's deprecated `cmp` option: the supported
   * `key` option returns a single comparable value, which cannot express
   * "newest first, then title, then id" tie-breaks. `cmp` is still honoured
   * in the pinned 0.15.0 (esm `sort()`), and the version is pinned.
   */
  private applySorts(): void {
    const tree = this.tree
    if (!tree) return
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScrollTop = scroller?.scrollTop ?? 0
    const pageById = new Map(this.pagesRef.map((page) => [page.id, page]))
    const cmpFor =
      (sort: TreeSort) =>
      (a: WbNodeLike, b: WbNodeLike): number => {
        const pageA = pageById.get(a.key)
        const pageB = pageById.get(b.key)
        if (!pageA || !pageB) return a.key.localeCompare(b.key)
        return comparePagesBySort(pageA, pageB, sort)
      }
    const sortNode = (node: WbNodeLike, sort: TreeSort, deep: boolean): void => {
      if (sort === 'manual') {
        node.sort({ propName: '_nativeIndex', order: 'asc', deep })
      } else {
        node.sort({ cmp: cmpFor(sort), deep })
      }
    }
    const root = this.asNode(tree.root)
    if (root) sortNode(root, this.sortGlobal, true)
    for (const [parentId, sort] of this.branchSorts) {
      const node = this.asNode(tree.findKey(parentId))
      if (node) sortNode(node, sort, false)
    }
    if (this.tree !== tree) return
    // A structure update re-renders rows but must not move the viewport:
    // re-pin the scroll position (the browser clamps to the new maximum).
    if (scroller && scroller.scrollTop !== savedScrollTop) {
      scroller.scrollTop = savedScrollTop
      tree.update('scroll' as WbChangeType, { immediate: true })
    }
  }

  /** Effective display sort for a branch's children (null = root branch). */
  private effectiveSortFor(parentId: string | null): TreeSort {
    return effectiveTreeSort(parentId, this.sortGlobal, this.branchSorts)
  }

  /** Parent page id for a page, or undefined when the id is not a page. */
  private parentIdOf(pageId: string): string | null | undefined {
    const page = this.pagesRef.find((candidate) => candidate.id === pageId)
    return page ? (page.parentId ?? null) : undefined
  }

  /**
   * Applies the sidebar search text in place via Wunderbaum's `filterNodes`
   * (Phase 5): no data reload, expansion and scroll are preserved by the
   * library, and matches are highlighted with `<mark>`. The text is trimmed
   * first (parity with the former React pre-filter, which trimmed at
   * `pages-controller-utils.ts`); the library itself does not trim. Empty
   * text clears the filter (`filterNodes('')` is the library's clear path,
   * which also collapses the nodes its autoExpand opened).
   *
   * The selection is cleared (and emitted) BEFORE the filter is applied
   * (Q2): rows the filter hides must never stay selected for a bulk action.
   */
  setFilter(text: string): void {
    const trimmed = text.trim()
    if (trimmed === this.filterText) return
    const wasActive = this.filterText !== ''
    const tree = this.tree
    const scroller = (tree as unknown as { element?: HTMLElement } | null)?.element
    if (trimmed !== '' && !wasActive) {
      // Filter entry: snapshot expansion + scroll so a reload under the
      // filter can seed from them and clearing can restore them.
      this.preFilterExpanded = this.collectExpanded()
      this.preFilterScrollTop = scroller?.scrollTop ?? 0
    }
    this.filterText = trimmed
    this.clearSelection()
    if (!tree) return
    this.applyFilterToTree()
    if (trimmed === '') {
      this.preFilterExpanded = null
      const restoreScrollTop = this.preFilterScrollTop
      this.preFilterScrollTop = null
      if (restoreScrollTop !== null && scroller && scroller.scrollTop !== restoreScrollTop) {
        scroller.scrollTop = restoreScrollTop
        tree.update('scroll' as WbChangeType, { immediate: true })
      }
    }
  }

  /**
   * Runs the library filter for the current `filterText` without touching
   * the selection. Scroll is saved/restored around the call: `filterNodes`
   * re-renders in place and does not reset scrollTop the way `load()` does,
   * but hiding rows can clamp it, so the pre-filter position is re-pinned
   * (the browser clamps to the new maximum) and the virtualizer resynced.
   */
  private applyFilterToTree(): void {
    const tree = this.tree
    if (!tree) return
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScrollTop = scroller?.scrollTop ?? 0
    tree.filterNodes(this.filterText, {
      mode: this.filterDisplayMode,
      matchBranch: false,
      autoExpand: true,
      highlight: true,
      hideExpanders: true,
      noData: UI_TEXT.noResults
    })
    if (this.tree !== tree) return
    if (scroller && scroller.scrollTop !== savedScrollTop) {
      scroller.scrollTop = savedScrollTop
      tree.update('scroll' as WbChangeType, { immediate: true })
    }
  }

  /**
   * Drops selected ids whose nodes the current filter hides. Used after a
   * reload re-applies the filter: a renamed page may no longer match, and
   * its (now invisible) selection must not survive into a bulk action.
   */
  private pruneHiddenSelection(): void {
    const tree = this.tree
    if (!tree || this.selectedIds.size === 0) return
    let changed = false
    for (const id of [...this.selectedIds]) {
      const node = tree.findKey(id)
      if (!node?.isVisible()) {
        node?.setSelected(false, { noEvents: true })
        this.selectedIds.delete(id)
        changed = true
      }
    }
    if (this.anchorKey !== null) {
      const anchor = tree.findKey(this.anchorKey)
      if (!anchor?.isVisible()) this.anchorKey = null
    }
    if (changed) this.refreshSelectionBadges()
  }

  /**
   * Applies the active (open) page styling.
   *
   * With `scroll: true` (default) this is today's behaviour: `setActive`
   * reveals the node (expands ancestors, scrolls it into view), except that
   * an already-visible target keeps the current scroll position so clicking
   * a row never makes the list jump.
   *
   * With `scroll: false` (Follow Active off, plan Phase 10) the library's
   * `setActive` still calls `makeVisible()` internally (esm:5259), which
   * expands ancestors and scrolls — there is no library option to suppress
   * that. So this path saves the scroll position and the expansion set
   * first, calls `setActive`, then undoes both side effects: ancestors the
   * library newly expanded are collapsed again (with `noEvents`, then the
   * restored set is re-persisted via `observeExpansion(true)`), and the
   * scroll position is pinned back across the next frames (the library's
   * scroll lands in a microtask, after the synchronous restore). The node
   * keeps its active styling; it simply stays wherever the user left it.
   * `locatePage` is the explicit override that reveals it on demand.
   */
  applyActive(pageId: string | null, options?: { scroll?: boolean }): void {
    const tree = this.tree
    if (!tree) return
    // Guard against Strict Mode remount: tree may have been destroyed
    // between the check above and here.
    const previous = tree.getActiveNode()
    if (pageId === null) {
      previous?.setActive(false, { noEvents: true })
      this.syncVisibleRowAria()
      return
    }
    if (previous?.key === pageId) return
    const target = tree.findKey(pageId)
    if (!target) return
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScroll = scroller?.scrollTop ?? 0

    if (options?.scroll === false) {
      const expandedBefore = this.collectExpanded()
      target.setActive(true, { noEvents: true })
      // Undo the ancestor expansion makeVisible() just performed: collapse
      // every node that was not expanded before the call. Nodes already
      // expanded keep their state, so the user's tree shape is untouched.
      for (const id of this.collectExpanded()) {
        if (!expandedBefore.has(id)) {
          tree.findKey(id)?.setExpanded(false, { noEvents: true })
        }
      }
      // makeVisible's expand events already persisted the expanded set;
      // re-persist the restored one so session state matches the tree.
      this.observeExpansion(true)
      if (scroller) this.pinScrollTop(scroller, savedScroll)
      this.syncVisibleRowAria()
      return
    }

    // setActive() always calls makeVisible() -> scrollTo(), which re-pins the
    // node to the viewport edge (a below-fold node is pinned to the BOTTOM).
    // When the target already overlaps the visible viewport (e.g. the user
    // clicked a row they can see, even one straddling the bottom edge) that
    // scroll makes the whole list jump, which is disorienting. Preserve the
    // scroll position in that case; only let it scroll when the node is fully
    // outside the viewport so an off-screen selection still becomes reachable.
    const rowEl = this.rowElement(target.key)
    let keepScroll = false
    if (scroller && rowEl) {
      const r = rowEl.getBoundingClientRect()
      const s = scroller.getBoundingClientRect()
      keepScroll = r.bottom > s.top && r.top < s.bottom
    }
    const activation = target.setActive(true, { noEvents: true })
    if (keepScroll && scroller) {
      this.pinScrollTop(scroller, savedScroll, activation)
    }
    // setActive's status update skips the render hook (and strips
    // aria-selected), so mirror both attributes onto visible rows here.
    // Selection and activation stay independent (B6).
    this.syncVisibleRowAria()
  }

  /**
   * Pins a scroller back to `scrollTop` across the next few frames.
   *
   * Wunderbaum 0.15.0's scrollIntoView() is async (esm:5211-5214) and
   * always returns a promise: it returns tree.scrollTo() (esm:7871-7918),
   * which is synchronous and returns undefined, and the async wrapper
   * resolves with that. So the normal path settles fine — the scroll lands
   * in a microtask after the ancestor expands, not synchronously at call
   * time. The only hang path is scrollTo's assertion (esm:7883, invalid
   * node / `_rowIdx == null`) rejecting scrollIntoView(): makeVisible()
   * chains `.then(() => dfd.resolve())` with no `.catch` (esm:4438-4441),
   * so its Deferred never settles. We therefore cannot rely on the
   * activation promise alone to know when the scroll was applied. Instead,
   * pin the scroll position back across the next few frames — a rAF
   * restore lands after that microtask scroll and cancels the jump. (The
   * promise fallback is best-effort.)
   */
  private pinScrollTop(scroller: HTMLElement, scrollTop: number, activation?: unknown): void {
    const restore = (): void => {
      if (scroller.scrollTop !== scrollTop) scroller.scrollTop = scrollTop
    }
    restore()
    let frames = 0
    const tick = (): void => {
      restore()
      if (++frames < 5) requestAnimationFrame(tick)
    }
    requestAnimationFrame(tick)
    if (activation !== undefined) {
      Promise.resolve(activation)
        .finally(restore)
        .catch(() => {})
    }
  }

  /** Applies a session-restoration expansion seed (once per identity). */
  applySeed(ids: ReadonlySet<string>): void {
    const tree = this.tree
    if (!tree || ids.size === 0) return
    tree.runWithDeferredUpdate(() => {
      for (const id of ids) {
        tree.findKey(id)?.setExpanded(true, { noEvents: true })
      }
    })
    this.observeExpansion(true)
  }

  /** Force-expands a page row (used after creating a child beneath it). */
  expandPage(pageId: string): void {
    this.tree?.findKey(pageId)?.setExpanded(true)
  }

  /**
   * Reveals a page on demand (tree header "Locate Active Page", plan
   * Phase 10): expands its ancestors and scrolls it into view via
   * `makeVisible()` (d.ts:980), then moves the library focus ring to it.
   * This is the explicit override for Follow Active off — it works
   * regardless of that toggle. `expandPage` is not a substitute: it only
   * expands the node itself, and `applyActive` early-returns when the node
   * is already active.
   *
   * The makeVisible promise is fire-and-forget: normally it settles (the
   * async scrollIntoView() resolves the synchronous scrollTo()'s
   * undefined), but it can hang if scrollTo's assertion rejects and
   * makeVisible never catches it — see `pinScrollTop`. The ancestor
   * expansion itself is applied synchronously, so focusing immediately is
   * safe. The aria-activedescendant sync is retried next frame because
   * the virtualizer may not have rendered the row yet.
   */
  locatePage(pageId: string): void {
    const tree = this.tree
    if (!tree) return
    const node = tree.findKey(pageId)
    if (!node) return
    void node.makeVisible().catch(() => {})
    node.setFocus()
    this.syncActiveDescendant(node)
    requestAnimationFrame(() => this.syncActiveDescendant(node))
  }

  /**
   * Collapses every branch, then re-expands the active page's ancestor
   * chain so the open page never disappears (plan Q13). The scroll
   * position is restored afterwards (the browser clamps it if the
   * collapsed content is now shorter than the old offset).
   *
   * `deep: true` is load-bearing: without it the library's collapse only
   * reaches top-level nodes and deeper expanded flags survive, so sibling
   * subtrees of the re-expanded active chain would reappear expanded.
   * `keepActiveNodeVisible: false` stops the library scrolling the active
   * node into view at the end of the collapse.
   *
   * Ordering note: collapsing applies synchronously (each `setExpanded`
   * body runs before any await when collapsing), so re-expanding the
   * ancestor chain immediately after the call is deterministic; the
   * returned promise is not awaited.
   */
  collapseAll(): void {
    const tree = this.tree
    if (!tree) return
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const savedScrollTop = scroller?.scrollTop ?? 0
    void tree.expandAll(false, { keepActiveNodeVisible: false, deep: true }).catch(() => {})
    // Re-expand the active page's ancestors (excluding the system root,
    // whose parent is null) without scrolling.
    let ancestor = this.asNode(tree.getActiveNode())?.parent ?? null
    while (ancestor?.parent) {
      void ancestor.setExpanded(true, { scrollIntoView: false })
      ancestor = ancestor.parent
    }
    if (scroller) {
      scroller.scrollTop = savedScrollTop
      tree.update('scroll' as WbChangeType, { immediate: true })
    }
    this.observeExpansion(true)
    this.syncVisibleRowAria()
  }

  /**
   * Expands every descendant of a page (context menu "Expand Subtree").
   * `node.expandAll` acts on descendants only (d.ts:765) — the target node
   * itself keeps its own expanded state, so expanding the subtree of a
   * collapsed node pre-expands its branches without opening the node.
   * `keepActiveNodeVisible: false` stops the library scrolling the active
   * page into view as a side effect.
   */
  expandSubtree(pageId: string): void {
    const node = this.tree?.findKey(pageId)
    if (!node) return
    void node.expandAll(true, { keepActiveNodeVisible: false }).catch(() => {})
  }

  /**
   * Collapses every descendant of a page (context menu "Collapse
   * Subtree"). Like `expandSubtree`, this acts on descendants only — the
   * target node itself stays expanded. `deep: true` collapses every
   * descendant level (without it only direct children collapse).
   */
  collapseSubtree(pageId: string): void {
    const node = this.tree?.findKey(pageId)
    if (!node) return
    void node.expandAll(false, { deep: true, keepActiveNodeVisible: false }).catch(() => {})
  }

  /** Restores tree focus after structural changes; never opens a page. */
  restoreFocus(preferredId: string | null): void {
    const tree = this.tree
    if (!tree) return
    const target =
      (preferredId !== null ? tree.findKey(preferredId) : null) ??
      tree.getActiveNode() ??
      tree.root.children?.[0] ??
      null
    if (!target) return
    target.setActive(true, { noEvents: true })
    // DOM focus must land on the row itself (tests and screen readers both
    // observe document.activeElement); the row carries tabindex=-1.
    const row = this.rowElement(target.key)
    row?.focus()
    this.syncActiveDescendant(target)
    this.syncVisibleRowAria()
  }

  /**
   * Points the tree container's `aria-activedescendant` at the row the keyboard
   * is currently on.
   *
   * Wunderbaum moves an internal focus ring with the arrow keys, but the
   * container is what actually holds DOM focus and every row is `tabindex=-1`,
   * so nothing in the accessibility tree reflects that ring. Without this a
   * screen-reader user pressing Down hears no change. The row element may not
   * be rendered yet (the tree virtualises), in which case the pointer is left
   * alone rather than set to a dangling id.
   */
  syncActiveDescendant(node: { key?: string } | null | undefined): void {
    const container = this.tree?.element as HTMLElement | undefined
    if (!container) return
    const key = node?.key ?? null
    if (key === null) {
      container.removeAttribute('aria-activedescendant')
      return
    }
    const id = `wb-row-${key}`
    const row = container.querySelector(`#${CSS.escape(id)}`)
    if (row) container.setAttribute('aria-activedescendant', id)
  }

  // -------------------------------------------------------------------------

  /** Finds the rendered row element for a node key, if visible. */
  private rowElement(key: string): HTMLElement | null {
    const element = this.element
    if (!element) return null
    return element.querySelector<HTMLElement>(`div.wb-row[data-page-id="${CSS.escape(key)}"]`)
  }

  /** The currently selected page ids (host Set copy, insertion order). */
  getSelectedIds(): string[] {
    return [...this.selectedIds]
  }

  /** Clears the whole selection and notifies React once (no-op when empty). */
  clearSelection(): void {
    if (this.selectedIds.size === 0) return
    this.deselectAllNodes()
    this.selectedIds.clear()
    this.anchorKey = null
    this.refreshSelectionBadges()
    this.syncVisibleRowAria()
    this.emitSelection()
  }

  /**
   * Ids of the currently visible rows in display order (collapsed and
   * filter-hidden rows excluded). PageTree uses this while a filter is
   * active so keyboard indent chooses its previous sibling from the
   * filter-visible order, not the full manual list (plan Phase 13).
   */
  getVisibleIds(): string[] {
    return this.visibleNodes().map((node) => node.key)
  }

  /** Selects every visible row (Ctrl/Cmd+A), replacing any prior selection. */
  selectAllVisible(): void {
    const tree = this.tree
    if (!tree) return
    const visible = this.visibleNodes()
    this.deselectAllNodes()
    tree.runWithDeferredUpdate(() => {
      for (const node of visible) node.setSelected(true, { noEvents: true })
    })
    this.syncSelectionFromTree()
  }

  /**
   * Selects the visible range between two keys in display order. With
   * `add: false` (plain Shift+click) the range replaces the selection; with
   * `add: true` (Ctrl+Shift+click) it is unioned into it (Q1).
   */
  selectVisibleRange(fromKey: string, toKey: string, options: { add: boolean }): void {
    const tree = this.tree
    if (!tree) return
    const visible = this.visibleNodes()
    const keys = visible.map((node) => node.key)
    let from = fromKey
    if (!keys.includes(from)) {
      from = tree.getActiveNode()?.key ?? toKey
    }
    if (!keys.includes(from)) from = toKey
    const fromIndex = keys.indexOf(from)
    const toIndex = keys.indexOf(toKey)
    if (fromIndex < 0 || toIndex < 0) return
    const lo = Math.min(fromIndex, toIndex)
    const hi = Math.max(fromIndex, toIndex)
    const range = visible.slice(lo, hi + 1)
    if (!options.add) this.deselectAllNodes()
    tree.runWithDeferredUpdate(() => {
      for (const node of range) node.setSelected(true, { noEvents: true })
    })
    this.syncSelectionFromTree()
  }

  /** Visible rows in display order (collapsed/filtered rows excluded). */
  private visibleNodes(): WbNodeLike[] {
    const tree = this.tree
    if (!tree) return []
    const nodes: WbNodeLike[] = []
    tree.visitRows((node) => {
      const wbNode = node as unknown as WbNodeLike
      if (wbNode.isVisible()) nodes.push(wbNode)
    })
    return nodes
  }

  /** Deselects every node without firing per-node select events. */
  private deselectAllNodes(): void {
    const tree = this.tree
    if (!tree) return
    tree.runWithDeferredUpdate(() => {
      tree.visit((node) => {
        const wbNode = node as unknown as WbNodeLike
        if (wbNode.isSelected() !== false) wbNode.setSelected(false, { noEvents: true })
      })
    })
  }

  /** Rebuilds the host Set from the tree and notifies React once on change. */
  private syncSelectionFromTree(): void {
    const tree = this.tree
    if (!tree) return
    const next = new Set<string>()
    for (const node of tree.getSelectedNodes()) next.add(node.key)
    const changed =
      next.size !== this.selectedIds.size || [...next].some((id) => !this.selectedIds.has(id))
    this.selectedIds = next
    this.refreshSelectionBadges()
    this.syncVisibleRowAria()
    if (changed) this.emitSelection()
  }

  /** Notifies React of the current selection (single emit per change). */
  private emitSelection(): void {
    this.options?.callbacks.onSelectionChange?.([...this.selectedIds])
  }

  /**
   * Recomputes selection badge counts from the host Set and re-renders only
   * the ancestor rows whose count changed. A per-node `data` update re-runs
   * the render hook for that row without clearing row markup, so scroll and
   * DOM focus survive — unlike `tree.update('any')`, which removes every
   * row element (clearMarkup) before repainting. Rows that are not rendered
   * (outside the viewport, under a collapsed ancestor) are skipped by the
   * library and pick the badge up when they are next rendered.
   *
   * This must run AFTER the host Set changes: the library redraws rows
   * inside `setSelected` before its `select` event reaches the host, so
   * that redraw still sees the previous counts.
   */
  private refreshSelectionBadges(): void {
    const tree = this.tree
    if (!tree) return
    const previous = this.selectedDescendantCounts
    // Single definition in the pure adapter (plan Phase 6): strict
    // descendants only, system root excluded, duplicates counted once.
    const next = selectedDescendantCounts(this.pagesRef, this.selectedIds)
    this.selectedDescendantCounts = next
    const affected = new Set<string>([...previous.keys(), ...next.keys()])
    for (const key of affected) {
      if (previous.get(key) === next.get(key)) continue
      this.asNode(tree.findKey(key))?.update('data')
    }
  }

  /**
   * Collapsed-parent count badge for a row, or null when none applies.
   * Selection wins over filter matches when both apply (plan Q10): the
   * selection is the user's own doing and the action bar already counts
   * it, while the filter count stays visible on the row's submatch
   * styling. Filter counts come from the library's own `subMatchCount` —
   * the same matcher `filterNodes` used — so no second walk is needed.
   */
  private collapsedBadge(node: WbNodeLike): { count: number; kind: 'selection' | 'filter' } | null {
    if (node.children === null || node.children.length === 0) return null
    if (node.isExpanded()) return null
    const selected = this.selectedDescendantCounts.get(node.key) ?? 0
    if (selected > 0) return { count: selected, kind: 'selection' }
    if (this.filterText !== '') {
      const matches = node.subMatchCount ?? 0
      if (matches > 0) return { count: matches, kind: 'filter' }
    }
    return null
  }

  /**
   * Mirrors selection/activation ARIA onto rendered rows after status-only
   * updates. Wunderbaum's status render path (`_render` with change=status)
   * skips the render hook and its `_render_aria` removes `aria-selected`
   * when checkbox:false, so hook values alone go stale on activation,
   * focus moves and bulk deselection. Selection still maps only to
   * `aria-selected` and activation only to `data-active` (B6) — this helper
   * never conflates the two.
   */
  private syncVisibleRowAria(): void {
    const tree = this.tree
    if (!tree) return
    tree.visitRows((node) => {
      const wbNode = node as unknown as WbNodeLike
      const row = this.rowElement(wbNode.key)
      if (!row) return
      row.setAttribute('aria-selected', String(wbNode.isSelected() === true))
      row.setAttribute('data-active', String(wbNode.isActive()))
    })
  }

  private collectExpanded(): ReadonlySet<string> {
    const set = new Set<string>()
    const tree = this.tree
    if (!tree) return set
    for (const node of tree) {
      if (node.isExpanded()) set.add(node.key)
    }
    return set
  }

  private observeExpansion(force = false): void {
    const ids = this.collectExpanded()
    const key = [...ids].sort().join('|')
    if (!force && key === this.lastExpandedKey) return
    this.lastExpandedKey = key
    // While a native filter is active, expansion is forced by the library's
    // autoExpand to reveal matches. Persisting it would overwrite the user's
    // pre-filter tree shape (F1), so guard on the tree's own filter state.
    if (this.tree?.isFilterActive()) return
    this.options?.callbacks.onExpandedChange?.(ids)
  }

  /**
   * Expansion set to seed a reload with. While a filter is active this is
   * the pre-filter snapshot taken at filter entry — NOT the current tree,
   * whose auto-expanded ancestors would otherwise be baked into the new
   * nodes unmarked, and the library could no longer collapse them on clear.
   * The filter re-applied after load() re-expands what it needs.
   */
  private expandedForReload(): ReadonlySet<string> {
    if (this.filterText !== '' && this.preFilterExpanded !== null) {
      return this.preFilterExpanded
    }
    return this.collectExpanded()
  }

  private asNode(value: unknown): WbNodeLike | null {
    return (value ?? null) as WbNodeLike | null
  }

  private createInstance(element: HTMLElement, options: PageTreeHostOptions): Wunderbaum {
    // Constructor options are structurally typed against the bundled public
    // d.ts; this local shape keeps the RTWiki-specific callbacks honest
    // without importing the package's internal types.
    const tree = new Wunderbaum({
      element: element as HTMLDivElement,
      id: 'rtwiki-page-tree',
      debugLevel: 0,
      header: null,
      rowHeightPx: rowHeightPxForDensity(this.density),
      quicksearch: true,
      selectMode: 'multi',
      checkbox: false,
      autoCollapse: false,
      minExpandLevel: 0,
      // The container (flex parent) owns height; the library must not fight
      // it with its own ResizeObserver-driven sizing.
      adjustHeight: false,
      // The initial data rides the constructor so the library's own
      // load -> ready -> init pipeline produces the first viewport render.
      // A separate post-constructor load raced the constructor's async
      // empty-load in CI and left the tree visually empty.
      source: {
        children: forestToNodeData(
          buildForest(options.pages),
          new Set<string>(),
          options.untitledLabel
        ) as never
      },
      // RTWiki ships its own inline icons via the render hook; the bootstrap
      // icon font is never loaded, so expander/doc glyphs become inert
      // placeholders styled in the CSS module.
      iconMap: {
        error: 'rtw-icon-slot',
        loading: 'rtw-icon-slot',
        noData: 'rtw-icon-slot',
        expanderCollapsed: 'rtw-expander rtw-collapsed',
        expanderExpanded: 'rtw-expander rtw-expanded',
        expanderLazy: 'rtw-expander rtw-collapsed',
        checkChecked: 'rtw-icon-slot',
        checkUnchecked: 'rtw-icon-slot',
        checkUnknown: 'rtw-icon-slot',
        radioChecked: 'rtw-icon-slot',
        radioUnchecked: 'rtw-icon-slot',
        radioUnknown: 'rtw-icon-slot',
        folder: 'rtw-icon-slot',
        folderOpen: 'rtw-icon-slot',
        folderLazy: 'rtw-icon-slot',
        doc: 'rtw-icon-slot',
        colSortable: 'rtw-icon-slot',
        colSortAsc: 'rtw-icon-slot',
        colSortDesc: 'rtw-icon-slot',
        colFilter: 'rtw-icon-slot',
        colFilterActive: 'rtw-icon-slot',
        colMenu: 'rtw-icon-slot'
      } as never,
      types: {
        rich: { classes: 'rtw-type-rich' },
        html: { classes: 'rtw-type-html' },
        diagram: { classes: 'rtw-type-diagram' }
      },
      edit: {
        trigger: ['F2'],
        minlength: 1,
        maxlength: 200,
        trim: true,
        select: true,
        beforeEdit: () => true,
        apply: (e) => {
          const title = String(e.inputElem?.value ?? '').trim()
          if (title.length > 0 && title !== e.node.title) {
            this.options?.callbacks.onRenameCommit(e.node.key, title)
          }
          return undefined
        }
      },
      dnd: {
        effectAllowed: 'move',
        dropEffectDefault: 'move',
        guessDropEffect: false,
        preventRecursion: true,
        preventVoidMoves: true,
        scroll: true,
        dragStart: (e) => {
          // Positional drag assumes manual order (plan Phase 12): while the
          // source page's branch is sorted by anything else, refuse the drag
          // rather than letting drop math write a meaningless position.
          // Phase 13 indent/outdent must honour this same guard. The
          // dragStart payload carries the source as `node` (DragEventType).
          const dragEvent = e as unknown as {
            node?: { key?: unknown }
            sourceNode?: { key?: unknown }
          }
          const sourceKey = dragEvent.node?.key ?? dragEvent.sourceNode?.key
          if (typeof sourceKey === 'string' && sourceKey.length > 0) {
            const parentId = this.parentIdOf(sourceKey)
            if (parentId !== undefined && this.effectiveSortFor(parentId) !== 'manual') {
              return false
            }
          }
          // Multi-page drag (sidebar-tree Phase 9): `dnd.multiSource` is
          // dead in Wunderbaum 0.15.0, so read the selection here. When the
          // dragged node is part of a multi-selection, capture the
          // ancestor-deduped selected ids in deterministic display order
          // (an ancestor move carries its subtree, so descendant moves are
          // dropped exactly like batch-delete/paste) and do NOT clear the
          // selection — the drop path clears it only after the batch move
          // commits. The drag ghost remains the single Wunderbaum node.
          this.draggedIds = null
          if (typeof sourceKey === 'string' && sourceKey.length > 0) {
            const selectedKeys = this.tree
              ? this.tree.getSelectedNodes().map((node) => node.key)
              : [...this.selectedIds]
            if (selectedKeys.length > 1 && selectedKeys.includes(sourceKey)) {
              const selected = new Set(selectedKeys)
              const ordered = flattenForestOrder(this.pagesRef).filter((id) => selected.has(id))
              const deduped = dedupeAncestorIds(this.pagesRef, ordered)
              // The Phase 12 guard extends to the whole set: every dragged
              // page's branch must be manual, or the drag is refused.
              for (const id of deduped) {
                const branch = this.parentIdOf(id)
                if (branch !== undefined && this.effectiveSortFor(branch) !== 'manual') {
                  return false
                }
              }
              this.draggedIds = deduped
              return true
            }
          }
          // Single-node drag (Phase 1, Q3): clear any multi-selection first
          // so the drag source is unambiguous.
          this.clearSelection()
          return true
        },
        dragEnd: () => {
          // A cancelled drag (Esc, drop outside) must not leak its captured
          // set into the next gesture; the selection itself is untouched.
          this.draggedIds = null
        },
        dragEnter: (e) => {
          const sourceKey = (e as unknown as { sourceNode?: { key?: unknown } }).sourceNode?.key
          if (typeof sourceKey !== 'string' || sourceKey.length === 0) return false
          if (this.options?.isSelfOrDescendant(sourceKey, e.node.key)) {
            return false
          }
          // Multi-drag (Phase 9): the target must not be any dragged page or
          // inside any dragged subtree — the batch would refuse it wholesale
          // at drop, so offer no drop region here either.
          if (this.draggedIds !== null) {
            for (const id of this.draggedIds) {
              if (this.options?.isSelfOrDescendant(id, e.node.key)) return false
            }
          }
          // Destination-branch guard (plan Phase 12): before/after drops land
          // among the target's siblings; an "over" drop lands among the
          // target's children. Offer only the regions whose branch is in
          // manual order — positional math is meaningless anywhere else.
          const allowed: Array<'before' | 'after' | 'over'> = []
          const targetParentId = this.parentIdOf(e.node.key)
          if (targetParentId !== undefined && this.effectiveSortFor(targetParentId) === 'manual') {
            allowed.push('before', 'after')
          }
          if (this.effectiveSortFor(e.node.key) === 'manual') allowed.push('over')
          return allowed.length > 0 ? allowed : false
        },
        drop: (e) => {
          const region = (e as unknown as { region?: unknown }).region
          if (region !== 'before' && region !== 'after' && region !== 'over') return
          const sourceKey = (e as unknown as { sourceNode?: { key?: unknown } }).sourceNode?.key
          if (typeof sourceKey !== 'string' || sourceKey.length === 0) return
          if (!this.pagesRef.some((page) => page.id === sourceKey)) return
          const targetKey = e.node.key
          // Multi-page drag (Phase 9): the captured ancestor-deduped set
          // resolves to one batch move per page. Consume the capture either
          // way — a refused drop must not leak into the next gesture.
          const captured = this.draggedIds
          this.draggedIds = null
          if (captured !== null && captured.length > 0) {
            const moves = resolveMultiDropMoves({
              draggedIds: captured,
              targetPageId: targetKey,
              region,
              pages: this.pagesRef,
              isSelfOrDescendant: (a, c) => this.options?.isSelfOrDescendant(a, c) ?? true
            })
            if (!moves) return
            // Final positional guard (Phase 12), per move: never commit a
            // move out of or into a non-manually sorted branch.
            for (const move of moves) {
              const sourceParentId = this.parentIdOf(move.pageId)
              if (
                sourceParentId !== undefined &&
                this.effectiveSortFor(sourceParentId) !== 'manual'
              ) {
                return
              }
              if (this.effectiveSortFor(move.newParentId) !== 'manual') return
            }
            const onDropMoves = this.options?.callbacks.onDropMoves
            if (onDropMoves) {
              onDropMoves(moves, sourceKey)
            } else {
              // No batch hook wired: fall back to the single move for the
              // actual drag source (not moves[0], which is merely the
              // first page in display order and may not be the row the
              // gesture started on).
              const primary = moves.find((move) => move.pageId === sourceKey) ?? moves[0]
              if (primary) this.options?.callbacks.onDropMove(primary)
            }
            return
          }
          const move = resolveDropMove({
            sourcePageId: sourceKey,
            targetPageId: targetKey,
            region,
            pages: this.pagesRef,
            isSelfOrDescendant: (a, c) => this.options?.isSelfOrDescendant(a, c) ?? true
          })
          if (move) {
            // Final positional guard (plan Phase 12): never commit a move
            // out of or into a non-manually sorted branch, whatever the
            // drag indicators allowed. Manual order re-enables drag.
            const sourceParentId = this.parentIdOf(move.pageId)
            if (
              sourceParentId !== undefined &&
              this.effectiveSortFor(sourceParentId) !== 'manual'
            ) {
              return
            }
            if (this.effectiveSortFor(move.newParentId) !== 'manual') return
            this.options?.callbacks.onDropMove(move)
          }
        }
      },
      click: (e) => {
        const node = this.asNode(e.node)
        if (!node) return undefined
        this.syncActiveDescendant(node)
        if ((e.info as { region?: string }).region === 'expander') return undefined
        const mouseEvent = e.event as MouseEvent | undefined
        const ctrlOrMeta = mouseEvent?.ctrlKey === true || mouseEvent?.metaKey === true
        const shift = mouseEvent?.shiftKey === true
        if (shift) {
          // Visible range from the anchor (or the active node); Ctrl+Shift
          // adds the range instead of replacing (Q1). Never navigates.
          const anchorKey = this.anchorKey ?? this.tree?.getActiveNode()?.key ?? node.key
          this.selectVisibleRange(anchorKey, node.key, { add: ctrlOrMeta })
          node.setFocus()
          this.syncVisibleRowAria()
          return false
        }
        if (ctrlOrMeta) {
          // Toggle without navigating; the select event syncs the host Set.
          // setFocus() status-updates the previous focus row (stripping its
          // aria-selected), so re-mirror visible rows afterwards. DOM focus
          // stays where the mousedown put it (the row), which the library's
          // F2 edit and keyboard paths resolve their node from.
          node.toggleSelected()
          this.anchorKey = node.key
          node.setFocus()
          this.syncVisibleRowAria()
          return false
        }
        // Plain click: clear any multi-selection, anchor here, open the page.
        // Returning false suppresses the library's own setFocus() in its
        // click handler, so move the focus ring here: Space resolves its
        // target from the focus node and must agree with the opened page,
        // not the last Ctrl+clicked row. setFocus() status-updates the
        // previous focus row (stripping its aria-selected), so re-mirror.
        this.clearSelection()
        this.anchorKey = node.key
        node.setFocus()
        this.syncVisibleRowAria()
        this.options?.callbacks.onOpenPage(node.key)
        return false
      },
      keydown: (e) => {
        const keyEvent = e.event as KeyboardEvent | undefined
        // While Wunderbaum's inline title editor is open, its input owns
        // Enter (commit) and Escape (discard): the edit pre-processor runs
        // only when this handler does NOT return false, so navigation must
        // yield here or renames could never commit.
        const target = keyEvent?.target as HTMLElement | null | undefined
        if (target?.closest?.('input.wb-input-edit')) return undefined
        // Chromium fires the ContextMenu key without a tracked node in the
        // keydown event payload, while Shift+F10 does.  Fall back to the
        // currently active node so both paths are equivalent.
        const node = this.asNode(e.node) ?? this.tree?.getActiveNode() ?? null
        // Keyboard context menu (ContextMenu key or Shift+F10): the library
        // tracks keyboard focus internally — DOM focus stays on the
        // container while arrows move the wb-focus ring — so the focused
        // node comes from the library event, never the event target. Never
        // selects or opens the page. Anything without a focused real page
        // row (virtual subfile, no focus) yields so the native contextmenu
        // path below applies the usual contract. Editing takes precedence
        // via the guard above.
        if (
          keyEvent?.key === 'ContextMenu' ||
          (keyEvent?.shiftKey === true && keyEvent?.key === 'F10')
        ) {
          const focused = node ?? null
          if (!focused) return undefined
          keyEvent?.preventDefault()
          const rect = this.rowElement(focused.key)?.getBoundingClientRect()
          this.suppressNextContextMenuUntil = Date.now() + 500
          const payload = {
            kind: 'page' as const,
            pageId: focused.key,
            x: rect ? rect.left + 48 : 0,
            y: rect ? rect.bottom + 2 : 0
          }
          setTimeout(() => {
            this.options?.callbacks.onContextMenu(payload)
          }, 0)
          return false
        }
        // Selection keys. They must yield while an editable surface owns the
        // keyboard (rename input, search box, any contenteditable) and during
        // IME composition, so typing is never hijacked (Q11).
        const keyTarget = keyEvent?.target as HTMLElement | null | undefined
        const inEditable =
          keyEvent?.isComposing === true ||
          keyTarget?.tagName === 'INPUT' ||
          keyTarget?.tagName === 'TEXTAREA' ||
          keyTarget?.isContentEditable === true ||
          keyTarget?.closest?.('input.wb-input-edit') != null
        if (keyEvent && !inEditable) {
          if (keyEvent.key === 'Escape') {
            // Priority (plan Phase 13): an active cut is cancelled
            // first and the selection survives that press; only a
            // further Escape (no cut active) clears the selection.
            if (this.options?.callbacks.onEscapeKey?.() === true) {
              keyEvent.preventDefault()
              return false
            }
            if (this.selectedIds.size > 0) {
              keyEvent.preventDefault()
              this.clearSelection()
              return false
            }
          }
          if ((keyEvent.ctrlKey || keyEvent.metaKey) && keyEvent.key.toLowerCase() === 'a') {
            keyEvent.preventDefault()
            this.selectAllVisible()
            return false
          }
          // Space toggles the focused node: with checkbox:false the library
          // binds Space to activation only, leaving keyboard users no
          // multi-select. On a focused <button> the host yields (no toggle),
          // but that does not preserve native button activation: returning
          // undefined lets the library's row-mode keynav run, which handles
          // Space via setActive and preventDefaults it (wunderbaum.esm.js
          // Space case :1889-1895 and the handled check :2094-2096).
          if (keyEvent.key === ' ') {
            // Resolve the Space target here, as `e.node ?? getActiveNode()`:
            // a container-focused keypress may carry no node (the library
            // focus node can be momentarily stale or absent after a plain
            // click opens a page and the editor remounts), and the active
            // page is then the node the user is looking at. The editable /
            // IME yield above and the button yield below are unchanged.
            const spaceNode = this.asNode(e.node) ?? this.asNode(this.tree?.getActiveNode()) ?? null
            if (spaceNode && keyTarget?.closest?.('button') == null) {
              keyEvent.preventDefault()
              spaceNode.toggleSelected()
              this.anchorKey = spaceNode.key
              return false
            }
          }
        }
        if (keyEvent?.key === 'Enter' && node) {
          keyEvent.preventDefault()
          this.options?.callbacks.onOpenPage(node.key)
          return false
        }
        return undefined
      },
      select: (e) => {
        // Keep the host Set authoritative and synchronous: update it here,
        // before any React notification, and emit exactly once per change.
        // Bulk operations use noEvents + syncSelectionFromTree instead, so
        // they never fan out one notification per node.
        const selectEvent = e as unknown as { node: WbNodeLike; flag: boolean }
        const node = this.asNode(selectEvent.node)
        if (!node) return
        if (selectEvent.flag === true) this.selectedIds.add(node.key)
        else this.selectedIds.delete(node.key)
        this.refreshSelectionBadges()
        this.syncVisibleRowAria()
        this.emitSelection()
      },
      // Library-internal activations (e.g. keyboard navigation) also run
      // status-only updates that skip the render hook; re-mirror ARIA.
      activate: () => {
        this.syncVisibleRowAria()
      },
      deactivate: () => {
        this.syncVisibleRowAria()
      },
      expand: (e) => {
        // Status changes do not re-run the render hook: mirror aria-expanded.
        const expandEvent = e as unknown as { node: WbNodeLike; flag: boolean }
        const row = this.rowElement(expandEvent.node.key)
        if (row && expandEvent.node.children !== null && expandEvent.node.children.length > 0) {
          row.setAttribute('aria-expanded', String(expandEvent.flag))
        }
        this.observeExpansion()
      },
      render: (e) => {
        const node = this.asNode(e.node)
        const nodeElem = e.nodeElem
        const row = nodeElem.closest('div.wb-row') as HTMLElement | null
        if (!node || !row) return
        const expandable = node.children !== null && node.children.length > 0
        row.setAttribute('role', 'treeitem')
        row.setAttribute('data-page-id', node.key)
        row.setAttribute('id', `wb-row-${node.key}`)
        row.setAttribute('aria-level', String(node.getLevel()))
        // Selection and activation are independent states (B6): aria-selected
        // follows the multi-selection (tristate: only literal true counts),
        // data-active marks the open page.
        row.setAttribute('aria-selected', String(node.isSelected() === true))
        row.setAttribute('data-active', String(node.isActive()))
        // Cut-clipboard marker (plan Phase 13): rows on the internal
        // clipboard render dimmed (page-tree.module.css). The set is
        // host state mirrored from PageTree — the render hook cannot
        // read React state.
        if (this.cutIds.has(node.key)) {
          row.setAttribute('data-cut', 'true')
        } else {
          row.removeAttribute('data-cut')
        }
        if (expandable) {
          row.setAttribute('aria-expanded', String(node.isExpanded()))
        } else {
          row.removeAttribute('aria-expanded')
        }
        const label = pageTypeLabel(nodePageType(node) ?? 'rich')
        const flagLabels = [
          ...(nodeIsTemplate(node) ? [UI_TEXT.templateBadge] : []),
          ...(nodeIsSnippet(node) ? [UI_TEXT.snippetBadge] : [])
        ]
        // Collapsed-parent count badge (selection wins over filter matches,
        // see collapsedBadge). The row aria-label carries the count phrase
        // for assistive tech; the visible pill below is aria-hidden.
        const badgeInfo = this.collapsedBadge(node)
        const badgePhrase =
          badgeInfo === null
            ? null
            : badgeInfo.kind === 'selection'
              ? UI_TEXT.selectionBadgeLabel.replace('{count}', String(badgeInfo.count))
              : UI_TEXT.filterMatchBadgeLabel.replace('{count}', String(badgeInfo.count))
        // Backlink/reference count pill (plan Phase 15): only when the
        // preference is on and the page actually has incoming links. The
        // count rides on the node data from the page list; the row
        // aria-label carries the same phrase as the pill's own label.
        const backlinkCount = this.showBacklinkCounts ? nodeBacklinkCount(node) : 0
        const backlinkPhrase =
          backlinkCount > 0
            ? UI_TEXT.backlinkCountLabel.replace('{count}', String(backlinkCount))
            : null
        row.setAttribute(
          'aria-label',
          [
            node.title,
            label,
            ...flagLabels,
            ...(badgePhrase !== null ? [badgePhrase] : []),
            ...(backlinkPhrase !== null ? [backlinkPhrase] : [])
          ].join(' ')
        )
        row.setAttribute('title', node.title)
        const titleSpan = nodeElem.querySelector('span.wb-title')
        // filterNodes(highlight) renders the match inside <mark> elements in
        // the title span; overwriting textContent here would destroy the
        // highlight, so leave highlighted markup intact.
        if (titleSpan && titleSpan.querySelector('mark') === null) {
          titleSpan.textContent = node.title
        }
        if (e.isNew) {
          const icon = document.createElement('i')
          icon.className = 'rtw-page-icon'
          icon.setAttribute('aria-hidden', 'true')
          const iconSize = 16
          const pageType = nodePageType(node) ?? 'rich'
          icon.innerHTML = renderToStaticMarkup(
            pageIdentityIconElement(pageType, nodeNoteIcon(node), iconSize)
          )
          const cssColor = noteIdentityColorVar(nodeNoteColor(node))
          if (cssColor !== undefined) icon.style.color = cssColor
          if (titleSpan) nodeElem.insertBefore(icon, titleSpan)
          // Template/snippet badges: small Tabler glyphs after the title,
          // labelled for assistive tech (the row aria-label above carries the
          // same words). Inserted after the title span so the title keeps its
          // truncation behaviour and the badge stays visible.
          const flagBadges: Array<{ Icon: typeof IconTemplate; label: string; testId: string }> = [
            ...(nodeIsTemplate(node)
              ? [
                  {
                    Icon: IconTemplate,
                    label: UI_TEXT.templateBadge,
                    testId: 'tree-template-badge'
                  }
                ]
              : []),
            ...(nodeIsSnippet(node)
              ? [{ Icon: IconScissors, label: UI_TEXT.snippetBadge, testId: 'tree-snippet-badge' }]
              : [])
          ]
          for (const flag of flagBadges) {
            const badge = document.createElement('span')
            badge.className = 'rtw-flag-badge'
            badge.setAttribute('role', 'img')
            badge.setAttribute('aria-label', flag.label)
            badge.setAttribute('title', flag.label)
            badge.setAttribute('data-testid', flag.testId)
            badge.innerHTML = renderToStaticMarkup(createElement(flag.Icon, { size: 12 }))
            if (titleSpan) titleSpan.after(badge)
          }
          // Row hover quick-create `+` (plan Phase 11): appended BEFORE the
          // `...` action so the overflow trigger stays pinned at the
          // far-right edge. Real page rows only — a virtual subfile row has
          // no page type and cannot parent a child. tabIndex -1 on both row
          // buttons: they must not add tab stops inside a virtualized row
          // (keyboard users reach the same actions via the row context menu).
          if (nodePageType(node) !== null) {
            const create = document.createElement('button')
            create.type = 'button'
            create.className = 'rtw-row-create'
            create.tabIndex = -1
            create.setAttribute(
              'aria-label',
              UI_TEXT.createChildAction.replace('{title}', node.title)
            )
            create.setAttribute('data-testid', 'tree-row-create')
            create.innerHTML = renderToStaticMarkup(createElement(IconPlus, { size: 14 }))
            create.addEventListener('click', (ev) => {
              ev.stopPropagation()
              ev.preventDefault()
              // Double-click guard: a physical double-click fires two click
              // events (Wunderbaum's dblclick handler synthesizes none), so
              // a second click on the same parent inside the guard window
              // is ignored instead of creating a second child.
              const now = Date.now()
              const last = this.lastCreateChildAt.get(node.key) ?? 0
              if (now - last < CREATE_CHILD_CLICK_GUARD_MS) return
              this.lastCreateChildAt.set(node.key, now)
              this.options?.callbacks.onCreateChild(node.key)
            })
            // Wunderbaum's dblclick handler toggles expansion; a
            // double-click on `+` must neither collapse the parent the
            // first click just expanded nor reach the row at all.
            create.addEventListener('dblclick', (ev) => {
              ev.stopPropagation()
              ev.preventDefault()
            })
            nodeElem.appendChild(create)
          }
          const action = document.createElement('button')
          action.type = 'button'
          action.className = 'rtw-row-action'
          action.tabIndex = -1
          action.setAttribute('aria-label', `Actions for ${node.key}`)
          action.setAttribute('data-testid', 'tree-row-action')
          action.addEventListener('click', (ev) => {
            ev.stopPropagation()
            ev.preventDefault()
            const rect = action.getBoundingClientRect()
            this.options?.callbacks.onContextMenu({
              kind: 'page',
              pageId: node.key,
              x: rect.left,
              y: rect.bottom + 2
            })
          })
          nodeElem.appendChild(action)
        }
        // Collapsed-parent count badge: host-owned, rendered after the
        // title — never inside the icon slot the library's iconBadge uses
        // (RTWiki hides that slot). Runs on every render, not only isNew,
        // so expansion, selection and filter changes update it in place.
        const existingBadge = nodeElem.querySelector('span.rtw-tree-badge')
        if (badgeInfo !== null && titleSpan) {
          const badgeText = String(badgeInfo.count)
          const badgeTitle = badgePhrase ?? badgeText
          const badgeTestId =
            badgeInfo.kind === 'selection' ? 'tree-selection-badge' : 'tree-filter-badge'
          if (existingBadge) {
            existingBadge.textContent = badgeText
            existingBadge.setAttribute('title', badgeTitle)
            existingBadge.setAttribute('data-badge-kind', badgeInfo.kind)
            existingBadge.setAttribute('data-testid', badgeTestId)
          } else {
            const badge = document.createElement('span')
            badge.className = 'rtw-tree-badge'
            badge.setAttribute('aria-hidden', 'true')
            badge.setAttribute('title', badgeTitle)
            badge.setAttribute('data-badge-kind', badgeInfo.kind)
            badge.setAttribute('data-testid', badgeTestId)
            badge.textContent = badgeText
            titleSpan.after(badge)
          }
        } else {
          existingBadge?.remove()
        }
        // Backlink/reference count pill (plan Phase 15): host-owned like the
        // collapsed-parent badge above — rendered after the title on every
        // render (not only isNew) so toggling the preference or a refreshed
        // count updates it in place. It sits in the row flex after the
        // title span (before the flag glyphs), so the fixed row height and
        // the title's truncation are untouched.
        const existingBacklink = nodeElem.querySelector('span.rtw-backlink-count')
        if (backlinkPhrase !== null && titleSpan) {
          if (existingBacklink) {
            existingBacklink.textContent = String(backlinkCount)
            existingBacklink.setAttribute('aria-hidden', 'true')
            existingBacklink.setAttribute('title', backlinkPhrase)
          } else {
            const pill = document.createElement('span')
            pill.className = 'rtw-backlink-count'
            // aria-hidden: the row aria-label above already announces the
            // count phrase, so the visible pill must not be announced again
            // (mirrors the collapsed-parent badge at the rtw-tree-badge span).
            pill.setAttribute('aria-hidden', 'true')
            pill.setAttribute('title', backlinkPhrase)
            pill.setAttribute('data-testid', 'tree-backlink-count')
            pill.textContent = String(backlinkCount)
            titleSpan.after(pill)
          }
        } else {
          existingBacklink?.remove()
        }
        // The disclosure control must be reachable the way every consumer of
        // the tree expects it: a labelled button-like element. Wunderbaum
        // renders an <i> placeholder; the label lives on it.
        const expander = row.querySelector('i.wb-expander')
        if (expander) {
          expander.setAttribute('aria-label', node.isExpanded() ? 'Collapse' : 'Expand')
        }
      },
      init: () => {
        this.applyActive(this.options?.activePageId ?? null, { scroll: this.followActive })
        this.observeExpansion(true)
      }
    })

    // The library's default noData text ("No data") bypasses the UI text
    // dictionary; point it at UI_TEXT.noResults so the filter empty state
    // reads the same as every other string in the app.
    tree.options.strings.noData = UI_TEXT.noResults

    // The library strips aria-multiselectable when checkbox:false, so set it
    // host-side after construction (B6). wb-no-select stops Shift+click and
    // drags from starting a native text selection (mousedown precedes click).
    const treeElement = (tree as unknown as { element?: HTMLElement }).element
    treeElement?.setAttribute('aria-multiselectable', 'true')
    treeElement?.classList.add('wb-no-select')
    // Density (plan Phase 14): expose it on the tree root so the dense CSS
    // tokens in customization.css select the inner/subfile heights. The
    // constructor already set the inline --wb-row-outer/inner-height from
    // rowHeightPx above; setDensity keeps all three in step afterwards.
    treeElement?.setAttribute('data-density', this.density)

    // One container-level context menu delegation: every row region opens
    // RTWiki's menu (never the native one); blank space opens the root menu.
    // Node resolution reads the library's own row-node back-reference so
    // the delegation works for both trusted events and dispatched ones.
    const onContextMenu = (ev: MouseEvent): void => {
      ev.preventDefault()
      // Echo of a keyboard open (ContextMenu key / Shift+F10 also fires a
      // native contextmenu event): already opened at the focused row above.
      if (Date.now() < this.suppressNextContextMenuUntil) return
      const row = (ev.target as HTMLElement | null)?.closest?.('div.wb-row') as HTMLElement | null
      const backRef = (row as (HTMLElement & { _wb_node?: { key: string } }) | null)?._wb_node
      const key = backRef?.key ?? null
      // Blank space opens the root/new-page menu.
      if (key === null) {
        options.callbacks.onContextMenu({ kind: 'root', x: ev.clientX, y: ev.clientY })
        return
      }
      // Ctrl/Cmd+right-click on a row is Quick Edit (Trilium's gesture),
      // not the menu. Blank space above still opens the root menu.
      if ((ev.ctrlKey || ev.metaKey) && options.callbacks.onQuickEditPage) {
        options.callbacks.onQuickEditPage(key)
        return
      }
      options.callbacks.onContextMenu({
        kind: 'page',
        pageId: key,
        x: ev.clientX,
        y: ev.clientY
      })
    }
    element.addEventListener('contextmenu', onContextMenu)
    this.contextMenuDismiss = () => {
      element.removeEventListener('contextmenu', onContextMenu)
      document.removeEventListener('contextmenu', suppressNativeContextMenu)
    }

    // The ContextMenu key fires a native contextmenu event ~15 ms after the
    // keydown, and Chromium does not honour preventDefault() from keydown for
    // that event.  A document-level capture listener is needed to block it
    // before the browser can show its own menu.
    const suppressNativeContextMenu = (ev: Event): void => {
      if (Date.now() < this.suppressNextContextMenuUntil) ev.preventDefault()
    }
    document.addEventListener('contextmenu', suppressNativeContextMenu, true)

    return tree
  }
}
