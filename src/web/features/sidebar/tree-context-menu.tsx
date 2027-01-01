import { Kbd, Menu } from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import {
  IconArrowDown,
  IconArrowDownLeft,
  IconArrowsSort,
  IconArrowUp,
  IconChartArea,
  IconCheck,
  IconClipboard,
  IconCode,
  IconCopy,
  IconCornerDownRight,
  IconEdit,
  IconExternalLink,
  IconFile,
  IconFileExport,
  IconFileImport,
  IconFileText,
  IconFoldDown,
  IconFolder,
  IconFoldUp,
  IconMarkdown,
  IconPencil,
  IconPlayerPlay,
  IconScissors,
  IconTemplate,
  IconTrash
} from '@tabler/icons-react'
import type { CSSProperties } from 'react'
import { useEffect, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'
import type { TreeSort } from '../workspace/layout-preferences.js'
import type { MoveTarget } from './page-tree.js'
import classes from './page-tree.module.css'
import { TREE_SORT_KEYS, TREE_SORT_LABELS } from './tree-model.js'

export type TreeContextMenuState =
  | { kind: 'root'; x: number; y: number }
  | {
      kind: 'page'
      pageId: string
      /**
       * Ids the menu targets, snapshotted when it opened (the whole
       * multi-selection when the right-clicked row is selected, else just
       * that row). Above one id the single-page-only items (Rename,
       * Duplicate, Move to…, Move up/down, Template/Snippet, Export) are
       * disabled and Delete carries a counted label, because those actions
       * would otherwise silently act on the one right-clicked row while
       * Cut/Delete act on the whole selection.
       */
      pageIds?: string[]
      x: number
      y: number
    }

interface TreeContextMenuProps {
  menu: TreeContextMenuState | null
  /** Page type of the target page (page menus only); gates export options. */
  pageType?: PageType | null
  /** Current template marking of the target page; drives the check-state item. */
  isTemplate?: boolean
  /** Current snippet marking of the target page; drives the check-state item. */
  isSnippet?: boolean
  /**
   * Effective display sort for the target page's children (plan Phase 12):
   * its per-branch override when set, else the global sort. Drives the
   * check mark in the "Sort children by" submenu.
   */
  branchSort?: TreeSort
  /**
   * True while the target page's sibling branch is sorted by anything other
   * than Manual (plan Phase 12): Move up/down are disabled because their
   * positional math assumes manual order.
   */
  positionalMovesDisabled?: boolean
  /**
   * True while the internal cut clipboard is empty (plan Phase 13):
   * the Paste item is disabled because there is nothing to paste.
   */
  pasteDisabled?: boolean
  moveTargets: MoveTarget[]
  onAction: (action: string) => void
  onDismiss: () => void
  /** Opens the OS file picker for a Markdown import (root menu). */
  onRequestImport?: () => void
  /** Exports the target page (page menu). */
  onExportPage?: (pageId: string) => void
}

interface TypeItem {
  action: string
  label: string
  icon: typeof IconFileText
  /** Optional keyboard shortcut hint shown on the right (e.g. "Ctrl+Enter"). */
  shortcut?: string
}

// Platform-aware modifier label so hints read "⌘" on macOS, "Ctrl" elsewhere.
const isMac =
  typeof navigator !== 'undefined' &&
  /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || '')
const mod = isMac ? '⌘' : 'Ctrl'

const TYPE_ICONS: Record<string, typeof IconFileText> = {
  document: IconFileText,
  html: IconCode,
  markdown: IconMarkdown,
  diagram: IconChartArea,
  code: IconCode,
  file: IconFile,
  render: IconPlayerPlay
}

function capitalize(value: string): string {
  return value.length === 0 ? value : `${value.charAt(0).toUpperCase()}${value.slice(1)}`
}

function buildTypeItems(kind: 'after' | 'child'): ReadonlyArray<TypeItem> {
  const labelPrefix = kind === 'after' ? 'newAfter' : 'newChild'
  return Object.values(PAGE_TYPE_REGISTRY)
    .filter((meta) => meta.editor !== null)
    .map((meta) => {
      const cap = capitalize(meta.id)
      const labelKey = `${labelPrefix}${cap}Page` as keyof typeof UI_TEXT
      const shortcut =
        meta.id === 'rich' && kind === 'after'
          ? `${mod}+Shift+Enter`
          : meta.id === 'rich' && kind === 'child'
            ? `${mod}+Enter`
            : undefined
      return {
        action: `${kind}${cap}`,
        label: UI_TEXT[labelKey] ?? UI_TEXT[meta.labelKey],
        icon: TYPE_ICONS[meta.iconKey] ?? IconFileText,
        ...(shortcut ? { shortcut } : {})
      }
    })
}

const AFTER_ITEMS: ReadonlyArray<TypeItem> = buildTypeItems('after')
const CHILD_ITEMS: ReadonlyArray<TypeItem> = buildTypeItems('child')

// One general import entry: the file picker accepts every format the server's
// ingest pipeline supports, so no per-format menu items are needed.
const IMPORT_ITEMS: ReadonlyArray<TypeItem> = [
  { action: 'importFile', label: UI_TEXT.importFileLabel, icon: IconFileImport }
]

/**
 * RTWiki's portalled tree context menu built on Mantine's `Menu`.
 * Root space opens new-page/import actions; page rows open per-page and multi-selection actions.
 */
export function TreeContextMenu({
  menu,
  pageType,
  isTemplate = false,
  isSnippet = false,
  branchSort,
  positionalMovesDisabled = false,
  pasteDisabled = false,
  moveTargets,
  onAction,
  onDismiss,
  onRequestImport,
  onExportPage
}: TreeContextMenuProps): JSX.Element | null {
  const [query, setQuery] = useState('')
  const [sortSubOpen, setSortSubOpen] = useState(false)

  // Reset transient submenu/search state whenever the menu identity changes.
  // biome-ignore lint/correctness/useExhaustiveDependencies: stable setters
  useEffect(() => {
    setQuery('')
    setSortSubOpen(false)
  }, [menu, setQuery, setSortSubOpen])

  if (menu === null) return null

  const anchorStyle: CSSProperties = {
    position: 'fixed',
    left: menu.x,
    top: menu.y,
    width: 0,
    height: 0
  }

  const trimmed = query.trim().toLowerCase()
  const filteredTargets =
    trimmed.length === 0
      ? moveTargets
      : moveTargets.filter((target) => target.label.toLowerCase().includes(trimmed))
  const visibleTargets = filteredTargets.slice(0, 50)

  const renderTypeItems = (items: ReadonlyArray<TypeItem>): JSX.Element => (
    <>
      {items.map((item) => (
        <Menu.Item
          key={item.action}
          leftSection={<item.icon size={16} />}
          rightSection={item.shortcut ? <Kbd>{item.shortcut}</Kbd> : undefined}
          onClick={() => onAction(item.action)}
        >
          {item.label}
        </Menu.Item>
      ))}
    </>
  )

  // Import is a submenu so future sources can slot in without changing the layout.
  const renderImportSubmenu = (): JSX.Element => (
    <Menu.Sub openDelay={0} closeDelay={150} transitionProps={{ duration: 0 }} safeAreaPolygon>
      <Menu.Sub.Target>
        <Menu.Sub.Item leftSection={<IconFileImport size={16} />}>
          {UI_TEXT.importSubmenu}
        </Menu.Sub.Item>
      </Menu.Sub.Target>
      <Menu.Sub.Dropdown>
        {IMPORT_ITEMS.map((item) => (
          <Menu.Item
            key={item.action}
            leftSection={<item.icon size={16} />}
            onClick={() => onRequestImport?.()}
          >
            {item.label}
          </Menu.Item>
        ))}
      </Menu.Sub.Dropdown>
    </Menu.Sub>
  )

  const isRoot = menu.kind === 'root'
  const pageId = menu.kind === 'page' ? menu.pageId : null
  // Multi-selection snapshot (see TreeContextMenuState.pageIds): single-page
  // items disable and Delete counts, so the menu never promises one page
  // while acting on another set.
  const multiPageCount = menu.kind === 'page' ? (menu.pageIds?.length ?? 1) : 1
  const isMultiSelection = multiPageCount > 1
  const singlePageOnlyDisabled = isRoot || isMultiSelection

  // The root of the tree is not a page, so the page-only actions (open,
  // rename, duplicate, delete, move, export) have no target and are shown
  // disabled. The creation submenus and Import stay live: their actions route
  // through onCreateRoot, so "Insert child note" / "Insert note after" create
  // top-level pages and Import opens the Markdown picker — identical to a node.
  // Paste is the exception among the clipboard actions: root paste is
  // implemented (it moves the cut pages to the root), so it stays live
  // whenever the clipboard is armed; Cut remains page-only.
  const renderPageItems = (): JSX.Element => (
    <>
      <Menu.Item
        leftSection={<IconExternalLink size={16} />}
        disabled={isRoot}
        onClick={() => onAction('open')}
      >
        {UI_TEXT.openAction}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconPencil size={16} />}
        // The shortcut rides in the native title, not a Kbd: a two-line Kbd
        // wrapped both it and the label in the shared 220px menu.
        title={`${mod}+Right click`}
        disabled={isRoot}
        onClick={() => onAction('quickEdit')}
      >
        {UI_TEXT.quickEditLabel}
      </Menu.Item>
      <Menu.Sub openDelay={0} closeDelay={150} transitionProps={{ duration: 0 }} safeAreaPolygon>
        <Menu.Sub.Target>
          <Menu.Sub.Item leftSection={<IconArrowDownLeft size={16} />} disabled={isRoot}>
            {UI_TEXT.newAfterSubmenu}
          </Menu.Sub.Item>
        </Menu.Sub.Target>
        <Menu.Sub.Dropdown>{renderTypeItems(AFTER_ITEMS)}</Menu.Sub.Dropdown>
      </Menu.Sub>
      <Menu.Sub openDelay={0} closeDelay={150} transitionProps={{ duration: 0 }} safeAreaPolygon>
        <Menu.Sub.Target>
          <Menu.Sub.Item leftSection={<IconCornerDownRight size={16} />}>
            {UI_TEXT.newChildSubmenu}
          </Menu.Sub.Item>
        </Menu.Sub.Target>
        <Menu.Sub.Dropdown>{renderTypeItems(CHILD_ITEMS)}</Menu.Sub.Dropdown>
      </Menu.Sub>
      <Menu.Item
        leftSection={<IconEdit size={16} />}
        rightSection={<Kbd>F2</Kbd>}
        disabled={singlePageOnlyDisabled}
        onClick={() => onAction('rename')}
      >
        {UI_TEXT.renameAction}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconCopy size={16} />}
        rightSection={<Kbd>{`${mod}+D`}</Kbd>}
        disabled={singlePageOnlyDisabled}
        onClick={() => onAction('duplicate')}
      >
        {UI_TEXT.duplicateAction}
      </Menu.Item>
      {/* Internal cut/paste (plan Phase 13): mirrors Ctrl+X / Ctrl+V.
          Cut targets the same id set as Delete (the whole selection
          when the menu opened on a selected row); Paste moves the
          clipboard into this page. Mantine's Menu.Item hardcodes
          role="menuitem", so no aria-checked is used anywhere in this
          menu — check state is shown by the check icon alone. */}
      <Menu.Item
        leftSection={<IconScissors size={16} />}
        rightSection={<Kbd>{`${mod}+X`}</Kbd>}
        disabled={isRoot}
        data-testid="tree-cut"
        onClick={() => onAction('cut')}
      >
        {UI_TEXT.cutAction}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconClipboard size={16} />}
        rightSection={<Kbd>{`${mod}+V`}</Kbd>}
        disabled={pasteDisabled}
        data-testid="tree-paste"
        onClick={() => onAction('paste')}
      >
        {UI_TEXT.pasteAction}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconFoldUp size={16} />}
        disabled={isRoot}
        data-testid="tree-expand-subtree"
        onClick={() => onAction('expandSubtree')}
      >
        {UI_TEXT.treeExpandSubtree}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconFoldDown size={16} />}
        disabled={isRoot}
        data-testid="tree-collapse-subtree"
        onClick={() => onAction('collapseSubtree')}
      >
        {UI_TEXT.treeCollapseSubtree}
      </Menu.Item>
      {/* Per-branch display sort (plan Phase 12, Q14 session-only): sets an
          override for this page's children; the check mark shows the
          effective sort (override ?? global). */}
      <Menu.Sub
        opened={sortSubOpen}
        onChange={setSortSubOpen}
        openDelay={0}
        closeDelay={200}
        position="right-start"
        transitionProps={{ duration: 0 }}
        safeAreaPolygon
      >
        <Menu.Sub.Target>
          <Menu.Sub.Item
            leftSection={<IconArrowsSort size={16} />}
            disabled={isRoot}
            data-testid="tree-sort-children"
            onMouseEnter={() => {
              if (!isRoot) setSortSubOpen(true)
            }}
            onClick={() => {
              if (!isRoot) setSortSubOpen((prev) => !prev)
            }}
          >
            {UI_TEXT.treeSortChildrenBy}
          </Menu.Sub.Item>
        </Menu.Sub.Target>
        <Menu.Sub.Dropdown>
          {TREE_SORT_KEYS.map((sort) => (
            <Menu.Item
              key={sort}
              leftSection={<IconArrowsSort size={16} />}
              rightSection={branchSort === sort ? <IconCheck size={16} /> : undefined}
              data-testid={`tree-sort-child-${sort}`}
              onClick={() => onAction(`sortChildren:${sort}`)}
            >
              {TREE_SORT_LABELS[sort]}
            </Menu.Item>
          ))}
        </Menu.Sub.Dropdown>
      </Menu.Sub>
      <Menu.Item
        leftSection={<IconTemplate size={16} />}
        rightSection={isTemplate ? <IconCheck size={16} /> : undefined}
        disabled={singlePageOnlyDisabled}
        data-testid="tree-mark-template"
        onClick={() => onAction('toggleTemplate')}
      >
        {UI_TEXT.markAsTemplate}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconScissors size={16} />}
        rightSection={isSnippet ? <IconCheck size={16} /> : undefined}
        disabled={singlePageOnlyDisabled}
        data-testid="tree-mark-snippet"
        onClick={() => onAction('toggleSnippet')}
      >
        {UI_TEXT.markAsSnippet}
      </Menu.Item>
      <Menu.Item
        color="red"
        leftSection={<IconTrash size={16} />}
        rightSection={<Kbd>Del</Kbd>}
        disabled={isRoot}
        onClick={() => onAction('delete')}
      >
        {isMultiSelection
          ? UI_TEXT.deleteActionMany.replace('{count}', String(multiPageCount))
          : UI_TEXT.deleteAction}
      </Menu.Item>
      <Menu.Divider />
      <Menu.Item
        leftSection={<IconArrowUp size={16} />}
        disabled={singlePageOnlyDisabled || positionalMovesDisabled}
        title={positionalMovesDisabled ? UI_TEXT.treeSortManualHint : undefined}
        onClick={() => onAction('moveUp')}
      >
        {UI_TEXT.moveUpLabel}
      </Menu.Item>
      <Menu.Item
        leftSection={<IconArrowDown size={16} />}
        disabled={singlePageOnlyDisabled || positionalMovesDisabled}
        title={positionalMovesDisabled ? UI_TEXT.treeSortManualHint : undefined}
        onClick={() => onAction('moveDown')}
      >
        {UI_TEXT.moveDownLabel}
      </Menu.Item>
      <Menu.Sub
        openDelay={0}
        closeDelay={150}
        position="right-start"
        transitionProps={{ duration: 0 }}
        safeAreaPolygon
      >
        <Menu.Sub.Target>
          <Menu.Sub.Item leftSection={<IconFolder size={16} />} disabled={singlePageOnlyDisabled}>
            {UI_TEXT.moveToPickerLabel}
          </Menu.Sub.Item>
        </Menu.Sub.Target>
        <Menu.Sub.Dropdown>
          <Menu.Search
            value={query}
            onChange={(event) => setQuery(event.currentTarget.value)}
            placeholder={UI_TEXT.searchPlaceholder}
          />
          {visibleTargets.length === 0 ? (
            <Menu.Item disabled>{UI_TEXT.noResults}</Menu.Item>
          ) : (
            visibleTargets.map((target) => (
              <Menu.Item
                key={target.id}
                disabled={singlePageOnlyDisabled}
                onClick={() => onAction(`moveTo:${target.id}`)}
              >
                {target.label}
              </Menu.Item>
            ))
          )}
        </Menu.Sub.Dropdown>
      </Menu.Sub>
      <Menu.Sub openDelay={0} closeDelay={150} transitionProps={{ duration: 0 }} safeAreaPolygon>
        <Menu.Sub.Target>
          <Menu.Sub.Item
            leftSection={<IconFileExport size={16} />}
            disabled={singlePageOnlyDisabled}
          >
            {UI_TEXT.exportSubmenu}
          </Menu.Sub.Item>
        </Menu.Sub.Target>
        <Menu.Sub.Dropdown>
          {pageType === 'markdown' && pageId !== null ? (
            <Menu.Item onClick={() => onExportPage?.(pageId)}>
              {UI_TEXT.markdownExportLabel}
            </Menu.Item>
          ) : (
            <Menu.Item disabled>{UI_TEXT.exportUnavailable}</Menu.Item>
          )}
        </Menu.Sub.Dropdown>
      </Menu.Sub>
      {renderImportSubmenu()}
    </>
  )

  return (
    <Menu
      opened
      onChange={(opened) => {
        if (!opened) onDismiss()
      }}
      position="bottom-start"
      shadow="md"
      width={220}
      withinPortal
      withArrow
      arrowPosition="side"
      classNames={{
        item: classes.treeMenuItem,
        itemSection: classes.treeMenuItemSection
      }}
    >
      <Menu.Target>
        <div style={anchorStyle} />
      </Menu.Target>
      <Menu.Dropdown data-testid="tree-context-menu" className={classes.treeMenu}>
        {renderPageItems()}
      </Menu.Dropdown>
    </Menu>
  )
}

/** Type guard for the composed moveTo:<pageId> action payloads. */
export function isMoveToAction(action: string): action is `moveTo:${string}` {
  return action.startsWith('moveTo:')
}
