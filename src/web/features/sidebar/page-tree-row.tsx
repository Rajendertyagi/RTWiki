import { useDndMonitor } from '@dnd-kit/core'
import { TextInput, UnstyledButton } from '@mantine/core'
import type { PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import {
  IconChevronRight,
  IconDots,
  IconPlus,
  IconScissors,
  IconTemplate
} from '@tabler/icons-react'
import {
  createContext,
  type JSX,
  type MouseEvent as ReactMouseEvent,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import {
  type CursorProps,
  DefaultContainer,
  type NodeApi,
  type NodeRendererProps,
  type RowRendererProps
} from 'react-arborist'
import {
  noteIdentityColorVar,
  pageIdentityIconElement
} from '../../components/page-identity-badge.js'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
import type { CSSVars } from '../../style-props.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'
import classes from './page-tree.module.css'
import type { ForestNode } from './tree-model.js'

/** Per-level indentation in pixels shared by Arborist `indent` and vertical guide lines. */
export const TREE_INDENT_PX = 16

/** Left padding inset before depth-0 chevron so rows align with the pinned Root row. */
const ROW_BASE_PAD_PX = 4

export interface TreeRenderContextValue {
  activePageId: string | null
  cutIds: ReadonlySet<string>
  filterTerm: string
  filterMode: 'hide' | 'dim'
  showBacklinkCounts: boolean
  showTreeGuides: boolean
  selectedDescendantMap: ReadonlyMap<string, number>
  filterMatchDescendantMap: ReadonlyMap<string, number>
  onOpenPage: (pageId: string) => void
  onCreateChild: (pageId: string) => void
  onOpenContextMenu: (pageId: string, x: number, y: number) => void
  onQuickEditPage: (pageId: string) => void
  onSchedulePrefetch: (pageId: string) => void
  onCancelPrefetch: (pageId: string) => void
  onRenameStart: (pageId: string) => void
  onRenameCancel: (pageId: string, restoreFocus?: boolean) => void
  onDragStateChange: (dragging: boolean) => void
}

export const TreeRenderContext = createContext<TreeRenderContextValue | null>(null)

/** Title-only match helper shared by hide and dim filter modes. */
export function titleOnlySearchMatch(node: NodeApi<ForestNode>, term: string): boolean {
  const q = term.trim().toLowerCase()
  if (q.length === 0) return true
  const title = (node.data.page.title || UI_TEXT.untitledPage).toLowerCase()
  return title.includes(q)
}

function HighlightedTitle({ title, query }: { title: string; query: string }): JSX.Element {
  const trimmed = query.trim()
  if (trimmed.length === 0) return <>{title}</>
  const lowerTitle = title.toLowerCase()
  const lowerQuery = trimmed.toLowerCase()
  const parts: JSX.Element[] = []
  let cursor = 0
  let key = 0
  while (cursor < title.length) {
    const idx = lowerTitle.indexOf(lowerQuery, cursor)
    if (idx < 0) {
      parts.push(<span key={key++}>{title.slice(cursor)}</span>)
      break
    }
    if (idx > cursor) {
      parts.push(<span key={key++}>{title.slice(cursor, idx)}</span>)
    }
    parts.push(
      <mark key={key++} className={classes.titleMark}>
        {title.slice(idx, idx + trimmed.length)}
      </mark>
    )
    cursor = idx + trimmed.length
  }
  return <>{parts}</>
}

function InlineRenameInput({ node }: { node: NodeApi<ForestNode> }): JSX.Element {
  const ctx = useContext(TreeRenderContext)
  const [draft, setDraft] = useState(node.data.page.title)
  const initialTitleRef = useRef(node.data.page.title)
  const inputRef = useRef<HTMLInputElement | null>(null)
  const committedRef = useRef(false)
  const onRenameStartRef = useRef(ctx?.onRenameStart)
  onRenameStartRef.current = ctx?.onRenameStart

  useEffect(() => {
    onRenameStartRef.current?.(node.id)
    const input = inputRef.current
    if (!input) return
    input.focus()
    input.select()
  }, [node.id])

  const commit = (restoreFocus: boolean): void => {
    if (committedRef.current) return
    committedRef.current = true
    const next = draft.trim()
    if (next.length === 0 || next === initialTitleRef.current) {
      ctx?.onRenameCancel(node.id, restoreFocus)
      node.reset()
    } else {
      node.submit(next)
    }
  }

  return (
    <div className={classes.renameBox}>
      <TextInput
        ref={inputRef}
        size="xs"
        value={draft}
        aria-label={UI_TEXT.renameAction}
        data-testid="tree-rename-input"
        classNames={{ input: classes.renameInput }}
        onClick={(event) => event.stopPropagation()}
        onChange={(event) => setDraft(event.currentTarget.value)}
        onBlur={() => commit(false)}
        onKeyDown={(event) => {
          event.stopPropagation()
          if (event.nativeEvent.isComposing || event.keyCode === 229) return
          if (event.key === 'Enter') {
            event.preventDefault()
            commit(true)
          } else if (event.key === 'Escape') {
            event.preventDefault()
            committedRef.current = true
            ctx?.onRenameCancel(node.id, true)
            node.reset()
          }
        }}
      />
    </div>
  )
}

/**
 * Custom Arborist row wrapper (`[role="treeitem"]`).
 *
 * Applies Phase 2 guardrail #1: overrides `RowViewInner`'s inline
 * `minWidth: "max-content"` without `!important` so titles truncate cleanly
 * with ellipsis at narrow sidebar widths, and attaches stable `data-page-id`
 * and state attributes directly onto `[role="treeitem"]`.
 */
export function TreeRow({
  node,
  attrs,
  innerRef,
  children
}: RowRendererProps<ForestNode>): JSX.Element {
  const ctx = useContext(TreeRenderContext)
  const hasChildren = (node.children?.length ?? 0) > 0
  const isActive = ctx?.activePageId === node.id
  const isCut = ctx?.cutIds.has(node.id) ?? false
  const isDimmed =
    ctx !== null &&
    ctx.filterMode === 'dim' &&
    ctx.filterTerm.trim().length > 0 &&
    !titleOnlySearchMatch(node, ctx.filterTerm)

  const rowStyle = {
    ...attrs.style,
    minWidth: 0,
    width: '100%',
    overflow: 'hidden'
  }

  return (
    <div
      {...attrs}
      role="treeitem"
      tabIndex={attrs.tabIndex ?? -1}
      ref={innerRef}
      className={[attrs.className, classes.treeRow].filter(Boolean).join(' ')}
      style={rowStyle}
      data-page-id={node.id}
      data-active={isActive ? 'true' : undefined}
      data-selected={node.isSelected ? 'true' : undefined}
      data-cut={isCut ? 'true' : undefined}
      data-dimmed={isDimmed ? 'true' : undefined}
      data-has-children={hasChildren ? 'true' : undefined}
      data-open={hasChildren && node.isOpen ? 'true' : undefined}
      data-focused={node.isFocused ? 'true' : undefined}
      data-drop-inside={node.willReceiveDrop ? 'true' : undefined}
      data-dragging={node.isDragging ? 'true' : undefined}
      aria-expanded={hasChildren ? node.isOpen : undefined}
      aria-current={isActive ? 'page' : undefined}
      aria-selected={node.isSelected}
    >
      {children}
    </div>
  )
}

/** Sibling insertion hairline indicator during drag-and-drop. */
export function TreeDropCursor({ top, left }: CursorProps): JSX.Element {
  return (
    <div
      className={classes.dropCursor}
      style={{ '--rtwiki-cursor-top': `${top}px`, '--rtwiki-cursor-left': `${left}px` } as CSSVars}
      data-testid="tree-drop-cursor"
    >
      <span className={classes.dropCursorDot} />
    </div>
  )
}

/** Declarative page-tree node body rendered inside {@link TreeRow}. */
export function TreeNode({ node, dragHandle }: NodeRendererProps<ForestNode>): JSX.Element {
  const ctx = useContext(TreeRenderContext)
  const page = node.data.page
  const title = page.title || UI_TEXT.untitledPage
  const childCount = node.children?.length ?? 0
  const hasChildren = childCount > 0
  const isCollapsedParent = hasChildren && !node.isOpen
  const filterActive = (ctx?.filterTerm.trim().length ?? 0) > 0

  const selectedInside = isCollapsedParent ? (ctx?.selectedDescendantMap.get(node.id) ?? 0) : 0
  const filterMatchesInside =
    isCollapsedParent && filterActive ? (ctx?.filterMatchDescendantMap.get(node.id) ?? 0) : 0

  const backlinkCount = ctx?.showBacklinkCounts ? (page.backlinkCount ?? 0) : 0
  const identityColor = noteIdentityColorVar(page.color)

  const handleRowClick = (event: ReactMouseEvent<HTMLDivElement>): void => {
    event.stopPropagation()
    node.focus()
    if (event.ctrlKey || event.metaKey) {
      if (node.isSelected) node.deselect()
      else node.selectMulti()
      return
    }
    if (event.shiftKey) {
      node.selectContiguous()
      return
    }
    if (node.tree.selectedIds.size > 0) {
      node.tree.deselectAll()
    }
    ctx?.onOpenPage(node.id)
  }

  const handleContextMenu = (event: ReactMouseEvent<HTMLDivElement>): void => {
    event.preventDefault()
    event.stopPropagation()
    if (event.ctrlKey || event.metaKey) {
      ctx?.onQuickEditPage(node.id)
      return
    }
    ctx?.onOpenContextMenu(node.id, event.clientX, event.clientY)
  }

  const indentLeft = ROW_BASE_PAD_PX + node.level * TREE_INDENT_PX
  const guideOffsets: number[] = []
  if (ctx?.showTreeGuides && node.level > 0) {
    for (let depth = 0; depth < node.level; depth++) {
      guideOffsets.push(ROW_BASE_PAD_PX + depth * TREE_INDENT_PX + 10)
    }
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: parent TreeRow owns role="treeitem" and keyboard navigation
    // biome-ignore lint/a11y/useKeyWithClickEvents: keyboard activation is handled at the tree level
    <div
      ref={dragHandle}
      className={classes.rowInner}
      style={
        {
          '--rtwiki-row-indent': `${indentLeft}px`,
          '--rtwiki-identity-color': identityColor ?? 'currentColor'
        } as CSSVars
      }
      onClick={handleRowClick}
      onContextMenu={handleContextMenu}
      onPointerEnter={() => ctx?.onSchedulePrefetch(node.id)}
      onPointerLeave={() => ctx?.onCancelPrefetch(node.id)}
    >
      {guideOffsets.map((leftPx) => (
        <span
          key={leftPx}
          className={classes.guideLine}
          style={{ '--rtwiki-guide-left': `${leftPx}px` } as CSSVars}
          aria-hidden="true"
          data-testid="tree-guide-line"
        />
      ))}

      {hasChildren ? (
        <UnstyledButton
          type="button"
          className={classes.expanderBtn}
          tabIndex={-1}
          aria-label={node.isOpen ? UI_TEXT.treeCollapseSubtree : UI_TEXT.treeExpandSubtree}
          data-testid="tree-expander"
          onClick={(event) => {
            event.stopPropagation()
            node.toggle()
          }}
        >
          <IconChevronRight
            size={14}
            stroke={2}
            className={[classes.expanderChevron, node.isOpen ? classes.expanderChevronOpen : '']
              .filter(Boolean)
              .join(' ')}
          />
        </UnstyledButton>
      ) : (
        <span className={classes.expanderSpacer} aria-hidden="true" />
      )}

      <span className={classes.pageIcon} aria-hidden="true">
        {pageIdentityIconElement(page.pageType, page.icon, 16)}
      </span>

      {node.isEditing ? (
        <InlineRenameInput node={node} />
      ) : (
        <span className={classes.title} title={title} data-testid="tree-row-title">
          <HighlightedTitle title={title} query={ctx?.filterTerm ?? ''} />
        </span>
      )}

      {page.isTemplate ? (
        <span className={classes.flagBadge} title={UI_TEXT.markAsTemplate} aria-hidden="true">
          <IconTemplate size={13} stroke={1.75} />
        </span>
      ) : null}

      {page.isSnippet ? (
        <span className={classes.flagBadge} title={UI_TEXT.markAsSnippet} aria-hidden="true">
          <IconScissors size={13} stroke={1.75} />
        </span>
      ) : null}

      {selectedInside > 0 ? (
        <span
          role="status"
          className={classes.treeBadge}
          data-badge-kind="selection"
          title={UI_TEXT.selectionBadgeLabel.replace('{count}', String(selectedInside))}
          aria-label={UI_TEXT.selectionBadgeLabel.replace('{count}', String(selectedInside))}
        >
          {selectedInside}
        </span>
      ) : filterMatchesInside > 0 ? (
        <span
          role="status"
          className={classes.treeBadge}
          data-badge-kind="filter"
          title={UI_TEXT.filterMatchBadgeLabel.replace('{count}', String(filterMatchesInside))}
          aria-label={UI_TEXT.filterMatchBadgeLabel.replace('{count}', String(filterMatchesInside))}
        >
          {filterMatchesInside}
        </span>
      ) : isCollapsedParent ? (
        <span className={classes.childCount} data-testid="tree-child-count" aria-hidden="true">
          {childCount}
        </span>
      ) : null}

      {backlinkCount > 0 ? (
        <span
          role="status"
          className={classes.backlinkCount}
          data-testid="tree-backlink-count"
          title={UI_TEXT.backlinkCountLabel.replace('{count}', String(backlinkCount))}
          aria-label={UI_TEXT.backlinkCountLabel.replace('{count}', String(backlinkCount))}
        >
          {backlinkCount}
        </span>
      ) : null}

      <div className={classes.rowActions}>
        <UnstyledButton
          type="button"
          className={classes.rowActionBtn}
          tabIndex={-1}
          aria-label={UI_TEXT.createChildAction.replace('{title}', title)}
          title={UI_TEXT.createChildAction.replace('{title}', title)}
          data-testid="tree-row-create"
          onClick={(event) => {
            event.stopPropagation()
            ctx?.onCreateChild(node.id)
          }}
        >
          <IconPlus size={14} stroke={2} />
        </UnstyledButton>
        <UnstyledButton
          type="button"
          className={classes.rowActionBtn}
          tabIndex={-1}
          aria-label={UI_TEXT.rowActionsLabel.replace('{title}', title)}
          title={UI_TEXT.rowActionsLabel.replace('{title}', title)}
          data-testid="tree-row-actions"
          onClick={(event) => {
            event.stopPropagation()
            const rect = event.currentTarget.getBoundingClientRect()
            ctx?.onOpenContextMenu(node.id, rect.right, rect.bottom)
          }}
        >
          <IconDots size={14} stroke={2} />
        </UnstyledButton>
      </div>
    </div>
  )
}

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

/** Subscribes to Arborist's internal `@dnd-kit` context without creating another DnD host. */
export function PageTreeContainer(): JSX.Element {
  const ctx = useContext(TreeRenderContext)
  const onDragStateChangeRef = useRef(ctx?.onDragStateChange)
  onDragStateChangeRef.current = ctx?.onDragStateChange
  const monitor = useMemo(
    () => ({
      onDragStart: () => onDragStateChangeRef.current?.(true),
      onDragEnd: () => onDragStateChangeRef.current?.(false),
      onDragCancel: () => onDragStateChangeRef.current?.(false)
    }),
    []
  )
  useDndMonitor(monitor)
  return <DefaultContainer />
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

/** Builds flat move-target options for the Move To context submenu. */
export function buildMoveTargets(pages: PageSummary[]): Array<{ id: string; label: string }> {
  return [...pages]
    .sort((a, b) => a.position - b.position)
    .map((page) => ({
      id: page.id,
      label: `${page.title || UI_TEXT.untitledPage} (${pageTypeLabel(page.pageType)})`
    }))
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
