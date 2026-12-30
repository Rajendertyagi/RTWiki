import { UnstyledButton } from '@mantine/core'
import type { BatchMovePageInput, PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import { forwardRef, useCallback, useEffect, useImperativeHandle, useRef, useState } from 'react'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
import { debugLog } from '../../diagnostics/debug-log.js'
import { arrangeOptimisticMove } from '../../hooks/use-pages-controller.js'
import { RTWIKI_SCROLL } from '../../theme/registry.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'
import type { TreeDensity, TreeSort } from '../workspace/layout-preferences.js'
import classes from './page-tree.module.css'
import { isMoveToAction, TreeContextMenu } from './tree-context-menu.js'
import {
  buildDescendantChecker,
  dedupeAncestorIds,
  effectiveTreeSort,
  flattenForestOrder,
  resolveIndentMove,
  resolveOutdentMove,
  TREE_SORT_KEYS
} from './wb-adapter.js'
import { type DropMove, PageTreeHost, type PageTreeHostCallbacks } from './wb-tree-host.js'

export interface MoveTarget {
  id: string
  label: string
}

export interface PageTreeControllerHooks {
  onRename: (id: string, title: string, expectedVersion?: number) => Promise<boolean>
  onDuplicate: (id: string) => void
  /** Toggles template marking (context menu check-state item). */
  onToggleTemplate?: (id: string, next: boolean, expectedVersion?: number) => void
  /** Toggles snippet marking (context menu check-state item). */
  onToggleSnippet?: (id: string, next: boolean, expectedVersion?: number) => void
  onDelete: (id: string) => void
  /** Bulk soft-delete for a multi-selection (selection bar / context menu). */
  onDeleteMany?: (ids: string[]) => void
  onCreateChild: (parentId: string) => void
  onCreateChildHtml?: (parentId: string) => void
  /** Creates a child of any type (Diagram / Mind Map entry points). */
  onCreateChildOfType?: (parentId: string, pageType: PageType) => void
  /** Creates a sibling of `pageId` of any type, placed directly after it. */
  onCreateAfterOfType?: (pageId: string, pageType: PageType) => void
  onMoveTo: (id: string, newParentId: string | null) => Promise<boolean>
  onMoveRelative: (id: string, delta: number) => Promise<boolean>
  /** Positional move used by drag-and-drop (optimistic + rollback). */
  onDropMove: (id: string, newParentId: string | null, newPosition: number) => Promise<boolean>
  /**
   * Batch positional move for a multi-page drag (sidebar-tree Phase 9):
   * one atomic `POST /api/pages/batch-move`, one refresh, no optimistic
   * update. Absent hosts fall back to the single primary move.
   */
  onDropMoves?: (moves: BatchMovePageInput[]) => Promise<boolean>
  /**
   * Authoritative page-list refetch (plan Phase 13): sequential
   * keyboard moves refetch once on the first failure, and paste
   * refetches once after moving, so partial operations reconcile
   * from server truth.
   */
  onRefreshPages?: () => void
  /** Opens the OS file picker for a Markdown import (root context menu). */
  onRequestImport?: () => void
  /** Exports the given page (page context menu). */
  onExportPage?: (pageId: string) => void
  /** Opens the Quick Edit popup for a page (context menu / Ctrl+right-click). */
  onQuickEdit?: (id: string) => void
}

interface PageTreeProps {
  pages: PageSummary[]
  activePageId: string | null
  onOpen: (id: string) => void
  hooks: PageTreeControllerHooks

  /** Creates a new ROOT page from the tree's empty-space context menu. */
  onCreateRoot?: (pageType: PageType) => void
  /** Session-restoration seed for the expansion set. */
  seedExpandedIds?: ReadonlySet<string>
  /** Expansion observation for session persistence. */
  onExpandedChange?: (ids: ReadonlySet<string>) => void
  /**
   * Local sidebar filter text. Applied in place by the host
   * (`tree.filterNodes`) — it never triggers a data reload and the `pages`
   * prop always carries the full, unfiltered collection.
   */
  filter?: string
  /** Native filter display mode forwarded to the host (default 'hide'). */
  filterMode?: 'hide' | 'dim'
  /** True while a page mutation is in flight; disables the selection bar. */
  busy?: boolean
  /**
   * Follow Active Page (plan Phase 10): when true (default), navigating to
   * a page scrolls/expands the tree to reveal it; when false, navigation
   * only restyles the active row and the tree stays put. The toggle UI
   * lives in the sidebar header; this component only consumes the value.
   */
  followActive?: boolean
  /**
   * Global display sort (plan Phase 12), persisted by the layout-preferences
   * owner (App → Sidebar → PageTree). Display-only: it never rewrites the
   * server `position` order. Per-branch overrides are session-only state
   * owned by this component (Q14).
   */
  treeSort?: TreeSort
  /**
   * Row density (plan Phase 14), persisted by the layout-preferences
   * owner (App → Sidebar → PageTree). Applied live by the host
   * (`setDensity`) — expansion, selection and the active page survive
   * the switch; also rendered as `data-density` on the tree container
   * so the dense CSS tokens apply.
   */
  treeDensity?: TreeDensity
  /**
   * Backlink/reference count pill (plan Phase 15), persisted by the
   * layout-preferences owner (App → Sidebar → PageTree). Default off
   * (Q16). Applied live by the host (`setShowBacklinkCounts`) — a row
   * re-render, never a data reload.
   */
  showBacklinkCounts?: boolean
}

type ContextMenuState =
  | { kind: 'root'; x: number; y: number }
  | {
      kind: 'page'
      pageId: string
      /**
       * Ids the menu's delete action targets, snapshotted when the menu
       * opened: every selected id when the right-clicked row is selected,
       * else just that row. `pageId` stays the first id for the
       * single-target actions (rename/duplicate/move/export/templates).
       */
      pageIds: string[]
      x: number
      y: number
    }

/** Imperative helpers the composition root drives through the ref. */
export interface PageTreeImperative {
  expandPage: (pageId: string) => void
  restoreFocus: (preferredId: string | null) => void
  /** Snapshot of the host's authoritative multi-selection ids. */
  getSelectedIds: () => string[]
  /** Clears the multi-selection (host Set + React mirror). */
  clearSelection: () => void
  /** Reveals a page (expands ancestors + scrolls + focuses it). */
  locatePage: (pageId: string) => void
  /** Collapses all branches, keeping the active page's chain expanded. */
  collapseAll: () => void
}

/**
 * Wunderbaum-backed page tree.
 *
 * The component owns only the host-instance lifecycle and the context-menu
 * presentation; all state (pages, selection, expansion persistence) stays
 * with RTWiki's controller, and interactions flow back through callbacks:
 *
 * - Blank tree space right-click opens the root/new-page menu (documented
 *   behaviour); any row region opens the per-page menu. The native browser
 *   menu is suppressed for the whole tree surface.
 * - The row action buttons (hover/focus) open the same per-page menu (`...`)
 *   or create a child page (`+`); neither opens the page (stopPropagation in
 *   the host render hook).
 * - Row click / Enter opens pages through the controller's normal flow;
 *   the disclosure control only expands/collapses.
 * - Virtual HTML/CSS/JS rows open their source workspace and offer no
 *   lifecycle actions and no drop destinations.
 */
export const PageTree = forwardRef<PageTreeImperative, PageTreeProps>(function PageTree(
  {
    pages,
    activePageId,
    onOpen,
    hooks,
    onCreateRoot,
    seedExpandedIds,
    onExpandedChange,
    filter,
    filterMode,
    busy,
    followActive,
    treeSort,
    treeDensity,
    showBacklinkCounts
  },
  ref
): JSX.Element {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const hostRef = useRef<PageTreeHost | null>(null)
  const imperativeRef = useRef<PageTreeImperative>({
    expandPage: () => undefined,
    restoreFocus: () => undefined,
    getSelectedIds: () => [],
    clearSelection: () => undefined,
    locatePage: () => undefined,
    collapseAll: () => undefined
  })

  // Expose the imperative handle to the composition root (the sidebar
  // header's Locate / Collapse All controls). No deps array: the handle
  // object is replaced on mount/unmount, so re-publish it every render.
  useImperativeHandle(ref, () => imperativeRef.current)

  // Mirrored multi-selection. The host's synchronous Set is authoritative;
  // this mirror exists for React consumers (selection bar, dialogs) and is
  // updated once per host change via onSelectionChange.
  const [selectedIds, setSelectedIds] = useState<ReadonlySet<string>>(() => new Set())

  // Internal cut clipboard (plan Phase 13): never the OS clipboard, so
  // note titles never leave the app. `mode: 'cut'` is the only mode —
  // there is no copy/duplicate gesture. The ref mirror lets the
  // mount-scoped host callbacks (Escape priority) and the reload
  // options read the latest clipboard without re-creating them.
  const [clipboard, setClipboard] = useState<{ ids: string[]; mode: 'cut' } | null>(null)
  const clipboardRef = useRef<{ ids: string[]; mode: 'cut' } | null>(null)
  clipboardRef.current = clipboard

  // Per-branch display-sort overrides (plan Phase 12, Q14: session-only,
  // never persisted). Keyed by parent page id; the effective sort for a
  // branch is override ?? global. Stale entries for deleted pages are
  // harmless — the host skips ids with no node.
  const [branchSorts, setBranchSorts] = useState<ReadonlyMap<string, TreeSort>>(() => new Map())

  // Context menu state (portalled menu rendered by TreeContextMenu).
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null)
  const [editSignals, setEditSignals] = useState<Record<string, number>>({})
  const contextMenuRequestRef = useRef<(payload: ContextMenuState) => void>(() => {})
  const renameSignalRef = useRef<(pageId: string) => void>(() => {})

  contextMenuRequestRef.current = (payload) => {
    setContextMenu(payload)
  }
  renameSignalRef.current = (pageId) => {
    setEditSignals((prev) => ({ ...prev, [pageId]: (prev[pageId] ?? 0) + 1 }))
  }

  // Callback mirrors so mount-scoped effects always invoke latest closures.
  const callbacksRef = useRef({
    pages,
    activePageId,
    onOpen,
    hooks,
    onCreateRoot,
    onExpandedChange,
    treeSort,
    branchSorts,
    treeDensity,
    showBacklinkCounts,
    followActive
  })
  callbacksRef.current = {
    pages,
    activePageId,
    onOpen,
    hooks,
    onCreateRoot,
    onExpandedChange,
    treeSort,
    branchSorts,
    treeDensity,
    showBacklinkCounts,
    followActive
  }
  const filterModeRef = useRef<'hide' | 'dim' | undefined>(filterMode)
  filterModeRef.current = filterMode

  // Builds the host callback bundle from the always-latest refs. Shared by the
  // mount and reload paths so the two never drift. Memoized with empty deps:
  // it reads only stable refs and imported helpers, so its identity never
  // changes and the reload effect below does not re-run on every render.
  const makeHostCallbacks = useCallback(
    (): PageTreeHostCallbacks => ({
      onOpenPage: (pageId) => {
        debugLog('ui', 'ui_tree_row_open', { pageId })
        callbacksRef.current.onOpen(pageId)
      },

      onCreateChild: (pageId) => {
        // Expand first (mirroring the context-menu child path below) so the
        // new child appears under its parent; the host's click guard stops
        // a double-click on `+` from creating twice.
        hostRef.current?.expandPage(pageId)
        callbacksRef.current.hooks.onCreateChild(pageId)
      },
      onDropMove: (move: DropMove) => {
        debugLog('ui', 'ui_drag_drop', {
          pageId: move.pageId,
          targetId: move.newParentId ?? undefined,
          code: move.newPosition === null ? 'append' : String(move.newPosition)
        })
        // Fire-and-forget from the drop gesture: the controller's
        // optimistic update + rollback already covers failure here.
        void callbacksRef.current.hooks.onDropMove(
          move.pageId,
          move.newParentId,
          move.newPosition ?? Number.MAX_SAFE_INTEGER
        )
      },
      onDropMoves: (moves: DropMove[], sourcePageId?: string) => {
        debugLog('ui', 'ui_drag_drop', {
          pageId: moves[0]?.pageId,
          targetId: moves[0]?.newParentId ?? undefined,
          code: `batch:${moves.length}`
        })
        const batch = moves.map((move) => ({
          id: move.pageId,
          newParentId: move.newParentId,
          newPosition: move.newPosition ?? Number.MAX_SAFE_INTEGER
        }))
        const hook = callbacksRef.current.hooks.onDropMoves
        if (!hook) {
          // No batch hook wired: keep the legacy single-move behaviour,
          // but for the actual drag source (the row the gesture started
          // on), not batch[0] — the first move in display order.
          const primary =
            (sourcePageId !== undefined
              ? batch.find((move) => move.id === sourcePageId)
              : undefined) ?? batch[0]
          if (primary) {
            void callbacksRef.current.hooks.onDropMove(
              primary.id,
              primary.newParentId,
              primary.newPosition
            )
          }
          return
        }
        // The controller awaits the atomic batch move and refreshes once;
        // the selection clears only on success (a failure keeps it for a
        // retry, mirroring bulk Trash). The active page is never touched.
        void hook(batch).then((ok) => {
          if (ok) hostRef.current?.clearSelection()
        })
      },
      onEscapeKey: () => {
        // Escape priority (plan Phase 13): cancel an active cut
        // first; the host only clears the selection on a later press.
        if (clipboardRef.current !== null) {
          setClipboard(null)
          return true
        }
        return false
      },
      onContextMenu: (payload) => {
        if (payload.kind === 'root') {
          contextMenuRequestRef.current(payload)
          return
        }
        // Snapshot the delete targets now, while the menu opens: a selected
        // row targets the whole selection, an unselected row only itself
        // (selection unchanged). Read from the host's authoritative Set so
        // the snapshot cannot lag the React mirror by a render.
        const selected = hostRef.current?.getSelectedIds() ?? []
        const pageIds = selected.includes(payload.pageId) ? selected : [payload.pageId]
        contextMenuRequestRef.current({ ...payload, pageIds })
      },
      onQuickEditPage: (pageId) => {
        debugLog('ui', 'ui_context_menu_action', { pageId, code: 'quickEdit' })
        callbacksRef.current.hooks.onQuickEdit?.(pageId)
      },
      onRenameCommit: (pageId, title, expectedVersion) => {
        void callbacksRef.current.hooks.onRename(pageId, title, expectedVersion)
      },
      onExpandedChange: (ids) => callbacksRef.current.onExpandedChange?.(ids),
      onSelectionChange: (ids) => {
        setSelectedIds(new Set(ids))
      }
    }),
    []
  )

  const isSelfOrDescendantRef = useRef<(a: string, c: string) => boolean>(() => false)
  isSelfOrDescendantRef.current = buildDescendantChecker(pages)

  // Mount exactly one host instance (strict-mode safe); data flows through
  // the reload effect below.
  useEffect(() => {
    const element = containerRef.current
    if (!element) return
    const host = new PageTreeHost()
    hostRef.current = host
    isSelfOrDescendantRef.current = buildDescendantChecker(callbacksRef.current.pages)

    host.mount(element, {
      pages: callbacksRef.current.pages,
      activePageId: callbacksRef.current.activePageId,
      untitledLabel: UI_TEXT.untitledPage,
      isSelfOrDescendant: (a, c) => isSelfOrDescendantRef.current(a, c),
      callbacks: makeHostCallbacks(),
      filterMode: filterModeRef.current,
      treeSort: callbacksRef.current.treeSort,
      branchSorts: callbacksRef.current.branchSorts,
      treeDensity: callbacksRef.current.treeDensity,
      showBacklinkCounts: callbacksRef.current.showBacklinkCounts,
      followActive: callbacksRef.current.followActive,
      cutIds: clipboardRef.current?.ids ?? []
    })

    imperativeRef.current = {
      expandPage: (pageId) => host.expandPage(pageId),
      restoreFocus: (preferredId) => host.restoreFocus(preferredId),
      getSelectedIds: () => host.getSelectedIds(),
      clearSelection: () => host.clearSelection(),
      locatePage: (pageId) => host.locatePage(pageId),
      collapseAll: () => host.collapseAll()
    }

    return () => {
      host.destroy()
      hostRef.current = null
      imperativeRef.current = {
        expandPage: () => undefined,
        restoreFocus: () => undefined,
        getSelectedIds: () => [],
        clearSelection: () => undefined,
        locatePage: () => undefined,
        collapseAll: () => undefined
      }
    }
  }, [makeHostCallbacks])

  // Mirror clipboard changes into the host so its render hook can mark
  // cut rows (plan Phase 13). Declared after the mount effect so the
  // host exists by the time this first runs.
  useEffect(() => {
    hostRef.current?.setCutIds(clipboard?.ids ?? [])
  }, [clipboard])

  // Reload data in place when the page collection (or the filter display
  // mode) changes. A full Wunderbaum reload discards and rebuilds every row,
  // which resets the viewport scroll position; running it on every selection
  // change was the cause of the tree "jumping" when a row in the lower half
  // was clicked. Callbacks are read through callbacksRef (always latest) so
  // identity churn in the inline props (onOpen/hooks are recreated every App
  // render) cannot retrigger a reload — that thrash once blanked the tree.
  // activePageId is read at reload time but intentionally omitted from the deps:
  // selection is applied separately (applyActive effect) so clicking a row never
  // triggers a full reload. Adding it here would reintroduce the scroll jump.
  // The filter TEXT is deliberately not a dep: it is applied in place by the
  // setFilter effect below, never by reloading the data.
  // biome-ignore lint/correctness/useExhaustiveDependencies: selection applied via the separate applyActive effect to avoid resetting tree scroll on click
  useEffect(() => {
    const host = hostRef.current
    if (!host) return
    isSelfOrDescendantRef.current = buildDescendantChecker(pages)
    // A refetch prunes the cut clipboard to ids that still exist in the
    // fresh list (plan Phase 13 audit): an armed id that vanished
    // server-side (trashed or permanently deleted elsewhere) is dropped
    // rather than pasted from stale truth, while ids that still exist
    // stay armed. Keeping survivors is what lets a failed paste retry:
    // the batch/single move hooks refetch on failure to reconcile, and
    // blankly clearing here would disarm the cut the paste deliberately
    // kept armed for a retry. Paste re-derives hierarchy, ancestor
    // dedupe and descendant refusal from the current pages at paste
    // time, so a survivor that moved server-side is still pasted from
    // fresh truth. Paste captures its id list locally before moving, so
    // pruning here cannot truncate an in-flight paste — it only disarms
    // ids that no longer exist for the next one.
    const currentClip = clipboardRef.current
    const survivingClipIds =
      currentClip === null
        ? []
        : currentClip.ids.filter((id) => pages.some((page) => page.id === id))
    if (currentClip !== null && survivingClipIds.length !== currentClip.ids.length) {
      setClipboard(survivingClipIds.length > 0 ? { ids: survivingClipIds, mode: 'cut' } : null)
    }
    host.reload({
      pages,
      activePageId,
      untitledLabel: UI_TEXT.untitledPage,
      isSelfOrDescendant: (a, c) => isSelfOrDescendantRef.current(a, c),
      callbacks: makeHostCallbacks(),
      filterMode,
      treeSort: treeSort ?? 'manual',
      branchSorts,
      treeDensity,
      showBacklinkCounts,
      followActive: callbacksRef.current.followActive,
      // The pruned survivors, not a blanket empty set: the reload rebuilds
      // every row through the render hook, which reads this set, so passing
      // [] would strip the cut markers from a clipboard that stays armed.
      cutIds: survivingClipIds
    })
  }, [pages, makeHostCallbacks, filterMode])

  // Apply display-sort changes in place (no reload): the host reorders via
  // Wunderbaum's native sort, preserving expansion, scroll, selection and
  // the active page. Declared after the reload effect so a combined
  // pages+sort change reloads first (the reload itself also re-applies the
  // sort from its options), then this effect re-applies the latest config.
  useEffect(() => {
    hostRef.current?.setTreeSort(treeSort ?? 'manual', branchSorts)
  }, [treeSort, branchSorts])

  // Apply density changes live (no reload): the host mutates rowHeightPx
  // and the inline --wb-row-* vars, then re-renders the virtual window —
  // expansion, selection, focus and the active page survive (plan
  // Phase 14). Declared after the reload effect so a combined
  // pages+density change reloads first (the reload itself also applies
  // the density from its options), then this effect re-applies the
  // latest value (a no-op when the reload already applied it).
  useEffect(() => {
    hostRef.current?.setDensity(treeDensity ?? 'relaxed')
  }, [treeDensity])

  // Apply backlink-pill visibility live (no reload): the host re-renders
  // the virtual window so pills appear/disappear in place — expansion,
  // selection, focus and scroll survive (plan Phase 15). Declared after
  // the reload effect so a combined pages+toggle change reloads first
  // (the reload itself also applies the toggle from its options), then
  // this effect re-applies the latest value (a no-op when already applied).
  useEffect(() => {
    hostRef.current?.setShowBacklinkCounts(showBacklinkCounts ?? false)
  }, [showBacklinkCounts])

  // Apply filter text changes in place (no reload): the host clears the
  // selection and calls tree.filterNodes. Declared after the reload effect
  // so a combined pages+filter change reloads first, then filters the
  // fresh tree (the reload itself also re-applies the previous text, B2).
  // A filter change also disarms the cut clipboard (plan Phase 13 audit):
  // cut rows may be filter-hidden, and pasting from a stale armed set
  // under a new filter would move pages the user can no longer see.
  useEffect(() => {
    if (clipboardRef.current !== null) setClipboard(null)
    hostRef.current?.setFilter(filter ?? '')
  }, [filter])

  // Apply selection changes WITHOUT reloading data. host.applyActive() keeps
  // the scroll position when the target row is already visible, so clicking a
  // row never moves the viewport. With Follow Active off (plan Phase 10) the
  // host applies only the active styling — no scroll, no ancestor expansion —
  // and Locate remains the explicit way to reveal the page. This effect
  // intentionally depends only on activePageId (and the follow toggle); the
  // reload above already re-applies selection when the data itself changes.
  useEffect(() => {
    const host = hostRef.current
    if (!host) return
    host.applyActive(activePageId, { scroll: followActive ?? true })
  }, [activePageId, followActive])

  // Apply the session-expansion seed once per distinct identity.
  const seedRef = useRef<ReadonlySet<string> | null>(null)
  useEffect(() => {
    if (!seedExpandedIds || seedExpandedIds === seedRef.current) return
    seedRef.current = seedExpandedIds
    hostRef.current?.applySeed(seedExpandedIds)
  }, [seedExpandedIds])

  const moveTargets = buildMoveTargets(pages)
  const closeContextMenu = (): void => setContextMenu(null)

  const menuPage =
    contextMenu?.kind === 'page' ? pages.find((p) => p.id === contextMenu.pageId) : undefined
  const menuPageType = menuPage?.pageType ?? null

  // ---------------------------------------------------------------------
  // Keyboard hierarchy + internal cut/paste (plan Phase 13)
  // ---------------------------------------------------------------------

  /**
   * Ids a keyboard hierarchy/cut operation acts on, in tree display
   * order: the whole multi-selection when one exists (read from the
   * host's authoritative Set, not the React mirror, so a just-made
   * selection cannot lag a render), else the active page alone.
   */
  const hierarchyTargetIds = (): string[] => {
    const displayOrder = flattenForestOrder(pages)
    const selected = new Set(hostRef.current?.getSelectedIds() ?? [...selectedIds])
    const fromSelection = displayOrder.filter((id) => selected.has(id))
    if (fromSelection.length > 0) return fromSelection
    return activePageId !== null ? [activePageId] : []
  }

  /**
   * Phase 12 sort guard for a positional move: both the source branch
   * and the destination branch must be in manual order, because the
   * position math assumes it. Refusal is silent (Q15).
   */
  const isManualMove = (move: DropMove, working: PageSummary[]): boolean => {
    const source = working.find((p) => p.id === move.pageId)
    if (!source) return false
    const global = treeSort ?? 'manual'
    if (effectiveTreeSort(source.parentId ?? null, global, branchSorts) !== 'manual') {
      return false
    }
    return effectiveTreeSort(move.newParentId, global, branchSorts) === 'manual'
  }

  /**
   * Ctrl+ArrowRight (indent) / Ctrl+ArrowLeft (outdent) over the whole
   * selection (or the active page). Outdent processes top-down,
   * indent bottom-up; each step's target is recomputed from a working
   * copy that mirrors every successful move, and the first failure
   * stops the sequence and refetches once. No previous sibling /
   * already root, and any non-manual relevant branch, are silent
   * no-ops (Q15 / Phase 12 guard) checked before anything moves.
   * Afterwards the selection is cleared and the active page kept
   * (navigation is never touched).
   */
  const applyHierarchyMove = async (direction: 'indent' | 'outdent'): Promise<void> => {
    const targets = hierarchyTargetIds()
    if (targets.length === 0) return
    // Indent under an active filter chooses its previous sibling from
    // the FILTER-VISIBLE order (plan Phase 13 audit), not the full
    // manual list: a filter-hidden sibling must never become the new
    // parent. With no filter text the full manual list governs.
    const indentVisibleIds =
      direction === 'indent' && (filter ?? '').trim() !== ''
        ? new Set(hostRef.current?.getVisibleIds() ?? [])
        : undefined
    // Pre-check on the snapshot: a guarded target refuses the whole
    // operation before any page has moved.
    for (const id of targets) {
      const move =
        direction === 'indent'
          ? resolveIndentMove(pages, id, indentVisibleIds)
          : resolveOutdentMove(pages, id)
      if (move && !isManualMove(move, pages)) return
    }
    const ordered = direction === 'indent' ? [...targets].reverse() : targets
    let working = pages
    let attempted = false
    let failed = false
    // Outdent slots already taken after each anchor parent, so a
    // top-down multi-outdent preserves sibling order instead of
    // reversing it (see resolveOutdentMove).
    const outdentOffsets = new Map<string, number>()
    for (const id of ordered) {
      const source = working.find((p) => p.id === id)
      if (!source) continue
      let move: DropMove | null
      if (direction === 'indent') {
        move = resolveIndentMove(working, id, indentVisibleIds)
      } else {
        const anchorKey = source.parentId ?? ''
        const offset = outdentOffsets.get(anchorKey) ?? 0
        move = resolveOutdentMove(working, id, offset)
        if (move) outdentOffsets.set(anchorKey, offset + 1)
      }
      if (!move) continue
      if (!isManualMove(move, working)) {
        failed = true
        break
      }
      attempted = true
      const newPosition = move.newPosition ?? Number.MAX_SAFE_INTEGER
      const ok = await hooks.onDropMove(move.pageId, move.newParentId, newPosition)
      if (!ok) {
        failed = true
        break
      }
      working = arrangeOptimisticMove(working, move.pageId, move.newParentId, newPosition)
      // Indent lands under the previous sibling: expand it if it was
      // collapsed so the moved page stays visible.
      if (direction === 'indent' && move.newParentId !== null) {
        hostRef.current?.expandPage(move.newParentId)
      }
    }
    if (failed) {
      hooks.onRefreshPages?.()
      imperativeRef.current.clearSelection()
      return
    }
    if (attempted) imperativeRef.current.clearSelection()
  }

  /** Sets (or replaces) the internal cut clipboard. Stale ids drop here. */
  const cutIdsToClipboard = (ids: string[]): void => {
    const valid = ids.filter((id) => pages.some((p) => p.id === id))
    if (valid.length === 0) return
    setClipboard({ ids: valid, mode: 'cut' })
  }

  /**
   * Pastes the cut clipboard into `destinationId` (null = root) as
   * last children, in display order. Stale ids drop, ancestor+descendant
   * pairs dedupe to the ancestor (its subtree carries the descendant),
   * and any id that would land in itself or a descendant is refused
   * per id. More than one page moves through the atomic batch-move hook
   * (all-or-nothing, one internal refetch); exactly one page uses the
   * single positional move. The clipboard and selection are cleared only
   * when the move succeeds — on failure the cut stays armed so the user
   * can retry, with the active page kept either way. When every id is
   * refused the paste is a silent no-op and the cut stays armed.
   */
  const pasteClipboard = async (destinationId: string | null): Promise<void> => {
    const clip = clipboardRef.current
    if (!clip) return
    const checker = buildDescendantChecker(pages)
    const existing = clip.ids.filter((id) => pages.some((p) => p.id === id))
    const deduped = new Set(dedupeAncestorIds(pages, existing))
    const ordered = flattenForestOrder(pages).filter((id) => deduped.has(id))
    const valid =
      destinationId === null ? ordered : ordered.filter((id) => !checker(id, destinationId))
    if (valid.length === 0) return
    if (destinationId !== null) hostRef.current?.expandPage(destinationId)
    let ok: boolean
    const onlyId = valid.length === 1 ? valid[0] : undefined
    if (onlyId !== undefined) {
      ok = await hooks.onDropMove(onlyId, destinationId, Number.MAX_SAFE_INTEGER)
      // The single positional move reconciles in place without a refetch,
      // so paste keeps its one authoritative refetch on this path.
      hooks.onRefreshPages?.()
    } else if (hooks.onDropMoves) {
      // Atomic batch move: the hook refetches exactly once internally (on
      // success and on failure), so no second refetch here.
      ok = await hooks.onDropMoves(
        valid.map((id) => ({
          id,
          newParentId: destinationId,
          newPosition: Number.MAX_SAFE_INTEGER
        }))
      )
    } else {
      // No batch hook wired: sequential single moves, stopping at the
      // first failure, then one refetch to reconcile any partial state.
      ok = true
      for (const id of valid) {
        ok = await hooks.onDropMove(id, destinationId, Number.MAX_SAFE_INTEGER)
        if (!ok) break
      }
      hooks.onRefreshPages?.()
    }
    if (!ok) return
    setClipboard(null)
    imperativeRef.current.clearSelection()
  }

  const handleMenuAction = (rawAction: string): void => {
    const menu = contextMenu
    closeContextMenu()
    if (!menu) return
    if (isMoveToAction(rawAction)) {
      // Move to… is single-page-only: disabled in the menu for a
      // multi-selection snapshot (see tree-context-menu), refused here too.
      if (menu.kind === 'page' && menu.pageIds.length <= 1) {
        const targetId = rawAction.slice('moveTo:'.length)
        debugLog('ui', 'ui_context_menu_action', { pageId: menu.pageId, code: 'moveTo' })
        void hooks.onMoveTo(menu.pageId, targetId)
      }
      return
    }
    if (rawAction === 'cut') {
      // Same targeting as Delete: the whole selection when the menu
      // opened on a selected row, else that row alone (plan Phase 13).
      if (menu.kind === 'page') cutIdsToClipboard(menu.pageIds)
      return
    }
    if (rawAction === 'paste') {
      // Menu paste lands in the page the menu opened on (root menu:
      // the root), mirroring Ctrl+V into the active page.
      void pasteClipboard(menu.kind === 'page' ? menu.pageId : null)
      return
    }
    if (rawAction.startsWith('sortChildren:')) {
      // Per-branch display-sort override (plan Phase 12, session-only): the
      // effective sort for this page's children becomes the chosen key.
      const sort = rawAction.slice('sortChildren:'.length) as TreeSort
      if (menu.kind === 'page' && TREE_SORT_KEYS.includes(sort)) {
        setBranchSorts((prev) => {
          const next = new Map(prev)
          next.set(menu.pageId, sort)
          return next
        })
      }
      return
    }
    const action = rawAction
    debugLog('ui', 'ui_context_menu_action', {
      pageId: menu.kind === 'page' ? menu.pageId : undefined,
      code: action
    })
    if (menu.kind === 'root') {
      const rootType = typeFromAction(action)
      if (rootType) onCreateRoot?.(rootType)
      if (action === 'importFile') hooks.onRequestImport?.()
      return
    }
    const id = menu.pageId
    // Belt to the menu's brace: the single-page-only items are disabled in
    // the menu for a multi-selection snapshot, so they cannot fire — refuse
    // here too rather than silently acting on the one right-clicked row
    // while Cut/Delete act on the whole selection.
    if (
      menu.pageIds.length > 1 &&
      (action === 'rename' ||
        action === 'duplicate' ||
        action === 'toggleTemplate' ||
        action === 'toggleSnippet' ||
        action === 'moveUp' ||
        action === 'moveDown' ||
        action === 'exportMarkdown')
    ) {
      return
    }
    if (action === 'open') onOpen(id)
    if (action === 'quickEdit') hooks.onQuickEdit?.(id)
    if (action.startsWith('after')) {
      const pageType = typeFromAction(action)
      if (pageType) hooks.onCreateAfterOfType?.(id, pageType)
    } else if (action.startsWith('child')) {
      const pageType = typeFromAction(action)
      if (!pageType) return
      imperativeRef.current.expandPage(id)
      if (!PAGE_TYPE_REGISTRY[pageType].supportsCreateChild) return
      if (pageType === 'rich') hooks.onCreateChild(id)
      else if (pageType === 'html') hooks.onCreateChildHtml?.(id)
      else hooks.onCreateChildOfType?.(id, pageType)
    } else if (action === 'rename') {
      renameSignalRef.current(id)
    } else if (action === 'duplicate') {
      hooks.onDuplicate(id)
    } else if (action === 'toggleTemplate') {
      const page = pages.find((p) => p.id === id)
      if (page) hooks.onToggleTemplate?.(id, !page.isTemplate, page.version)
    } else if (action === 'toggleSnippet') {
      const page = pages.find((p) => p.id === id)
      if (page) hooks.onToggleSnippet?.(id, !page.isSnippet, page.version)
    } else if (action === 'delete') {
      // Bulk when the menu opened on a selected row with a multi-selection;
      // the single path otherwise (and as the fallback when no bulk hook is
      // wired, so a delete never silently does nothing).
      const ids = menu.pageIds
      if (ids.length > 1 && hooks.onDeleteMany) {
        hooks.onDeleteMany(ids)
      } else {
        hooks.onDelete(id)
      }
      imperativeRef.current.restoreFocus(null)
    } else if (action === 'moveUp' || action === 'moveDown') {
      // Positional moves assume manual order (plan Phase 12): refuse while
      // the page's sibling branch is sorted any other way (the menu items
      // are disabled too — this is the belt to that brace). Phase 13
      // indent/outdent must honour the same guard.
      const target = pages.find((p) => p.id === id)
      const siblingSort = effectiveTreeSort(
        target?.parentId ?? null,
        treeSort ?? 'manual',
        branchSorts
      )
      if (siblingSort === 'manual') {
        void hooks.onMoveRelative(id, action === 'moveUp' ? -1 : 1)
      }
    } else if (action === 'exportMarkdown') {
      hooks.onExportPage?.(id)
    } else if (action === 'expandSubtree') {
      // Descendants only, target row only (plan Phase 10) — even when the
      // menu opened on a selected row of a multi-selection.
      hostRef.current?.expandSubtree(id)
    } else if (action === 'collapseSubtree') {
      hostRef.current?.collapseSubtree(id)
    }
  }

  const menuPageId = contextMenu?.kind === 'page' ? contextMenu.pageId : null

  // Effective display sorts for the open menu (plan Phase 12): the target
  // page's children sort (override ?? global) drives the submenu check mark;
  // the target page's sibling-branch sort gates Move up/down.
  const menuBranchSort =
    menuPageId !== null
      ? effectiveTreeSort(menuPageId, treeSort ?? 'manual', branchSorts)
      : undefined
  const menuPositionalMovesDisabled =
    menuPage !== undefined &&
    effectiveTreeSort(menuPage.parentId ?? null, treeSort ?? 'manual', branchSorts) !== 'manual'

  // Keyboard shortcuts that act on the focused/active tree row. Scoped to the
  // tree container so they never fire while typing in the editor or rename
  // input. Mirrors the context-menu actions for fast, mouse-free operation.
  const handleTreeKeyDown = (event: React.KeyboardEvent<HTMLDivElement>): void => {
    const target = event.target as HTMLElement | null
    if (
      target &&
      (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
    ) {
      return
    }
    // IME composition owns the keyboard (Q11): never hijack a composing
    // keypress for a tree shortcut.
    if (event.nativeEvent.isComposing) return
    const id = activePageId
    const ctrl = event.ctrlKey || event.metaKey
    // Keyboard hierarchy + internal clipboard (plan Phase 13). Escape
    // is deliberately absent here: the host keydown runs first and
    // consults `onEscapeKey`, which cancels an active cut before the
    // host clears the selection.
    if (ctrl && event.key === 'ArrowRight') {
      event.preventDefault()
      void applyHierarchyMove('indent')
      return
    }
    if (ctrl && event.key === 'ArrowLeft') {
      event.preventDefault()
      void applyHierarchyMove('outdent')
      return
    }
    if (ctrl && event.key.toLowerCase() === 'x') {
      const targets = hierarchyTargetIds()
      if (targets.length > 0) {
        event.preventDefault()
        cutIdsToClipboard(targets)
      }
      return
    }
    if (ctrl && event.key.toLowerCase() === 'v') {
      if (clipboardRef.current !== null) {
        event.preventDefault()
        const selected = hostRef.current?.getSelectedIds() ?? []
        void pasteClipboard(activePageId ?? selected[0] ?? null)
      }
      return
    }
    if (event.key === 'Delete') {
      // Mirror the selection-bar Trash handler: a non-empty host selection
      // is the target (bulk when more than one and a bulk hook is wired,
      // single for one), never the merely-open active page; with no
      // selection the active page is deleted as before.
      // `hierarchyTargetIds` reads the host's authoritative Set and falls
      // back to the active page only when that Set is empty.
      const targets = hierarchyTargetIds()
      const first = targets[0]
      if (first !== undefined) {
        event.preventDefault()
        if (targets.length > 1 && hooks.onDeleteMany) {
          hooks.onDeleteMany(targets)
        } else {
          hooks.onDelete(first)
        }
        imperativeRef.current.restoreFocus(null)
      }
      return
    }
    if (ctrl && (event.key === 'd' || event.key === 'D')) {
      if (id) {
        event.preventDefault()
        hooks.onDuplicate(id)
      }
      return
    }
    if (ctrl && event.key === 'Enter') {
      event.preventDefault()
      if (event.shiftKey) {
        if (id) hooks.onCreateAfterOfType?.(id, 'rich')
      } else if (id) {
        hooks.onCreateChild(id)
      }
      return
    }
  }

  // Selection-bar actions. Trash snapshots the selection at click time —
  // read from the host's authoritative Set (falling back to the React
  // mirror only before the host exists), matching onContextMenu and
  // hierarchyTargetIds so a just-made selection cannot lag a render — and
  // routes through the same bulk/single split as the context menu; Clear
  // goes through the imperative handle so the host Set and the React
  // mirror stay in step (the host emits onSelectionChange back).
  const handleSelectionTrash = (): void => {
    const ids = hostRef.current?.getSelectedIds() ?? [...selectedIds]
    if (ids.length > 1 && hooks.onDeleteMany) {
      hooks.onDeleteMany(ids)
      return
    }
    const first = ids[0]
    if (first !== undefined) hooks.onDelete(first)
  }
  // Restores DOM focus to the tree when the selection bar unmounts under the
  // focused button (Clear, or a successful Trash whose dialog close leaves
  // focus on body): without it focus falls to <body> and keyboard users lose
  // their place. With an active page the host's restoreFocus path focuses
  // that row; with none (dashboard) the host would scroll to the first row,
  // un-rendering the rows the user was looking at, so the tree container
  // itself takes focus instead — the next keypress resolves from there.
  const restoreTreeFocus = useCallback((preferredId: string | null): void => {
    if (preferredId !== null) {
      imperativeRef.current.restoreFocus(preferredId)
    }
    const active = document.activeElement
    const container = containerRef.current
    if (container && (active === null || active === document.body || !container.contains(active))) {
      container.focus()
    }
  }, [])

  const handleSelectionClear = (): void => {
    imperativeRef.current.clearSelection()
    restoreTreeFocus(activePageId)
  }

  // The bar unmounting (selection reaching zero) can strand focus on <body>
  // when it held focus — Clear above restores synchronously, but a Trash
  // dialog confirm unmounts the bar later, via the reload that prunes the
  // trashed ids, possibly after this commit while the dialog is closing.
  // Re-check after a frame and after the dialog's close transition: only a
  // still-lost focus (body / detached bar) is restored, so a plain click or
  // Escape that already left focus in the tree is never overridden.
  const prevSelectedCountRef = useRef(0)
  useEffect(() => {
    const prev = prevSelectedCountRef.current
    const next = selectedIds.size
    prevSelectedCountRef.current = next
    if (prev === 0 || next !== 0) return
    const lostFocus = (): boolean => {
      const active = document.activeElement
      return (
        active === null ||
        active === document.body ||
        active.closest?.('[data-testid="selection-bar"]') != null
      )
    }
    let timer: ReturnType<typeof setTimeout> | undefined
    const check = (): void => {
      if (lostFocus()) restoreTreeFocus(callbacksRef.current.activePageId)
    }
    const frame = requestAnimationFrame(check)
    timer = setTimeout(check, 400)
    return () => {
      cancelAnimationFrame(frame)
      if (timer !== undefined) clearTimeout(timer)
    }
  }, [selectedIds.size, restoreTreeFocus])

  return (
    <>
      <div
        ref={containerRef}
        // `RTWIKI_SCROLL` gives Wunderbaum's own scroll element RTWiki's scrollbar.
        // It stays a native scrollbar on purpose — see the note in
        // `page-tree.module.css` — and this is the only place the class is named
        // for the tree.
        className={`${classes.wbHost} ${RTWIKI_SCROLL}`}
        data-testid="page-tree"
        data-density={treeDensity ?? 'relaxed'}
        data-selected-count={selectedIds.size}
        role="tree"
        aria-label={UI_TEXT.dashboardTitle}
        onKeyDown={handleTreeKeyDown}
      />
      {/*
        Selection action bar, pinned to the bottom of the sidebar list
        section. Absolutely positioned (see .selectionBar): it takes no
        layout space, so appearing never shifts the search field or any row
        and never resizes the tree container. Rendered only while a
        multi-selection exists.
      */}
      {selectedIds.size > 0 ? (
        <div className={classes.selectionBar} data-testid="selection-bar">
          <span
            className={classes.selectionCount}
            data-testid="selection-count"
            role="status"
            aria-live="polite"
          >
            {UI_TEXT.selectionCount.replace('{count}', String(selectedIds.size))}
          </span>
          <UnstyledButton
            type="button"
            className={classes.selectionTrash}
            data-testid="selection-trash"
            disabled={busy}
            onClick={handleSelectionTrash}
          >
            {UI_TEXT.selectionTrashAction}
          </UnstyledButton>
          <UnstyledButton
            type="button"
            className={classes.selectionClear}
            data-testid="selection-clear"
            disabled={busy}
            onClick={handleSelectionClear}
          >
            {UI_TEXT.selectionClearAction}
          </UnstyledButton>
        </div>
      ) : null}
      {/* Remounted per invocation (key) so transient menu state such as the
          move-to picker always starts fresh; dismissal unmounts it. */}
      <TreeContextMenu
        key={
          contextMenu === null
            ? 'closed'
            : contextMenu.kind === 'root'
              ? `root:${contextMenu.x},${contextMenu.y}`
              : `page:${contextMenu.pageId}:${contextMenu.pageIds.length}:${contextMenu.x},${contextMenu.y}`
        }
        menu={contextMenu}
        pageType={menuPageType}
        isTemplate={menuPage?.isTemplate ?? false}
        isSnippet={menuPage?.isSnippet ?? false}
        branchSort={menuBranchSort}
        positionalMovesDisabled={menuPositionalMovesDisabled}
        pasteDisabled={clipboard === null}
        moveTargets={moveTargets.filter((t) => t.id !== menuPageId)}
        onAction={handleMenuAction}
        onDismiss={closeContextMenu}
        onRequestImport={hooks.onRequestImport}
        onExportPage={hooks.onExportPage}
      />
      {/* Inline rename signal consumer: rename is initiated through
          Wunderbaum's title editor; the apply callback routes the committed
          title back through hooks.onRename. */}
      <RenameSignalConsumer signals={editSignals} hostRef={hostRef} />
    </>
  )
})

/**
 * Bridges rename requests to the Wunderbaum title editor (F2 contract).
 * Wunderbaum starts editing via startEditTitle; the apply callback routes
 * the committed title back through hooks.onRename.
 */
function RenameSignalConsumer({
  signals,
  hostRef
}: {
  signals: Record<string, number>
  hostRef: React.RefObject<PageTreeHost | null>
}): JSX.Element | null {
  const lastConsumedRef = useRef<Record<string, number>>({})
  useEffect(() => {
    const host = hostRef.current
    if (!host) return
    for (const [pageId, count] of Object.entries(signals)) {
      if ((lastConsumedRef.current[pageId] ?? 0) >= count) continue
      lastConsumedRef.current[pageId] = count
      const tree = host.getInstance()
      const node = tree?.findKey(pageId)
      if (node) {
        const startEdit = (node as unknown as { startEditTitle?: () => void }).startEditTitle
        startEdit?.call(node)
      }
    }
  }, [signals, hostRef])
  return null
}

/** Maps a context-menu action (new / after / child prefix) to its page type. */
function typeFromAction(action: string): PageType | null {
  for (const prefix of ['after', 'child', 'new'] as const) {
    if (!action.startsWith(prefix)) continue
    const rest = action.slice(prefix.length)
    if (rest.length === 0) continue
    const candidate = `${rest.charAt(0).toLowerCase()}${rest.slice(1)}`
    if (candidate in PAGE_TYPE_REGISTRY) return candidate as PageType
  }
  return null
}

function buildMoveTargets(pages: PageSummary[]): MoveTarget[] {
  return [...pages]
    .sort((a, b) => a.position - b.position)
    .map((page) => ({
      id: page.id,
      label: `${page.title || UI_TEXT.untitledPage} (${pageTypeLabel(page.pageType)})`
    }))
}
