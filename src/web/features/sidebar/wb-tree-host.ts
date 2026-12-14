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
 *     • click on row/icon/title routes through RTWiki's navigation flow,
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
}

export interface PageTreeHostOptions {
  pages: Page[]
  activePageId: string | null
  untitledLabel: string
  callbacks: PageTreeHostCallbacks
  /** Self-or-descendant check from the controller's parent map. */
  isSelfOrDescendant: (ancestorId: string, candidateId: string) => boolean
  /**
   * Ancestor IDs to force-expand while a local sidebar filter is active. When
   * present, the host snapshots the pre-filter expansion once, unions these IDs
   * into every reload, and restores the snapshot when the filter clears
   * (undefined). `undefined` means no active filter.
   */
  filterExpandedIds?: ReadonlySet<string>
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
  setActive(flag: boolean, options?: { noEvents?: boolean; focusTree?: boolean }): unknown
  setExpanded(flag: boolean, options?: { noEvents?: boolean }): unknown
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
  /** Latest pages list, mirrored for drop resolution at event time. */
  private pagesRef: Page[] = []
  /**
   * Expansion snapshot taken when a local sidebar filter becomes active. While
   * filtering, ancestor IDs of matches are force-expanded; clearing the filter
   * restores this snapshot so the user's pre-filter tree shape returns.
   */
  private preFilterExpanded: ReadonlySet<string> | null = null

  /** Creates and mounts the instance (exactly one per element lifetime). */
  mount(element: HTMLElement, options: PageTreeHostOptions): void {
    if (this.tree) throw new Error('PageTreeHost is already mounted')
    this.element = element
    this.options = options
    this.pagesRef = options.pages
    this.tree = this.createInstance(element, options)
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
  }

  getInstance(): Wunderbaum | null {
    return this.tree
  }

  /** Reloads data while preserving expansion; re-applies active selection. */
  reload(options: PageTreeHostOptions): void {
    // Guard against React Strict Mode: destroy() may clear this.tree between
    // the check and the mutations below — use this.tree directly so we never
    // operate on a stale local snapshot.
    const tree = this.tree
    if (!tree) return
    this.options = options

    const filterActive = options.filterExpandedIds !== undefined
    const filterCleared = !filterActive && this.preFilterExpanded !== null

    // Deduplication check: if the pages array is identical to what was already
    // loaded (e.g. initial mount or redundant renders), skip the expensive
    // and destructive tree.load() pass and only update active node selection.
    // A filter-clear transition must still reload so the pre-filter expansion
    // snapshot is restored even when the page list reference is unchanged.
    //
    // Defensive: the production Sidebar path always passes a fresh array from
    // visiblePagesForTree, so this branch is currently unreachable there (F5).
    // Kept to avoid a scroll-resetting full reload for any caller that does pass
    // a stable reference while only filter expansion or active selection changes.
    if (this.pagesRef === options.pages && !filterCleared) {
      if (filterActive) {
        this.applyFilterExpansion(options.filterExpandedIds as ReadonlySet<string>)
      }
      this.applyActive(options.activePageId)
      return
    }

    this.pagesRef = options.pages
    const expanded = this.resolveExpandedForReload(options)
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
    this.applyActive(options.activePageId)
    this.observeExpansion(true)
  }

  applyActive(pageId: string | null): void {
    const tree = this.tree
    if (!tree) return
    // Guard against Strict Mode remount: tree may have been destroyed
    // between the check above and here.
    const previous = tree.getActiveNode()
    if (pageId === null) {
      previous?.setActive(false, { noEvents: true })
      this.syncRowSelected(previous, false)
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
    // Status changes do not re-run the render hook: mirror aria-selected.
    this.syncRowSelected(previous, false)
    this.syncRowSelected(target, true)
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

  /** Mirrors the active state onto the rendered row's aria-selected. */
  private syncRowSelected(node: unknown, selected: boolean): void {
    const wbNode = node as { key?: string } | null
    if (!wbNode?.key) return
    const row = this.rowElement(wbNode.key)
    row?.setAttribute('aria-selected', String(selected))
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
    // While a local filter is active, expansion is forced to reveal matches.
    // Persisting it would overwrite the user's pre-filter tree shape (F1).
    if (this.preFilterExpanded !== null) return
    this.options?.callbacks.onExpandedChange?.(ids)
  }

  /**
   * Computes the expansion set for a reload, accounting for an active local
   * sidebar filter. On filter entry, snapshots the current expansion so it can
   * be restored on clear. While active, unions forced ancestor IDs into the
   * snapshot (not the current tree, which may already contain IDs forced by an
   * earlier filter) so forced expansions do not accumulate across filter-text
   * changes. On clear, restores the snapshot.
   */
  private resolveExpandedForReload(options: PageTreeHostOptions): ReadonlySet<string> {
    const filterExpandedIds = options.filterExpandedIds
    if (filterExpandedIds !== undefined) {
      if (this.preFilterExpanded === null) {
        this.preFilterExpanded = this.collectExpanded()
      }
      const expanded = new Set(this.preFilterExpanded)
      for (const id of filterExpandedIds) expanded.add(id)
      return expanded
    }

    if (this.preFilterExpanded !== null) {
      const restored = this.preFilterExpanded
      this.preFilterExpanded = null
      return restored
    }

    return this.collectExpanded()
  }

  /**
   * Ensures filter ancestor IDs are expanded without a full data reload. Used
   * when the filter state changes but the page list reference does not.
   *
   * Reconciles against the pre-filter snapshot so forced expansions from an
   * earlier filter text do not accumulate (F3): nodes outside the snapshot and
   * outside the current filter ancestor set are collapsed.
   */
  private applyFilterExpansion(filterExpandedIds: ReadonlySet<string>): void {
    if (this.preFilterExpanded === null) {
      this.preFilterExpanded = this.collectExpanded()
    }
    const desired = new Set(this.preFilterExpanded)
    for (const id of filterExpandedIds) desired.add(id)
    const tree = this.tree
    if (!tree) return
    tree.runWithDeferredUpdate(() => {
      for (const node of tree) {
        const shouldExpand = desired.has(node.key)
        if (node.isExpanded() !== shouldExpand) {
          node.setExpanded(shouldExpand, { noEvents: true })
        }
      }
    })
    this.observeExpansion(true)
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
      selectMode: 'single',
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
        dragStart: () => true,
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
        if (keyEvent?.key === 'Enter' && node) {
          keyEvent.preventDefault()
          this.options?.callbacks.onOpenPage(node.key)
          return false
        }
        return undefined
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
        row.setAttribute('aria-selected', String(node.isActive()))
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
        if (titleSpan) {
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
