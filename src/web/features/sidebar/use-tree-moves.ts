import type { BatchMovePageInput, PageSummary } from '@rtwiki/shared/contracts/pages'
import { type RefObject, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { TreeApi } from 'react-arborist'
import { arrangeOptimisticMove } from '../../hooks/use-pages-controller.js'
import type { TreeSort } from '../workspace/layout-preferences.js'
import type { PageTreeControllerHooks } from './page-tree-types.js'
import {
  type DropMove,
  dedupeAncestorIdsWithMap,
  effectiveTreeSort,
  type ForestNode,
  planValidatedTreeDrop,
  resolveIndentMove,
  resolveOutdentMove
} from './tree-model.js'

export interface TreeClipboard {
  ids: string[]
  mode: 'cut'
}

export interface UseTreeMovesParams {
  treeRef: RefObject<TreeApi<ForestNode> | null>
  pagesRef: RefObject<PageSummary[]>
  pageById: ReadonlyMap<string, PageSummary>
  pageByIdRef: RefObject<ReadonlyMap<string, PageSummary>>
  descendantCheckerRef: RefObject<(ancestorId: string, candidateId: string) => boolean>
  activePageIdRef: RefObject<string | null>
  forestRef: RefObject<ForestNode[]>
  isPureManualRef: RefObject<boolean>
  getManualOrder: () => string[]
  getSelectedIds: () => string[]
  clearSelection: () => void
  expandPage: (pageId: string) => void
  runBulkToggle: (action: () => void) => void
  treeSort: TreeSort
  branchSorts: ReadonlyMap<string, TreeSort>
  trimmedFilter: string
  hooks: PageTreeControllerHooks
}

export interface UseTreeMovesResult {
  clipboard: TreeClipboard | null
  clipboardRef: RefObject<TreeClipboard | null>
  cutIdsSet: ReadonlySet<string>
  clearClipboard: () => void
  cutIdsToClipboard: (ids: string[]) => void
  pasteClipboard: (destinationId: string | null) => Promise<void>
  hierarchyTargetIds: () => string[]
  applyHierarchyMove: (direction: 'indent' | 'outdent') => Promise<void>
  handleMove: (args: { dragIds: string[]; parentId: string | null; index: number }) => Promise<void>
}

/**
 * Owns tree move orchestration: drag-and-drop, atomic keyboard indent/outdent
 * (`preserveSubtrees: false`), internal cut/paste clipboard, and one shared
 * fail-closed `executeMoves` dispatcher.
 */
export function useTreeMoves({
  treeRef,
  pagesRef,
  pageById,
  pageByIdRef,
  descendantCheckerRef,
  activePageIdRef,
  forestRef,
  isPureManualRef,
  getManualOrder,
  getSelectedIds,
  clearSelection,
  expandPage,
  runBulkToggle,
  treeSort,
  branchSorts,
  trimmedFilter,
  hooks
}: UseTreeMovesParams): UseTreeMovesResult {
  const [clipboard, setClipboard] = useState<TreeClipboard | null>(null)
  const clipboardRef = useRef<TreeClipboard | null>(null)
  clipboardRef.current = clipboard

  const cutIdsSet = useMemo(() => new Set(clipboard?.ids ?? []), [clipboard])

  const clearClipboard = useCallback((): void => {
    setClipboard(null)
  }, [])

  // Prune cut clipboard entries that no longer exist after refreshes or deletes.
  useEffect(() => {
    setClipboard((prev) => {
      if (!prev) return prev
      const next = prev.ids.filter((id) => pageById.has(id))
      if (next.length === prev.ids.length) return prev
      return next.length === 0 ? null : { ...prev, ids: next }
    })
  }, [pageById])

  const moveInFlightRef = useRef(false)

  // Single shared move executor: 1 move -> onDropMove; >1 moves -> fail-closed onDropMoves.
  // Drops overlapping invocations (e.g. keyboard auto-repeat) while a move is in flight.
  const executeMoves = useCallback(
    async (
      moves: BatchMovePageInput[],
      options?: { preserveSubtrees?: boolean }
    ): Promise<'ok' | 'failed' | 'skipped'> => {
      if (moves.length === 0 || moveInFlightRef.current) return 'skipped'
      moveInFlightRef.current = true
      try {
        if (moves.length === 1) {
          const only = moves[0]
          if (only === undefined) return 'skipped'
          return (await hooks.onDropMove(only.id, only.newParentId, only.newPosition))
            ? 'ok'
            : 'failed'
        }
        if (!hooks.onDropMoves) return 'failed'
        return (await hooks.onDropMoves(moves, options)) ? 'ok' : 'failed'
      } finally {
        moveInFlightRef.current = false
      }
    },
    [hooks]
  )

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
      if (moveInFlightRef.current) return
      const moves = planValidatedTreeDrop(
        {
          pages: pagesRef.current,
          pageById: pageByIdRef.current,
          isDescendant: descendantCheckerRef.current,
          treeSort,
          branchSorts,
          hasBatchMove: Boolean(hooks.onDropMoves),
          manualForest: isPureManualRef.current ? forestRef.current : undefined
        },
        dragIds,
        parentId,
        index
      )
      if (moves.length === 0) return
      if (parentId !== null) expandPage(parentId)
      const status = await executeMoves(moves)
      if (status === 'ok' && (moves.length > 1 || (treeRef.current?.selectedIds.size ?? 0) > 0)) {
        clearSelection()
      }
    },
    [
      pagesRef,
      pageByIdRef,
      descendantCheckerRef,
      treeSort,
      branchSorts,
      hooks.onDropMoves,
      isPureManualRef,
      forestRef,
      expandPage,
      executeMoves,
      treeRef,
      clearSelection
    ]
  )

  const hierarchyTargetIds = useCallback((): string[] => {
    const displayOrder = getManualOrder()
    const selected = new Set(getSelectedIds())
    const fromSelection = displayOrder.filter((id) => selected.has(id))
    if (fromSelection.length > 0) return fromSelection
    const focusedId = treeRef.current?.focusedNode?.id ?? activePageIdRef.current
    return focusedId !== null ? [focusedId] : []
  }, [getManualOrder, getSelectedIds, treeRef, activePageIdRef])

  const isManualMove = useCallback(
    (source: PageSummary, move: DropMove): boolean => {
      if (effectiveTreeSort(source.parentId ?? null, treeSort, branchSorts) !== 'manual') {
        return false
      }
      return effectiveTreeSort(move.newParentId, treeSort, branchSorts) === 'manual'
    },
    [treeSort, branchSorts]
  )

  const applyHierarchyMove = useCallback(
    async (direction: 'indent' | 'outdent'): Promise<void> => {
      if (moveInFlightRef.current) return
      const targets = hierarchyTargetIds()
      if (targets.length === 0) return

      const indentVisibleIds =
        direction === 'indent' && trimmedFilter.length > 0
          ? new Set((treeRef.current?.visibleNodes ?? []).map((n) => n.id))
          : undefined

      const ordered = direction === 'indent' ? [...targets].reverse() : targets
      let working = pagesRef.current
      const planned: BatchMovePageInput[] = []
      const expandTargets = new Set<string>()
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
        if (!isManualMove(source, move)) return
        const newPosition = move.newPosition ?? Number.MAX_SAFE_INTEGER
        planned.push({ id: move.pageId, newParentId: move.newParentId, newPosition })
        working = arrangeOptimisticMove(working, move.pageId, move.newParentId, newPosition)
        if (direction === 'indent' && move.newParentId !== null) {
          expandTargets.add(move.newParentId)
        }
      }

      if (planned.length === 0) return
      if (planned.length > 1 && !hooks.onDropMoves) return

      const status = await executeMoves(planned, { preserveSubtrees: false })
      if (status === 'skipped') return
      if (status === 'failed') {
        hooks.onRefreshPages?.()
        clearSelection()
        return
      }
      if (expandTargets.size > 0) {
        const tree = treeRef.current
        if (tree) {
          runBulkToggle(() => {
            for (const parentId of expandTargets) tree.open(parentId, false)
            tree.redrawList()
          })
        }
      }
      clearSelection()
    },
    [
      hierarchyTargetIds,
      trimmedFilter,
      treeRef,
      pagesRef,
      isManualMove,
      hooks,
      executeMoves,
      runBulkToggle,
      clearSelection
    ]
  )

  const cutIdsToClipboard = useCallback(
    (ids: string[]): void => {
      const byId = pageByIdRef.current
      const valid = ids.filter((id) => byId.has(id))
      if (valid.length === 0) return
      setClipboard({ ids: valid, mode: 'cut' })
    },
    [pageByIdRef]
  )

  const pasteClipboard = useCallback(
    async (destinationId: string | null): Promise<void> => {
      if (moveInFlightRef.current) return
      const clip = clipboardRef.current
      if (!clip) return
      const byId = pageByIdRef.current
      const checker = descendantCheckerRef.current
      const existing = clip.ids.filter((id) => byId.has(id))
      const deduped = new Set(dedupeAncestorIdsWithMap(byId, existing))
      const ordered = getManualOrder().filter((id) => deduped.has(id))
      if (ordered.length === 0) return
      if (destinationId !== null && ordered.some((id) => checker(id, destinationId))) return
      if (ordered.length > 1 && !hooks.onDropMoves) return

      if (destinationId !== null) expandPage(destinationId)
      const moves: BatchMovePageInput[] = ordered.map((id) => ({
        id,
        newParentId: destinationId,
        newPosition: Number.MAX_SAFE_INTEGER
      }))
      const status = await executeMoves(moves)
      if (status === 'skipped') return
      if (status === 'failed') {
        if (ordered.length === 1) hooks.onRefreshPages?.()
        return
      }
      setClipboard(null)
      clearSelection()
    },
    [
      pageByIdRef,
      descendantCheckerRef,
      getManualOrder,
      hooks,
      expandPage,
      executeMoves,
      clearSelection
    ]
  )

  return {
    clipboard,
    clipboardRef,
    cutIdsSet,
    clearClipboard,
    cutIdsToClipboard,
    pasteClipboard,
    hierarchyTargetIds,
    applyHierarchyMove,
    handleMove
  }
}
