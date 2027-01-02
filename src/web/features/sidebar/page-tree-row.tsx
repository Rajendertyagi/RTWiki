import { useDndMonitor } from '@dnd-kit/core'
import { TextInput, UnstyledButton } from '@mantine/core'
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
  type RefObject,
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
import { UI_TEXT } from '../../config/index.js'
import type { CSSVars } from '../../style-props.js'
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
  selectionAnchorRef: RefObject<string | null>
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

  const backlinkCount = ctx?.showBacklinkCounts ? (node.data.page.backlinkCount ?? 0) : 0
  const rowAriaLabel =
    backlinkCount > 0
      ? `${node.data.page.title || UI_TEXT.untitledPage}, ${UI_TEXT.backlinkCountLabel.replace('{count}', String(backlinkCount))}`
      : undefined

  return (
    <div
      {...attrs}
      id={`tree-row-${node.id}`}
      role="treeitem"
      tabIndex={attrs.tabIndex ?? -1}
      ref={innerRef}
      className={[attrs.className, classes.treeRow].filter(Boolean).join(' ')}
      style={rowStyle}
      aria-label={rowAriaLabel}
      data-page-id={node.id}
      data-active={isActive ? 'true' : 'false'}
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
    if (event.shiftKey) {
      const visible = node.tree.visibleNodes
      const anchorId =
        ctx?.selectionAnchorRef.current ??
        node.tree.mostRecentNode?.id ??
        node.tree.focusedNode?.id ??
        node.id
      const aIdx = visible.findIndex((n) => n.id === anchorId)
      const bIdx = visible.findIndex((n) => n.id === node.id)
      const rangeIds =
        aIdx >= 0 && bIdx >= 0
          ? visible.slice(Math.min(aIdx, bIdx), Math.max(aIdx, bIdx) + 1).map((n) => n.id)
          : [node.id]
      const nextIds =
        event.ctrlKey || event.metaKey
          ? Array.from(new Set([...node.tree.selectedIds, ...rangeIds]))
          : rangeIds
      if (ctx) ctx.selectionAnchorRef.current = anchorId
      node.tree.setSelection({ ids: nextIds, anchor: anchorId, mostRecent: node.id })
      return
    }
    if (event.ctrlKey || event.metaKey) {
      if (node.isSelected) node.deselect()
      else node.selectMulti()
      if (ctx) ctx.selectionAnchorRef.current = node.id
      node.focus()
      return
    }
    if (ctx) ctx.selectionAnchorRef.current = node.id
    if (node.tree.selectedIds.size > 0) {
      node.tree.setSelection({ ids: [], anchor: node.id, mostRecent: node.id })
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
      onMouseDown={(event) => {
        if (event.shiftKey) event.preventDefault()
      }}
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

      <span className={classes.pageIcon} data-testid="tree-page-icon" aria-hidden="true">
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
        <span
          className={classes.flagBadge}
          data-testid="tree-template-badge"
          title={UI_TEXT.markAsTemplate}
          aria-hidden="true"
        >
          <IconTemplate size={13} stroke={1.75} />
        </span>
      ) : null}

      {page.isSnippet ? (
        <span
          className={classes.flagBadge}
          data-testid="tree-snippet-badge"
          title={UI_TEXT.markAsSnippet}
          aria-hidden="true"
        >
          <IconScissors size={13} stroke={1.75} />
        </span>
      ) : null}

      {selectedInside > 0 ? (
        <span
          role="status"
          className={classes.treeBadge}
          data-testid="tree-selection-badge"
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
          data-testid="tree-filter-badge"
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
          className={classes.backlinkCount}
          data-testid="tree-backlink-count"
          aria-hidden="true"
          title={UI_TEXT.backlinkCountLabel.replace('{count}', String(backlinkCount))}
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
            if (event.detail > 1) return
            ctx?.onCreateChild(node.id)
          }}
          onDoubleClick={(event) => {
            event.stopPropagation()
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
          data-testid="tree-row-action"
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
