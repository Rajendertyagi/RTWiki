import type { PageType } from '@rtwiki/shared/contracts/pages'
import { type RefObject, useEffect, useMemo, useRef } from 'react'
import type { NodeApi, TreeApi } from 'react-arborist'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'
import type { MoveTarget } from './page-tree-types.js'
import type { ForestNode } from './tree-model.js'

/** Collects all parent node ids (nodes with at least one child) in a subtree. */
export function collectParentIds(
  roots: readonly NodeApi<ForestNode>[] | null | undefined
): string[] {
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

/** Maps a context-menu action (new / after / child prefix) to its page type. */
export function typeFromAction(action: string): PageType | null {
  for (const prefix of ['after', 'child', 'new'] as const) {
    if (!action.startsWith(prefix)) continue
    const rest = action.slice(prefix.length)
    if (rest.length === 0) continue
    const candidate = `${rest.charAt(0).toLowerCase()}${rest.slice(1)}`
    if (candidate in PAGE_TYPE_REGISTRY) return candidate as PageType
  }
  return null
}

export interface BuildMoveTargetsOptions {
  /** Excludes this page and its entire subtree from the returned targets. */
  excludeSubtreeId?: string | null
  /** Excludes this page (typically the current parent) while still visiting its children. */
  excludeParentId?: string | null
}

/**
 * Formats a bounded ancestor breadcrumb in O(1) time and memory regardless of
 * tree depth: up to 3 ancestors verbatim (`A / B / C`), deeper paths capped as
 * `Root / … / Grandparent / Parent`.
 */
function formatBoundedAncestorPath(
  depth: number,
  rootTitle: string | undefined,
  prevTitle: string | undefined,
  parentTitle: string | undefined
): string | undefined {
  if (depth <= 0 || parentTitle === undefined) return undefined
  if (depth === 1) return parentTitle
  if (depth === 2) return `${prevTitle} / ${parentTitle}`
  if (depth === 3) return `${rootTitle} / ${prevTitle} / ${parentTitle}`
  return `${rootTitle} / … / ${prevTitle} / ${parentTitle}`
}

/**
 * Builds depth-first move-target options from an already-memoized forest with
 * bounded O(1)-per-node ancestor paths. Intended to run lazily only when a
 * page context menu is open.
 */
export function buildMoveTargets(
  forest: readonly ForestNode[],
  options?: BuildMoveTargetsOptions
): MoveTarget[] {
  const excludeSubtreeId = options?.excludeSubtreeId ?? null
  const excludeParentId = options?.excludeParentId ?? null
  const targets: MoveTarget[] = []
  const stack: Array<{
    node: ForestNode
    depth: number
    rootTitle: string | undefined
    prevTitle: string | undefined
    parentTitle: string | undefined
  }> = []
  for (let i = forest.length - 1; i >= 0; i--) {
    const root = forest[i]
    if (root) {
      stack.push({
        node: root,
        depth: 0,
        rootTitle: undefined,
        prevTitle: undefined,
        parentTitle: undefined
      })
    }
  }
  while (stack.length > 0) {
    const current = stack.pop()
    if (!current) continue
    const id = current.node.page.id
    if (id === excludeSubtreeId) continue
    const title = current.node.page.title || UI_TEXT.untitledPage
    if (id !== excludeParentId) {
      const label = `${title} (${pageTypeLabel(current.node.page.pageType)})`
      const path = formatBoundedAncestorPath(
        current.depth,
        current.rootTitle,
        current.prevTitle,
        current.parentTitle
      )
      targets.push({
        id,
        label,
        ...(path !== undefined ? { path } : {}),
        searchText: (path !== undefined ? `${label} ${path}` : label).toLowerCase()
      })
    }
    if (current.node.children.length > 0) {
      const nextDepth = current.depth + 1
      const nextRootTitle = current.depth === 0 ? title : current.rootTitle
      const nextPrevTitle = current.parentTitle
      for (let i = current.node.children.length - 1; i >= 0; i--) {
        const child = current.node.children[i]
        if (child) {
          stack.push({
            node: child,
            depth: nextDepth,
            rootTitle: nextRootTitle,
            prevTitle: nextPrevTitle,
            parentTitle: title
          })
        }
      }
    }
  }
  return targets
}

/** Restores DOM focus after Arborist's `submit()`/`reset()` teardown, cleaning up on unmount. */
export function usePostEditFocusRestore(
  isEditing: () => boolean,
  getContainer: () => HTMLElement | null,
  restoreFocus: (pageId: string) => void
): (pageId: string) => void {
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const frameRef = useRef<number | null>(null)
  const latestRef = useRef({ isEditing, getContainer, restoreFocus })
  latestRef.current = { isEditing, getContainer, restoreFocus }
  useEffect(
    () => () => {
      if (timerRef.current !== null) clearTimeout(timerRef.current)
      if (frameRef.current !== null) cancelAnimationFrame(frameRef.current)
    },
    []
  )
  return useMemo(
    () => (pageId: string) => {
      if (timerRef.current !== null) clearTimeout(timerRef.current)
      if (frameRef.current !== null) cancelAnimationFrame(frameRef.current)
      timerRef.current = setTimeout(() => {
        timerRef.current = null
        frameRef.current = requestAnimationFrame(() => {
          frameRef.current = null
          const cur = latestRef.current
          if (cur.isEditing()) return
          const active = document.activeElement
          if (!active || active === document.body || cur.getContainer()?.contains(active)) {
            cur.restoreFocus(pageId)
          }
        })
      }, 0)
    },
    []
  )
}

/** Applies late-arriving session-restored expansion once after `<PageTree>` mounts. */
export function useSeedExpandedIds(
  seedExpandedIds: ReadonlySet<string> | undefined,
  treeRef: RefObject<TreeApi<ForestNode> | null>,
  suppressToggleEmitRef: RefObject<boolean>
): Record<string, boolean> {
  const initialOpenStateRef = useRef<Record<string, boolean> | null>(null)
  if (initialOpenStateRef.current === null) {
    const map: Record<string, boolean> = {}
    if (seedExpandedIds) {
      for (const id of seedExpandedIds) map[id] = true
    }
    initialOpenStateRef.current = map
  }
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
      for (const id of seedExpandedIds) tree.open(id, false)
      tree.redrawList()
    } finally {
      suppressToggleEmitRef.current = false
    }
  }, [seedExpandedIds, treeRef, suppressToggleEmitRef])
  return initialOpenStateRef.current
}

/** Clears selection when filter changes and restores scrollTop when cleared; preserves cut clipboard. */
export function useFilterScrollRestore(
  trimmedFilter: string,
  containerRef: RefObject<HTMLDivElement | null>,
  treeRef: RefObject<TreeApi<ForestNode> | null>,
  onFilterClearSelection: () => void
): void {
  const prevFilterRef = useRef(trimmedFilter)
  const lastUnfilteredScrollTopRef = useRef(0)
  const preFilterScrollTopRef = useRef<number | null>(null)
  const restoreFrameRef = useRef<number | null>(null)
  const onFilterClearSelectionRef = useRef(onFilterClearSelection)
  onFilterClearSelectionRef.current = onFilterClearSelection

  // Track unfiltered scrollTop live so filtering captures the pre-clamp offset
  // before react-window shrinks the virtualized list on searchTerm change.
  useEffect(() => {
    if (trimmedFilter.length > 0) return
    const scroller = containerRef.current?.querySelector<HTMLElement>('.rtwiki-scroll') ?? null
    if (!scroller) return
    lastUnfilteredScrollTopRef.current = scroller.scrollTop
    const onScroll = (): void => {
      lastUnfilteredScrollTopRef.current = scroller.scrollTop
    }
    scroller.addEventListener('scroll', onScroll, { passive: true })
    return () => scroller.removeEventListener('scroll', onScroll)
  }, [trimmedFilter, containerRef])

  useEffect(() => {
    const prev = prevFilterRef.current
    if (prev === trimmedFilter) return
    prevFilterRef.current = trimmedFilter
    const scroller = containerRef.current?.querySelector<HTMLElement>('.rtwiki-scroll') ?? null
    if (prev.length === 0 && trimmedFilter.length > 0) {
      preFilterScrollTopRef.current =
        lastUnfilteredScrollTopRef.current > 0
          ? lastUnfilteredScrollTopRef.current
          : scroller
            ? scroller.scrollTop
            : null
    }
    if (trimmedFilter.length > 0) {
      const tree = treeRef.current
      if (tree && tree.selectedIds.size > 0) tree.deselectAll()
      onFilterClearSelectionRef.current()
    } else if (prev.length > 0 && preFilterScrollTopRef.current !== null) {
      const savedTop = preFilterScrollTopRef.current
      preFilterScrollTopRef.current = null
      if (restoreFrameRef.current !== null) {
        cancelAnimationFrame(restoreFrameRef.current)
      }
      restoreFrameRef.current = requestAnimationFrame(() => {
        restoreFrameRef.current = null
        const el = containerRef.current?.querySelector<HTMLElement>('.rtwiki-scroll') ?? null
        if (el) el.scrollTop = savedTop
      })
    }
    return () => {
      if (restoreFrameRef.current !== null) {
        cancelAnimationFrame(restoreFrameRef.current)
        restoreFrameRef.current = null
      }
    }
  }, [trimmedFilter, containerRef, treeRef])
}
