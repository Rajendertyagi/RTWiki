import { UnstyledButton } from '@mantine/core'
import type { BatchMovePageInput, PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import {
  forwardRef,
  type JSX,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState
} from 'react'
import { adjustMoveIndex, type NodeApi, Tree, type TreeApi } from 'react-arborist'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
import { debugLog } from '../../diagnostics/debug-log.js'
import { arrangeOptimisticMove } from '../../hooks/use-pages-controller.js'
import { RTWIKI_SCROLL } from '../../theme/registry.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'
import type { TreeDensity, TreeSort } from '../workspace/layout-preferences.js'
import classes from './page-tree.module.css'
import { usePageTreePrefetch } from './page-tree-prefetch.js'
import {
  TREE_INDENT_PX,
  TreeDropCursor,
  TreeNode,
  TreeRenderContext,
  type TreeRenderContextValue,
  TreeRow,
  titleOnlySearchMatch
} from './page-tree-row.js'
import { isMoveToAction, TreeContextMenu } from './tree-context-menu.js'
import {
  buildDescendantChecker,
  buildForest,
  comparePages,
  type DropMove,
  dedupeAncestorIds,
  effectiveTreeSort,
  type ForestNode,
  flattenForestOrder,
  parentMap,
  resolveIndentMove,
  resolveOutdentMove,
  selectedDescendantCounts,
  TREE_SORT_KEYS
} from './tree-model.js'

const ROW_HEIGHT_RELAXED = 30
const ROW_HEIGHT_DENSE = 26
const TREE_PADDING_BOTTOM = 44
const DEFAULT_TREE_WIDTH = 260
const DEFAULT_TREE_HEIGHT = 400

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
  /** Batch positional move for a multi-page drag or paste. */
  onDropMoves?: (moves: BatchMovePageInput[]) => Promise<boolean>
  /** Authoritative page-list refetch to reconcile partial sequential moves. */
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
  /** Local sidebar filter text applied in place without reloading data. */
  filter?: string
  /** Filter display mode ('hide' collapses non-matches; 'dim' keeps all rows). */
  filterMode?: 'hide' | 'dim'
  /** True while a page mutation is in flight; disables the selection bar. */
  busy?: boolean
  /** When true (default), navigating to a page expands/scrolls to reveal it. */
  followActive?: boolean
  /** Global display sort (display-only; never rewrites server `position`). */
  treeSort?: TreeSort
  /** Row density ('relaxed' = 30px, 'dense' = 26px). */
  treeDensity?: TreeDensity
  /** Backlink/reference count pill visibility (default off). */
  showBacklinkCounts?: boolean
  /** Vertical indent guide lines visibility (default on). */
  showTreeGuides?: boolean
}

type ContextMenuState =
  | { kind: 'root'; x: number; y: number }
  | {
      kind: 'page'
      pageId: string
      pageIds: string[]
      x: number
      y: number
    }

/** Imperative helpers the composition root drives through the ref. */
export interface PageTreeImperative {
  expandPage: (pageId: string) => void
  restoreFocus: (preferredId: string | null) => void
  getSelectedIds: () => string[]
  clearSelection: () => void
  locatePage: (pageId: string) => void
  expandAll: () => void
  collapseAll: () => void
}

/** Collects all parent node ids (nodes with at least one child) in a subtree. */
function collectParentIds(roots: readonly NodeApi<ForestNode>[] | null | undefined): string[] {
  if (!roots || roots.length === 0) return []
  const ids: string[] = []
  const stack: NodeApi<ForestNode>[] = [...roots]
  while (stack.length > 0) {
    const node = stack.pop()
    if (!node) continue
    const kids = node.children
    if (kids && kids.length > 0) {
      ids.push(node.id)
      for (const child of kids) stack.push(child)
    }
  }
  return ids
}

/** Collects ancestor ids of `pageId` (excluding `pageId` itself), cycle-safe. */
function ancestorChain(pages: readonly PageSummary[], pageId: string): Set<string> {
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

/**
 * Declarative page tree powered by `react-arborist@5.3.4` and `tree-model.ts`.
 *
 * Uses a single controlled `<Tree>` with fixed row heights, narrow-sidebar
 * ellipsis truncation (`TreeRow`), parent-only Expand/Collapse All + `redrawList()`,
 * full keyboard navigation, internal cut/paste clipboard, display-vs-manual sort
 * separation, and bounded 150ms hover/focus document prefetch.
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
    filter = '',
    filterMode = 'hide',
    busy,
    followActive = true,
    treeSort = 'manual',
    treeDensity = 'relaxed',
    showBacklinkCounts = false,
    showTreeGuides = true
  },
  ref
): JSX.Element {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const treeRef = useRef<TreeApi<ForestNode> | null>(null)
  const [size, setSize] = useState({ width: DEFAULT_TREE_WIDTH, height: DEFAULT_TREE_HEIGHT })

  const [selectedIds, setSelectedIds] = useState<ReadonlySet<string>>(() => new Set())
  const [clipboard, setClipboard] = useState<{ ids: string[]; mode: 'cut' } | null>(null)
  const clipboardRef = useRef<{ ids: string[]; mode: 'cut' } | null>(null)
  clipboardRef.current = clipboard

  const [branchSorts, setBranchSorts] = useState<ReadonlyMap<string, TreeSort>>(() => new Map())
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null)

  const { schedulePrefetch, cancelPrefetch } = usePageTreePrefetch(activePageId)

  const pagesRef = useRef(pages)
  pagesRef.current = pages
  const activePageIdRef = useRef(activePageId)
  activePageIdRef.current = activePageId
  const onExpandedChangeRef = useRef(onExpandedChange)
  onExpandedChangeRef.current = onExpandedChange

  // Seed initialOpenState once on mount from session-restored expanded ids.
  const initialOpenStateRef = useRef<Record<string, boolean> | null>(null)
  if (initialOpenStateRef.current === null) {
    const map: Record<string, boolean> = {}
    if (seedExpandedIds) {
      for (const id of seedExpandedIds) map[id] = true
    }
    initialOpenStateRef.current = map
  }
  const initialOpenState = initialOpenStateRef.current

  // Controlled forest data — memoized so unrelated state updates never rebuild.
  const forest = useMemo(
    () => buildForest(pages, { sort: treeSort, branchSorts }),
    [pages, treeSort, branchSorts]
  )

  const trimmedFilter = filter.trim()

  // Measure container bounds via ResizeObserver so Arborist's virtual list fills
  // the sidebar column cleanly without clipping or horizontal overflow.
  useEffect(() => {
    const el = containerRef.current
    if (!el) return
    const update = (): void => {
      const rect = el.getBoundingClientRect()
      const nextWidth = Math.max(120, Math.floor(rect.width))
      const nextHeight = Math.max(120, Math.floor(rect.height))
      setSize((prev) =>
        prev.width === nextWidth && prev.height === nextHeight
          ? prev
          : { width: nextWidth, height: nextHeight }
      )
    }
    update()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  const emitExpandedIds = useCallback((): void => {
    const tree = treeRef.current
    const cb = onExpandedChangeRef.current
    if (!tree || !cb) return
    const open = new Set<string>()
    const stack: NodeApi<ForestNode>[] = [...(tree.root.children ?? [])]
    while (stack.length > 0) {
      const node = stack.pop()
      if (!node) continue
      if (node.children && node.children.length > 0) {
        if (node.isOpen) open.add(node.id)
        for (const child of node.children) stack.push(child)
      }
    }
    cb(open)
  }, [])

  const expandPage = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      tree.open(pageId)
      emitExpandedIds()
    },
    [emitExpandedIds]
  )

  const expandAll = useCallback((): void => {
    const tree = treeRef.current
    if (!tree) return
    const parentIds = collectParentIds(tree.root.children)
    for (const id of parentIds) {
      tree.open(id, false)
    }
    tree.redrawList()
    emitExpandedIds()
  }, [emitExpandedIds])

  const collapseAll = useCallback((): void => {
    const tree = treeRef.current
    if (!tree) return
    const active = activePageIdRef.current
    const kept = active ? ancestorChain(pagesRef.current, active) : new Set<string>()
    const parentIds = collectParentIds(tree.root.children)
    for (const id of parentIds) {
      if (kept.has(id)) {
        tree.open(id, false)
      } else {
        tree.close(id, false)
      }
    }
    tree.redrawList()
    emitExpandedIds()
  }, [emitExpandedIds])

  const expandSubtree = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      const target = tree.get(pageId)
      if (!target) return
      const ids = collectParentIds([target])
      for (const id of ids) tree.open(id, false)
      tree.redrawList()
      emitExpandedIds()
    },
    [emitExpandedIds]
  )

  const collapseSubtree = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      const target = tree.get(pageId)
      if (!target) return
      const ids = collectParentIds([target])
      for (const id of ids) tree.close(id, false)
      tree.redrawList()
      emitExpandedIds()
    },
    [emitExpandedIds]
  )

  const locatePage = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      tree.openParents(pageId)
      void tree.scrollTo(pageId, 'smart')
      tree.focus(pageId)
      emitExpandedIds()
    },
    [emitExpandedIds]
  )

  const getSelectedIds = useCallback((): string[] => {
    const tree = treeRef.current
    if (!tree) return [...selectedIds]
    return [...tree.selectedIds]
  }, [selectedIds])

  const clearSelection = useCallback((): void => {
    treeRef.current?.deselectAll()
    setSelectedIds(new Set())
  }, [])

  const restoreFocus = useCallback((preferredId: string | null): void => {
    const tree = treeRef.current
    if (tree && preferredId !== null && tree.get(preferredId)) {
      tree.focus(preferredId)
      const row = containerRef.current?.querySelector<HTMLElement>(
        `[role="treeitem"][data-page-id="${CSS.escape(preferredId)}"]`
      )
      row?.focus()
      return
    }
    const treeRoot = containerRef.current?.querySelector<HTMLElement>('[role="tree"]')
    treeRoot?.focus()
  }, [])

  useImperativeHandle(
    ref,
    () => ({
      expandPage,
      restoreFocus,
      getSelectedIds,
      clearSelection,
      locatePage,
      expandAll,
      collapseAll
    }),
    [expandPage, restoreFocus, getSelectedIds, clearSelection, locatePage, expandAll, collapseAll]
  )

  // Follow Active Page: when enabled, expand ancestors and scroll active page into view.
  const prevActiveRef = useRef<string | null>(null)
  useEffect(() => {
    if (!followActive || !activePageId) {
      prevActiveRef.current = activePageId
      return
    }
    if (prevActiveRef.current === activePageId) return
    prevActiveRef.current = activePageId
    const tree = treeRef.current
    if (!tree?.get(activePageId)) return
    tree.openParents(activePageId)
    void tree.scrollTo(activePageId, 'smart')
  }, [activePageId, followActive])

  // Prune stale selection / clipboard ids when pages are deleted.
  useEffect(() => {
    const liveIds = new Set(pages.map((p) => p.id))
    setSelectedIds((prev) => {
      let changed = false
      const next = new Set<string>()
      for (const id of prev) {
        if (liveIds.has(id)) next.add(id)
        else changed = true
      }
      return changed ? next : prev
    })
    setClipboard((prev) => {
      if (!prev) return prev
      const next = prev.ids.filter((id) => liveIds.has(id))
      if (next.length === prev.ids.length) return prev
      return next.length === 0 ? null : { ...prev, ids: next }
    })
  }, [pages])

  // Derived collapsed-parent badge counts.
  const selectedDescendantMap = useMemo(
    () => selectedDescendantCounts(pages, selectedIds),
    [pages, selectedIds]
  )

  const filterMatchDescendantMap = useMemo(() => {
    if (trimmedFilter.length === 0) return new Map<string, number>()
    const q = trimmedFilter.toLowerCase()
    const matchedIds = pages
      .filter((p) => (p.title || UI_TEXT.untitledPage).toLowerCase().includes(q))
      .map((p) => p.id)
    return selectedDescendantCounts(pages, matchedIds)
  }, [pages, trimmedFilter])

  const cutIdsSet = useMemo(() => new Set(clipboard?.ids ?? []), [clipboard])

  const openPageContextMenu = useCallback(
    (pageId: string, x: number, y: number): void => {
      const currentSelected = treeRef.current ? [...treeRef.current.selectedIds] : [...selectedIds]
      const pageIds =
        currentSelected.length > 1 && currentSelected.includes(pageId) ? currentSelected : [pageId]
      setContextMenu({ kind: 'page', pageId, pageIds, x, y })
    },
    [selectedIds]
  )

  const closeContextMenu = useCallback((): void => {
    setContextMenu(null)
  }, [])

  const handleContainerContextMenu = useCallback((event: ReactMouseEvent<HTMLDivElement>): void => {
    event.preventDefault()
    setContextMenu({ kind: 'root', x: event.clientX, y: event.clientY })
  }, [])

  // Drag-and-drop handler: single-row positional move or atomic batch-move.
  const handleMove = useCallback(
    async ({
      dragIds,
      parentId,
      index
    }: {
      dragIds: string[]
      parentId: string | null
      index: number
    }): Promise<void> => {
      const currentPages = pagesRef.current
      if (effectiveTreeSort(parentId, treeSort, branchSorts) !== 'manual') return
      const checker = buildDescendantChecker(currentPages)
      const deduped = dedupeAncestorIds(currentPages, dragIds)
      const validIds = deduped.filter((id) => {
        const page = currentPages.find((p) => p.id === id)
        if (!page) return false
        if (effectiveTreeSort(page.parentId ?? null, treeSort, branchSorts) !== 'manual') {
          return false
        }
        return parentId === null || !checker(id, parentId)
      })
      if (validIds.length === 0) return

      const siblingIds = currentPages
        .filter((p) => (p.parentId ?? null) === parentId)
        .sort(comparePages)
        .map((p) => p.id)

      const baseIndex = adjustMoveIndex({ index, dragIds: validIds, siblingIds })
      if (parentId !== null) expandPage(parentId)

      if (validIds.length === 1 || !hooks.onDropMoves) {
        const onlyId = validIds[0]
        if (onlyId !== undefined) {
          await hooks.onDropMove(onlyId, parentId, baseIndex)
        }
        return
      }

      // Multi-row drop: simulate sequential remove-then-insert so batch-move
      // lands contiguously in display order without interleaving.
      const orderSet = new Set(validIds)
      const orderedIds = flattenForestOrder(currentPages).filter((id) => orderSet.has(id))
      const working = [...siblingIds]
      const moves: BatchMovePageInput[] = []
      let targetIdx = Math.max(0, Math.min(baseIndex, working.length))

      for (const id of orderedIds) {
        const existingIdx = working.indexOf(id)
        if (existingIdx >= 0) {
          working.splice(existingIdx, 1)
          if (existingIdx < targetIdx) targetIdx = Math.max(0, targetIdx - 1)
        }
        const clamped = Math.max(0, Math.min(targetIdx, working.length))
        moves.push({ id, newParentId: parentId, newPosition: clamped })
        working.splice(clamped, 0, id)
        targetIdx = clamped + 1
      }

      await hooks.onDropMoves(moves)
    },
    [treeSort, branchSorts, expandPage, hooks]
  )

  const handleRename = useCallback(
    async ({ id, name }: { id: string; name: string }): Promise<void> => {
      const page = pagesRef.current.find((p) => p.id === id)
      await hooks.onRename(id, name, page?.version)
    },
    [hooks]
  )

  const handleSelect = useCallback((nodes: NodeApi<ForestNode>[]): void => {
    setSelectedIds(new Set(nodes.map((n) => n.id)))
  }, [])

  // Keyboard hierarchy & clipboard helpers
  const hierarchyTargetIds = useCallback((): string[] => {
    const currentPages = pagesRef.current
    const displayOrder = flattenForestOrder(currentPages)
    const selected = new Set(getSelectedIds())
    const fromSelection = displayOrder.filter((id) => selected.has(id))
    if (fromSelection.length > 0) return fromSelection
    const focusedId = treeRef.current?.focusedNode?.id ?? activePageIdRef.current
    return focusedId !== null ? [focusedId] : []
  }, [getSelectedIds])

  const isManualMove = useCallback(
    (move: DropMove, working: PageSummary[]): boolean => {
      const source = working.find((p) => p.id === move.pageId)
      if (!source) return false
      if (effectiveTreeSort(source.parentId ?? null, treeSort, branchSorts) !== 'manual') {
        return false
      }
      return effectiveTreeSort(move.newParentId, treeSort, branchSorts) === 'manual'
    },
    [treeSort, branchSorts]
  )

  const applyHierarchyMove = useCallback(
    async (direction: 'indent' | 'outdent'): Promise<void> => {
      const currentPages = pagesRef.current
      const targets = hierarchyTargetIds()
      if (targets.length === 0) return

      const indentVisibleIds =
        direction === 'indent' && trimmedFilter.length > 0
          ? new Set((treeRef.current?.visibleNodes ?? []).map((n) => n.id))
          : undefined

      for (const id of targets) {
        const move =
          direction === 'indent'
            ? resolveIndentMove(currentPages, id, indentVisibleIds)
            : resolveOutdentMove(currentPages, id)
        if (move && !isManualMove(move, currentPages)) return
      }

      const ordered = direction === 'indent' ? [...targets].reverse() : targets
      let working = currentPages
      let attempted = false
      let failed = false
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
        if (direction === 'indent' && move.newParentId !== null) {
          expandPage(move.newParentId)
        }
      }

      if (failed) {
        hooks.onRefreshPages?.()
        clearSelection()
        return
      }
      if (attempted) clearSelection()
    },
    [hierarchyTargetIds, trimmedFilter, isManualMove, hooks, expandPage, clearSelection]
  )

  const cutIdsToClipboard = useCallback((ids: string[]): void => {
    const currentPages = pagesRef.current
    const valid = ids.filter((id) => currentPages.some((p) => p.id === id))
    if (valid.length === 0) return
    setClipboard({ ids: valid, mode: 'cut' })
  }, [])

  const pasteClipboard = useCallback(
    async (destinationId: string | null): Promise<void> => {
      const clip = clipboardRef.current
      if (!clip) return
      const currentPages = pagesRef.current
      const checker = buildDescendantChecker(currentPages)
      const existing = clip.ids.filter((id) => currentPages.some((p) => p.id === id))
      const deduped = new Set(dedupeAncestorIds(currentPages, existing))
      const ordered = flattenForestOrder(currentPages).filter((id) => deduped.has(id))
      const valid =
        destinationId === null ? ordered : ordered.filter((id) => !checker(id, destinationId))
      if (valid.length === 0) return
      if (destinationId !== null) expandPage(destinationId)

      let ok: boolean
      const onlyId = valid.length === 1 ? valid[0] : undefined
      if (onlyId !== undefined) {
        ok = await hooks.onDropMove(onlyId, destinationId, Number.MAX_SAFE_INTEGER)
        hooks.onRefreshPages?.()
      } else if (hooks.onDropMoves) {
        ok = await hooks.onDropMoves(
          valid.map((id) => ({
            id,
            newParentId: destinationId,
            newPosition: Number.MAX_SAFE_INTEGER
          }))
        )
      } else {
        ok = true
        for (const id of valid) {
          ok = await hooks.onDropMove(id, destinationId, Number.MAX_SAFE_INTEGER)
          if (!ok) break
        }
        hooks.onRefreshPages?.()
      }
      if (!ok) return
      setClipboard(null)
      clearSelection()
    },
    [expandPage, hooks, clearSelection]
  )

  const handleMenuAction = (rawAction: string): void => {
    const menu = contextMenu
    closeContextMenu()
    if (!menu) return

    if (isMoveToAction(rawAction)) {
      if (menu.kind === 'page' && menu.pageIds.length <= 1) {
        const targetId = rawAction.slice('moveTo:'.length)
        debugLog('ui', 'ui_context_menu_action', { pageId: menu.pageId, code: 'moveTo' })
        void hooks.onMoveTo(menu.pageId, targetId)
      }
      return
    }
    if (rawAction === 'cut') {
      if (menu.kind === 'page') cutIdsToClipboard(menu.pageIds)
      return
    }
    if (rawAction === 'paste') {
      void pasteClipboard(menu.kind === 'page' ? menu.pageId : null)
      return
    }
    if (rawAction.startsWith('sortChildren:')) {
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
      expandPage(id)
      if (!PAGE_TYPE_REGISTRY[pageType].supportsCreateChild) return
      if (pageType === 'rich') hooks.onCreateChild(id)
      else if (pageType === 'html') hooks.onCreateChildHtml?.(id)
      else hooks.onCreateChildOfType?.(id, pageType)
    } else if (action === 'rename') {
      const node = treeRef.current?.get(id)
      if (node) void node.edit()
    } else if (action === 'duplicate') {
      hooks.onDuplicate(id)
    } else if (action === 'toggleTemplate') {
      const page = pages.find((p) => p.id === id)
      if (page) hooks.onToggleTemplate?.(id, !page.isTemplate, page.version)
    } else if (action === 'toggleSnippet') {
      const page = pages.find((p) => p.id === id)
      if (page) hooks.onToggleSnippet?.(id, !page.isSnippet, page.version)
    } else if (action === 'delete') {
      const ids = menu.pageIds
      if (ids.length > 1 && hooks.onDeleteMany) {
        hooks.onDeleteMany(ids)
      } else {
        hooks.onDelete(id)
      }
      restoreFocus(null)
    } else if (action === 'moveUp' || action === 'moveDown') {
      const target = pages.find((p) => p.id === id)
      const siblingSort = effectiveTreeSort(target?.parentId ?? null, treeSort, branchSorts)
      if (siblingSort === 'manual') {
        void hooks.onMoveRelative(id, action === 'moveUp' ? -1 : 1)
      }
    } else if (action === 'exportMarkdown') {
      hooks.onExportPage?.(id)
    } else if (action === 'expandSubtree') {
      expandSubtree(id)
    } else if (action === 'collapseSubtree') {
      collapseSubtree(id)
    }
  }

  // Capture-phase keyboard handler: enforces RTWiki's exact keymap before
  // react-arborist's DefaultContainer processes Enter (rename) or Space (expand).
  const handleKeyDownCapture = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    const target = event.target as HTMLElement | null
    if (
      target &&
      (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
    ) {
      return
    }
    if (event.nativeEvent.isComposing) return

    const tree = treeRef.current
    const focused = tree?.focusedNode ?? null
    const focusedId = focused?.id ?? activePageId
    const ctrl = event.ctrlKey || event.metaKey

    if (event.key === 'Escape') {
      if (clipboardRef.current !== null) {
        event.preventDefault()
        event.stopPropagation()
        setClipboard(null)
        return
      }
      if (tree && tree.selectedIds.size > 0) {
        event.preventDefault()
        event.stopPropagation()
        clearSelection()
        return
      }
      return
    }

    if (event.key === 'F2') {
      const targetNode = focused ?? (activePageId ? tree?.get(activePageId) : null)
      if (targetNode) {
        event.preventDefault()
        event.stopPropagation()
        void targetNode.edit()
      }
      return
    }

    if (event.key === 'Enter' && !ctrl && !event.altKey && !event.shiftKey) {
      if (target?.closest('button')) return
      if (focused) {
        event.preventDefault()
        event.stopPropagation()
        onOpen(focused.id)
      }
      return
    }

    if (event.key === ' ' && !ctrl && !event.altKey && !event.shiftKey) {
      if (target?.closest('button')) return
      if (focused) {
        event.preventDefault()
        event.stopPropagation()
        if (focused.isSelected) focused.deselect()
        else focused.selectMulti()
      }
      return
    }

    if (ctrl && event.key.toLowerCase() === 'a') {
      if (tree) {
        event.preventDefault()
        event.stopPropagation()
        tree.selectAll()
      }
      return
    }

    if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
      event.preventDefault()
      event.stopPropagation()
      if (focusedId) {
        const row = containerRef.current?.querySelector<HTMLElement>(
          `[role="treeitem"][data-page-id="${CSS.escape(focusedId)}"]`
        )
        const rect = row?.getBoundingClientRect() ?? containerRef.current?.getBoundingClientRect()
        openPageContextMenu(
          focusedId,
          rect ? rect.left + Math.min(rect.width / 2, 120) : 120,
          rect ? rect.top + rect.height / 2 : 120
        )
      } else {
        const rect = containerRef.current?.getBoundingClientRect()
        setContextMenu({
          kind: 'root',
          x: rect ? rect.left + 40 : 80,
          y: rect ? rect.top + 40 : 80
        })
      }
      return
    }

    if (ctrl && event.key === 'ArrowRight') {
      event.preventDefault()
      event.stopPropagation()
      void applyHierarchyMove('indent')
      return
    }
    if (ctrl && event.key === 'ArrowLeft') {
      event.preventDefault()
      event.stopPropagation()
      void applyHierarchyMove('outdent')
      return
    }
    if (ctrl && event.key.toLowerCase() === 'x') {
      const targets = hierarchyTargetIds()
      if (targets.length > 0) {
        event.preventDefault()
        event.stopPropagation()
        cutIdsToClipboard(targets)
      }
      return
    }
    if (ctrl && event.key.toLowerCase() === 'v') {
      if (clipboardRef.current !== null) {
        event.preventDefault()
        event.stopPropagation()
        const selected = getSelectedIds()
        void pasteClipboard(focusedId ?? activePageId ?? selected[0] ?? null)
      }
      return
    }
    if (event.key === 'Delete') {
      const targets = hierarchyTargetIds()
      const first = targets[0]
      if (first !== undefined) {
        event.preventDefault()
        event.stopPropagation()
        if (targets.length > 1 && hooks.onDeleteMany) {
          hooks.onDeleteMany(targets)
        } else {
          hooks.onDelete(first)
        }
        restoreFocus(null)
      }
      return
    }
    if (ctrl && event.key.toLowerCase() === 'd') {
      if (focusedId) {
        event.preventDefault()
        event.stopPropagation()
        hooks.onDuplicate(focusedId)
      }
      return
    }
    if (ctrl && event.key === 'Enter') {
      event.preventDefault()
      event.stopPropagation()
      if (event.shiftKey) {
        if (focusedId) hooks.onCreateAfterOfType?.(focusedId, 'rich')
      } else if (focusedId) {
        hooks.onCreateChild(focusedId)
      }
    }
  }

  // Selection-bar actions and focus restoration when the bar unmounts.
  const handleSelectionTrash = (): void => {
    const ids = getSelectedIds()
    if (ids.length > 1 && hooks.onDeleteMany) {
      hooks.onDeleteMany(ids)
      return
    }
    const first = ids[0]
    if (first !== undefined) hooks.onDelete(first)
  }

  const restoreTreeFocus = useCallback(
    (preferredId: string | null): void => {
      if (preferredId !== null) restoreFocus(preferredId)
      const active = document.activeElement
      const container = containerRef.current
      if (
        container &&
        (active === null || active === document.body || !container.contains(active))
      ) {
        const treeRoot = container.querySelector<HTMLElement>('[role="tree"]')
        ;(treeRoot ?? container).focus()
      }
    },
    [restoreFocus]
  )

  const handleSelectionClear = (): void => {
    clearSelection()
    restoreTreeFocus(activePageId)
  }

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
    const check = (): void => {
      if (lostFocus()) restoreTreeFocus(activePageIdRef.current)
    }
    const frame = requestAnimationFrame(check)
    const timer = setTimeout(check, 400)
    return () => {
      cancelAnimationFrame(frame)
      clearTimeout(timer)
    }
  }, [selectedIds.size, restoreTreeFocus])

  const renderContextValue = useMemo<TreeRenderContextValue>(
    () => ({
      activePageId,
      cutIds: cutIdsSet,
      filterTerm: filter,
      filterMode,
      showBacklinkCounts,
      showTreeGuides,
      selectedDescendantMap,
      filterMatchDescendantMap,
      onOpenPage: onOpen,
      onCreateChild: (pageId) => {
        expandPage(pageId)
        hooks.onCreateChild(pageId)
      },
      onOpenContextMenu: openPageContextMenu,
      onQuickEditPage: (pageId) => hooks.onQuickEdit?.(pageId),
      onSchedulePrefetch: schedulePrefetch,
      onCancelPrefetch: cancelPrefetch
    }),
    [
      activePageId,
      cutIdsSet,
      filter,
      filterMode,
      showBacklinkCounts,
      showTreeGuides,
      selectedDescendantMap,
      filterMatchDescendantMap,
      onOpen,
      expandPage,
      hooks,
      openPageContextMenu,
      schedulePrefetch,
      cancelPrefetch
    ]
  )

  const moveTargets = useMemo(() => buildMoveTargets(pages), [pages])
  const menuPageId = contextMenu?.kind === 'page' ? contextMenu.pageId : null
  const menuPage = menuPageId !== null ? pages.find((p) => p.id === menuPageId) : undefined
  const menuBranchSort =
    menuPageId !== null ? effectiveTreeSort(menuPageId, treeSort, branchSorts) : undefined
  const menuPositionalMovesDisabled =
    menuPage !== undefined &&
    effectiveTreeSort(menuPage.parentId ?? null, treeSort, branchSorts) !== 'manual'

  const noFilterMatches =
    filterMode === 'hide' &&
    trimmedFilter.length > 0 &&
    !pages.some((p) =>
      (p.title || UI_TEXT.untitledPage).toLowerCase().includes(trimmedFilter.toLowerCase())
    )

  return (
    <>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: inner Tree owns role="tree"; wrapper captures shortcuts and empty-space context menu */}
      <div
        ref={containerRef}
        className={classes.treeHost}
        data-testid="page-tree"
        data-density={treeDensity}
        data-selected-count={selectedIds.size}
        onKeyDownCapture={handleKeyDownCapture}
        onContextMenu={handleContainerContextMenu}
      >
        <TreeRenderContext.Provider value={renderContextValue}>
          <Tree<ForestNode>
            ref={treeRef}
            data={forest}
            idAccessor={(node) => node.page.id}
            childrenAccessor={(node) => node.children}
            openByDefault={false}
            initialOpenState={initialOpenState}
            selectionFollowsFocus={false}
            searchTerm={
              filterMode === 'hide' && trimmedFilter.length > 0 ? trimmedFilter : undefined
            }
            searchMatch={titleOnlySearchMatch}
            width={size.width}
            height={size.height}
            indent={TREE_INDENT_PX}
            rowHeight={treeDensity === 'dense' ? ROW_HEIGHT_DENSE : ROW_HEIGHT_RELAXED}
            paddingBottom={TREE_PADDING_BOTTOM}
            className={`${classes.treeList} ${RTWIKI_SCROLL}`}
            disableDrag={(data) =>
              effectiveTreeSort(data.page.parentId ?? null, treeSort, branchSorts) !== 'manual'
            }
            disableDrop={({ parentNode }) =>
              effectiveTreeSort(parentNode?.id ?? null, treeSort, branchSorts) !== 'manual'
            }
            onMove={handleMove}
            onRename={handleRename}
            onSelect={handleSelect}
            onToggle={emitExpandedIds}
            renderRow={TreeRow}
            renderCursor={TreeDropCursor}
          >
            {TreeNode}
          </Tree>
        </TreeRenderContext.Provider>

        {noFilterMatches ? (
          <div className={classes.noMatches} data-testid="tree-no-results">
            {UI_TEXT.noResults}
          </div>
        ) : null}
      </div>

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

      <TreeContextMenu
        key={
          contextMenu === null
            ? 'closed'
            : contextMenu.kind === 'root'
              ? `root:${contextMenu.x},${contextMenu.y}`
              : `page:${contextMenu.pageId}:${contextMenu.pageIds.length}:${contextMenu.x},${contextMenu.y}`
        }
        menu={contextMenu}
        pageType={menuPage?.pageType ?? null}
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
    </>
  )
})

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
