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
import { IconScissors, IconTemplate } from '@tabler/icons-react'
import {
  noteIdentityColorVar,
  pageIdentityIconElement
} from '../../components/page-identity-badge.js'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
// The library stylesheet ships the row/viewport geometry (absolute-positioned
// rows inside a relative list container); without it rows never lay out. The
// layered wrapper places it in `@layer third-party` (see theme/layers.css).
import './wunderbaum-layered.css'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { Wunderbaum } from 'wunderbaum'
import { buildForest, type DropMove, forestToNodeData, resolveDropMove } from './wb-adapter.js'

export type { DropMove } from './wb-adapter.js'

export interface PageTreeHostCallbacks {
  /** Opens a persisted page through RTWiki's controller/tab flow. */
  onOpenPage: (pageId: string) => void
  /** Commits a positional move resolved by the pure adapter. */
  onDropMove: (move: DropMove) => void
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
}

/**
 * Real-page row height in px. Must equal --rtwiki-tree-row-height
 * (customization.css): Wunderbaum needs the number for its viewport layout
 * math and cannot read it from the stylesheet, so this constant mirrors the
 * token by hand. Change both together; never change density here alone.
 *
 * `tests/browser/tree-geometry.pwspec.ts` renders a row and compares its
 * measured height against this value, so the two cannot drift apart silently -
 * a mismatch shows up as overlapping or gapped rows rather than as a clean list.
 */
const ROW_HEIGHT_PX = 32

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
  setActive(flag: boolean, options?: { noEvents?: boolean; focusTree?: boolean }): unknown
  setExpanded(flag: boolean, options?: { noEvents?: boolean }): unknown
  setFocus(flag?: boolean): void
  setSelected(flag?: boolean, options?: { noEvents?: boolean }): unknown
  toggleSelected(options?: { noEvents?: boolean }): unknown
  startEditTitle(): unknown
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

  /** Creates and mounts the instance (exactly one per element lifetime). */
  mount(element: HTMLElement, options: PageTreeHostOptions): void {
    if (this.tree) throw new Error('PageTreeHost is already mounted')
    this.element = element
    this.options = options
    this.pagesRef = options.pages
    this.filterDisplayMode = options.filterMode ?? 'hide'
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
    const selectionBefore = new Set(this.selectedIds)

    // Deduplication check: if the pages array is identical to what was already
    // loaded (e.g. initial mount or redundant renders), skip the expensive
    // and destructive tree.load() pass and only update active node selection.
    // A filter-mode change still re-applies the in-place filter (no reload).
    if (this.pagesRef === options.pages) {
      if (prevFilterDisplayMode !== this.filterDisplayMode && this.filterText !== '') {
        this.applyFilterToTree()
        this.pruneHiddenSelection()
      }
      this.applyActive(options.activePageId)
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
    this.tree.update('any' as never, { immediate: true } as never)
    // Resync the virtualizer to the pre-reload scroll position: restore
    // scrollTop (the browser clamps it to the new maximum if rows were
    // removed) and force an immediate scroll update — the same path a
    // native scroll event takes — so the rendered window matches the
    // viewport instead of the top window load() clamped us to. Position
    // is preserved (consistent with applyActive's keepScroll intent);
    // applyActive below may still scroll to an off-screen active node.
    if (this.tree !== tree) return
    if (scroller && savedScrollTop !== 0) {
      scroller.scrollTop = savedScrollTop
      this.tree.update('scroll' as never, { immediate: true } as never)
    }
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
    this.applyActive(options.activePageId)
    this.observeExpansion(true)
    const selectionChanged =
      selectionBefore.size !== this.selectedIds.size ||
      [...selectionBefore].some((id) => !this.selectedIds.has(id))
    if (selectionChanged) this.emitSelection()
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
        tree.update('scroll' as never, { immediate: true } as never)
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
      tree.update('scroll' as never, { immediate: true } as never)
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
    for (const id of [...this.selectedIds]) {
      const node = tree.findKey(id)
      if (!node?.isVisible()) {
        node?.setSelected(false, { noEvents: true })
        this.selectedIds.delete(id)
      }
    }
    if (this.anchorKey !== null) {
      const anchor = tree.findKey(this.anchorKey)
      if (!anchor?.isVisible()) this.anchorKey = null
    }
  }

  applyActive(pageId: string | null): void {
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
    // setActive() always calls makeVisible() -> scrollTo(), which re-pins the
    // node to the viewport edge (a below-fold node is pinned to the BOTTOM).
    // When the target already overlaps the visible viewport (e.g. the user
    // clicked a row they can see, even one straddling the bottom edge) that
    // scroll makes the whole list jump, which is disorienting. Preserve the
    // scroll position in that case; only let it scroll when the node is fully
    // outside the viewport so an off-screen selection still becomes reachable.
    const scroller = (tree as unknown as { element?: HTMLElement }).element
    const rowEl = this.rowElement(target.key)
    let keepScroll = false
    if (scroller && rowEl) {
      const r = rowEl.getBoundingClientRect()
      const s = scroller.getBoundingClientRect()
      keepScroll = r.bottom > s.top && r.top < s.bottom
    }
    const savedScroll = scroller?.scrollTop ?? 0
    const activation = target.setActive(true, { noEvents: true })
    if (keepScroll && scroller) {
      // Wunderbaum's makeVisible() promise can hang: its scrollIntoView()
      // returns undefined, so the chained `.then(resolve)` throws and the
      // activation promise never settles. We therefore cannot rely on it to
      // know when the scroll was applied. Instead, pin the scroll position
      // back across the next few frames — the offending scrollIntoView() sets
      // scrollTop synchronously within a microtask, so a rAF restore lands
      // after it and cancels the jump. (The promise fallback is best-effort.)
      const restore = () => {
        if (scroller.scrollTop !== savedScroll) scroller.scrollTop = savedScroll
      }
      let frames = 0
      const tick = () => {
        restore()
        if (++frames < 5) requestAnimationFrame(tick)
      }
      requestAnimationFrame(tick)
      Promise.resolve(activation)
        .finally(restore)
        .catch(() => {})
    }
    // setActive's status update skips the render hook (and strips
    // aria-selected), so mirror both attributes onto visible rows here.
    // Selection and activation stay independent (B6).
    this.syncVisibleRowAria()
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
    this.syncVisibleRowAria()
    this.emitSelection()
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
    this.syncVisibleRowAria()
    if (changed) this.emitSelection()
  }

  /** Notifies React of the current selection (single emit per change). */
  private emitSelection(): void {
    this.options?.callbacks.onSelectionChange?.([...this.selectedIds])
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
      rowHeightPx: ROW_HEIGHT_PX,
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
        dragStart: () => {
          // Phase 1 drags only the dragged node (Q3): clear any multi-selection
          // first so the drag source is unambiguous.
          this.clearSelection()
          return true
        },
        dragEnter: (e) => {
          const sourceKey = (e as unknown as { sourceNode?: { key?: unknown } }).sourceNode?.key
          if (typeof sourceKey !== 'string' || sourceKey.length === 0) return false
          if (this.options?.isSelfOrDescendant(sourceKey, e.node.key)) {
            return false
          }
          return ['before', 'after', 'over']
        },
        drop: (e) => {
          const region = (e as unknown as { region?: unknown }).region
          if (region !== 'before' && region !== 'after' && region !== 'over') return
          const sourceKey = (e as unknown as { sourceNode?: { key?: unknown } }).sourceNode?.key
          if (typeof sourceKey !== 'string' || sourceKey.length === 0) return
          if (!this.pagesRef.some((page) => page.id === sourceKey)) return
          const targetKey = e.node.key
          const move = resolveDropMove({
            sourcePageId: sourceKey,
            targetPageId: targetKey,
            region,
            pages: this.pagesRef,
            isSelfOrDescendant: (a, c) => this.options?.isSelfOrDescendant(a, c) ?? true
          })
          if (move) this.options?.callbacks.onDropMove(move)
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
          if (keyEvent.key === 'Escape' && this.selectedIds.size > 0) {
            keyEvent.preventDefault()
            this.clearSelection()
            return false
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
        row.setAttribute(
          'aria-label',
          flagLabels.length > 0
            ? `${node.title} ${label} ${flagLabels.join(' ')}`
            : `${node.title} ${label}`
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
          const action = document.createElement('button')
          action.type = 'button'
          action.className = 'rtw-row-action'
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
        // The disclosure control must be reachable the way every consumer of
        // the tree expects it: a labelled button-like element. Wunderbaum
        // renders an <i> placeholder; the label lives on it.
        const expander = row.querySelector('i.wb-expander')
        if (expander) {
          expander.setAttribute('aria-label', node.isExpanded() ? 'Collapse' : 'Expand')
        }
      },
      init: () => {
        this.applyActive(this.options?.activePageId ?? null)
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
