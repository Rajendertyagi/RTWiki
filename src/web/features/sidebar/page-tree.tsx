import { UnstyledButton } from '@mantine/core'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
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
import { type NodeApi, Tree, type TreeApi } from 'react-arborist'
import { UI_TEXT } from '../../config/index.js'
import { debugLog } from '../../diagnostics/debug-log.js'
import { arrangeOptimisticMove } from '../../hooks/use-pages-controller.js'
import { RTWIKI_SCROLL } from '../../theme/registry.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'
import type { TreeSort } from '../workspace/layout-preferences.js'
import classes from './page-tree.module.css'
import { usePageTreePrefetch } from './page-tree-prefetch.js'
import {
  buildMoveTargets,
  collectParentIds,
  PageTreeContainer,
  TREE_INDENT_PX,
  TreeDropCursor,
  TreeNode,
  TreeRenderContext,
  type TreeRenderContextValue,
  TreeRow,
  titleOnlySearchMatch,
  typeFromAction,
  usePostEditFocusRestore
} from './page-tree-row.js'
import { isMoveToAction, TreeContextMenu } from './tree-context-menu.js'
import {
  ancestorChain,
  buildDescendantChecker,
  buildForest,
  computeAllowedSelectionIds,
  type DropMove,
  dedupeAncestorIds,
  effectiveTreeSort,
  type ForestNode,
  flattenForestOrder,
  isTreeDropDisabled,
  planValidatedTreeDrop,
  resolveIndentMove,
  resolveOutdentMove,
  selectedDescendantCounts,
  TREE_SORT_KEYS
} from './tree-model.js'

const ROW_HEIGHT_RELAXED = 30
const ROW_HEIGHT_DENSE = 26
const TREE_PADDING_BOTTOM = 44

import type {
  ContextMenuState,
  MoveTarget,
  PageTreeControllerHooks,
  PageTreeImperative,
  PageTreeProps
} from './page-tree-types.js'

export type { MoveTarget, PageTreeControllerHooks, PageTreeImperative }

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

  const [selectedIds, setSelectedIds] = useState<ReadonlySet<string>>(() => new Set())
  const [clipboard, setClipboard] = useState<{ ids: string[]; mode: 'cut' } | null>(null)
  const clipboardRef = useRef<{ ids: string[]; mode: 'cut' } | null>(null)
  clipboardRef.current = clipboard

  const [branchSorts, setBranchSorts] = useState<ReadonlyMap<string, TreeSort>>(() => new Map())
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null)

  const { schedulePrefetch, cancelPrefetch, setDragging } = usePageTreePrefetch(
    activePageId,
    () => (treeRef.current?.dragNodes.length ?? 0) > 0
  )

  const pagesRef = useRef(pages)
  pagesRef.current = pages
  const pageById = useMemo(() => {
    const map = new Map<string, PageSummary>()
    for (const page of pages) map.set(page.id, page)
    return map
  }, [pages])
  const pageByIdRef = useRef(pageById)
  pageByIdRef.current = pageById
  const descendantChecker = useMemo(() => buildDescendantChecker(pages), [pages])
  const descendantCheckerRef = useRef(descendantChecker)
  descendantCheckerRef.current = descendantChecker
  const activePageIdRef = useRef(activePageId)
  activePageIdRef.current = activePageId
  const onExpandedChangeRef = useRef(onExpandedChange)
  onExpandedChangeRef.current = onExpandedChange
  const suppressToggleEmitRef = useRef(false)
  const renameVersionRef = useRef<Map<string, number>>(new Map())
  const schedulePostEditFocus = usePostEditFocusRestore()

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

  // Apply late-arriving session-restored expansion once (App.tsx populates
  // seedExpandedIds in a post-load effect after <PageTree> has mounted).
  const appliedSeedRef = useRef<ReadonlySet<string> | null>(
    seedExpandedIds && seedExpandedIds.size > 0 ? seedExpandedIds : null
  )
  useEffect(() => {
    if (!seedExpandedIds || seedExpandedIds.size === 0) return
    if (appliedSeedRef.current === seedExpandedIds) return
    const tree = treeRef.current
    if (!tree) return
    appliedSeedRef.current = seedExpandedIds
    suppressToggleEmitRef.current = true
    try {
      for (const id of seedExpandedIds) {
        tree.open(id, false)
      }
      tree.redrawList()
    } finally {
      suppressToggleEmitRef.current = false
    }
  }, [seedExpandedIds])

  // Controlled forest data — memoized so unrelated state updates never rebuild.
  const forest = useMemo(
    () => buildForest(pages, { sort: treeSort, branchSorts }),
    [pages, treeSort, branchSorts]
  )

  const trimmedFilter = filter.trim()
  const allowedSelectionIds = useMemo(
    () => computeAllowedSelectionIds(pages, trimmedFilter, filterMode),
    [pages, trimmedFilter, filterMode]
  )
  const allowedSelectionIdsRef = useRef(allowedSelectionIds)
  allowedSelectionIdsRef.current = allowedSelectionIds

  const emitExpandedIds = useCallback((): void => {
    const tree = treeRef.current
    const cb = onExpandedChangeRef.current
    if (!tree || !cb || tree.isFiltered) return
    const parentIds = new Set(collectParentIds(tree.root.children))
    const open = new Set<string>()
    for (const [id, isOpen] of Object.entries(tree.openState)) {
      if (isOpen && parentIds.has(id)) open.add(id)
    }
    cb(open)
  }, [])

  const handleToggle = useCallback((): void => {
    if (suppressToggleEmitRef.current) return
    emitExpandedIds()
  }, [emitExpandedIds])

  const runBulkToggle = useCallback(
    (action: () => void): void => {
      suppressToggleEmitRef.current = true
      try {
        action()
      } finally {
        suppressToggleEmitRef.current = false
      }
      emitExpandedIds()
    },
    [emitExpandedIds]
  )

  const expandPage = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      runBulkToggle(() => {
        tree.open(pageId)
      })
    },
    [runBulkToggle]
  )

  const expandAll = useCallback((): void => {
    const tree = treeRef.current
    if (!tree) return
    const parentIds = collectParentIds(tree.root.children)
    runBulkToggle(() => {
      for (const id of parentIds) {
        tree.open(id, false)
      }
      tree.redrawList()
    })
  }, [runBulkToggle])

  const collapseAll = useCallback((): void => {
    const tree = treeRef.current
    if (!tree) return
    const active = activePageIdRef.current
    const kept = active ? ancestorChain(pagesRef.current, active) : new Set<string>()
    const parentIds = collectParentIds(tree.root.children)
    runBulkToggle(() => {
      for (const id of parentIds) {
        if (kept.has(id)) {
          tree.open(id, false)
        } else {
          tree.close(id, false)
        }
      }
      tree.redrawList()
    })
  }, [runBulkToggle])

  const expandSubtree = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      const target = tree.get(pageId)
      if (!target) return
      const ids = collectParentIds([target])
      runBulkToggle(() => {
        for (const id of ids) tree.open(id, false)
        tree.redrawList()
      })
    },
    [runBulkToggle]
  )

  const collapseSubtree = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      const target = tree.get(pageId)
      if (!target) return
      const ids = collectParentIds([target])
      runBulkToggle(() => {
        for (const id of ids) tree.close(id, false)
        tree.redrawList()
      })
    },
    [runBulkToggle]
  )

  const locatePage = useCallback(
    (pageId: string): void => {
      const tree = treeRef.current
      if (!tree) return
      runBulkToggle(() => {
        void tree.scrollTo(pageId, 'smart')
      })
      tree.focus(pageId)
    },
    [runBulkToggle]
  )

  const getSelectedIds = useCallback((): string[] => {
    const allowed = allowedSelectionIdsRef.current
    const tree = treeRef.current
    const raw = tree ? [...tree.selectedIds] : [...selectedIds]
    return raw.filter((id) => allowed.has(id))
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

  // Follow Active Page: only follow when activePageId is visible in the current
  // filter view, open ancestors once, and latch only after the node is visible.
  const followedActiveRef = useRef<string | null>(null)
  useEffect(() => {
    if (!followActive || !activePageId) {
      followedActiveRef.current = null
      return
    }
    if (!allowedSelectionIds.has(activePageId)) {
      if (followedActiveRef.current === activePageId) {
        followedActiveRef.current = null
      }
      return
    }
    if (followedActiveRef.current === activePageId) return
    const tree = treeRef.current
    if (!tree) return

    let cancelled = false
    let scrollPromise: Promise<void> | undefined
    runBulkToggle(() => {
      scrollPromise = tree.scrollTo(activePageId, 'smart')
    })

    if (tree.get(activePageId) !== null) {
      followedActiveRef.current = activePageId
      return
    }

    void scrollPromise?.then(() => {
      if (cancelled) return
      if (treeRef.current?.get(activePageId) !== null) {
        followedActiveRef.current = activePageId
      }
    })

    return () => {
      cancelled = true
    }
  }, [activePageId, followActive, allowedSelectionIds, runBulkToggle])

  // Reconcile Arborist's authoritative selection against deleted and filter-hidden pages.
  useEffect(() => {
    const liveIds = new Set(pages.map((p) => p.id))
    const tree = treeRef.current
    if (tree && tree.selectedIds.size > 0) {
      const retained = [...tree.selectedIds].filter((id) => allowedSelectionIds.has(id))
      if (retained.length !== tree.selectedIds.size) {
        tree.setSelection({
          ids: retained,
          anchor: retained[0] ?? null,
          mostRecent: retained[retained.length - 1] ?? null
        })
      }
    } else {
      setSelectedIds((prev) => {
        let changed = false
        const next = new Set<string>()
        for (const id of prev) {
          if (allowedSelectionIds.has(id)) next.add(id)
          else changed = true
        }
        return changed ? next : prev
      })
    }
    setClipboard((prev) => {
      if (!prev) return prev
      const next = prev.ids.filter((id) => liveIds.has(id))
      if (next.length === prev.ids.length) return prev
      return next.length === 0 ? null : { ...prev, ids: next }
    })
  }, [pages, allowedSelectionIds])

  // Derived collapsed-parent badge counts.
  const selectedDescendantMap = useMemo(
    () => selectedDescendantCounts(pages, selectedIds),
    [pages, selectedIds]
  )

  const { filterMatchDescendantMap, hasFilterMatches } = useMemo(() => {
    if (trimmedFilter.length === 0) {
      return { filterMatchDescendantMap: new Map<string, number>(), hasFilterMatches: true }
    }
    const q = trimmedFilter.toLowerCase()
    const matchedIds: string[] = []
    for (const p of pages) {
      if ((p.title || UI_TEXT.untitledPage).toLowerCase().includes(q)) {
        matchedIds.push(p.id)
      }
    }
    return {
      filterMatchDescendantMap: selectedDescendantCounts(pages, matchedIds),
      hasFilterMatches: matchedIds.length > 0
    }
  }, [pages, trimmedFilter])

  const cutIdsSet = useMemo(() => new Set(clipboard?.ids ?? []), [clipboard])

  const openPageContextMenu = useCallback(
    (pageId: string, x: number, y: number): void => {
      const currentSelected = getSelectedIds()
      const pageIds =
        currentSelected.length > 1 && currentSelected.includes(pageId) ? currentSelected : [pageId]
      setContextMenu({ kind: 'page', pageId, pageIds, x, y })
    },
    [getSelectedIds]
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
      const moves = planValidatedTreeDrop(
        {
          pages: pagesRef.current,
          pageById: pageByIdRef.current,
          isDescendant: descendantCheckerRef.current,
          treeSort,
          branchSorts,
          hasBatchMove: Boolean(hooks.onDropMoves)
        },
        dragIds,
        parentId,
        index
      )
      if (moves.length === 0) return
      if (parentId !== null) expandPage(parentId)
      if (moves.length === 1) {
        const only = moves[0]
        if (only !== undefined) {
          await hooks.onDropMove(only.id, only.newParentId, only.newPosition)
        }
        return
      }
      await hooks.onDropMoves?.(moves)
    },
    [treeSort, branchSorts, expandPage, hooks]
  )

  const captureRenameVersion = useCallback((pageId: string): void => {
    if (renameVersionRef.current.has(pageId)) return
    const page = pageByIdRef.current.get(pageId)
    if (page !== undefined) {
      renameVersionRef.current.set(pageId, page.version)
    }
  }, [])

  const clearRenameVersion = useCallback((pageId: string): void => {
    renameVersionRef.current.delete(pageId)
  }, [])

  const handleRename = useCallback(
    async ({ id, name }: { id: string; name: string }): Promise<void> => {
      const capturedVersion = renameVersionRef.current.get(id)
      renameVersionRef.current.delete(id)
      const expectedVersion = capturedVersion ?? pageByIdRef.current.get(id)?.version
      const hadTreeFocus = Boolean(
        document.activeElement && containerRef.current?.contains(document.activeElement)
      )
      let saved = false
      try {
        saved = await hooks.onRename(id, name, expectedVersion)
      } catch {
        saved = false
      }
      if (!saved) {
        treeRef.current?.redrawList(treeRef.current.get(id)?.rowIndex ?? 0)
      }
      if (hadTreeFocus) {
        schedulePostEditFocus(() => {
          if (treeRef.current?.isEditing) return
          const active = document.activeElement
          if (!active || active === document.body || containerRef.current?.contains(active)) {
            restoreFocus(id)
          }
        })
      }
    },
    [hooks, restoreFocus, schedulePostEditFocus]
  )

  const handleSelect = useCallback((nodes: NodeApi<ForestNode>[]): void => {
    const allowed = allowedSelectionIdsRef.current
    const rawIds = treeRef.current ? [...treeRef.current.selectedIds] : nodes.map((n) => n.id)
    setSelectedIds(new Set(rawIds.filter((id) => allowed.has(id))))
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
      if (node) {
        captureRenameVersion(id)
        void node.edit()
      }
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
        captureRenameVersion(targetNode.id)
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
      onCancelPrefetch: cancelPrefetch,
      onRenameStart: captureRenameVersion,
      onRenameCancel: clearRenameVersion,
      onDragStateChange: setDragging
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
      cancelPrefetch,
      captureRenameVersion,
      clearRenameVersion,
      setDragging
    ]
  )

  const menuPageId = contextMenu?.kind === 'page' ? contextMenu.pageId : null
  const menuPage = menuPageId !== null ? pageById.get(menuPageId) : undefined
  const menuMoveTargets = useMemo(
    () => (menuPageId !== null ? buildMoveTargets(pages).filter((t) => t.id !== menuPageId) : []),
    [menuPageId, pages]
  )
  const menuBranchSort =
    menuPageId !== null ? effectiveTreeSort(menuPageId, treeSort, branchSorts) : undefined
  const menuPositionalMovesDisabled =
    menuPage !== undefined &&
    effectiveTreeSort(menuPage.parentId ?? null, treeSort, branchSorts) !== 'manual'

  const noFilterMatches = filterMode === 'hide' && trimmedFilter.length > 0 && !hasFilterMatches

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
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
            cancelPrefetch()
          }
        }}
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
            width="100%"
            height="100%"
            indent={TREE_INDENT_PX}
            rowHeight={treeDensity === 'dense' ? ROW_HEIGHT_DENSE : ROW_HEIGHT_RELAXED}
            paddingBottom={TREE_PADDING_BOTTOM}
            className={`${classes.treeList} ${RTWIKI_SCROLL}`}
            disableDrag={(data) =>
              effectiveTreeSort(data.page.parentId ?? null, treeSort, branchSorts) !== 'manual'
            }
            disableDrop={({ parentNode, dragNodes }) =>
              isTreeDropDisabled(
                {
                  pages: pagesRef.current,
                  pageById: pageByIdRef.current,
                  isDescendant: descendantCheckerRef.current,
                  treeSort,
                  branchSorts,
                  hasBatchMove: Boolean(hooks.onDropMoves)
                },
                dragNodes.map((dn) => dn.id),
                parentNode?.id ?? null
              )
            }
            onMove={handleMove}
            onRename={handleRename}
            onSelect={handleSelect}
            onFocus={(node) => schedulePrefetch(node.id)}
            onToggle={handleToggle}
            renderContainer={PageTreeContainer}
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
        moveTargets={menuMoveTargets}
        onAction={handleMenuAction}
        onDismiss={closeContextMenu}
        onRequestImport={hooks.onRequestImport}
        onExportPage={hooks.onExportPage}
      />
    </>
  )
})
