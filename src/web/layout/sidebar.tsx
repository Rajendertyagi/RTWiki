import {
  ActionIcon,
  Alert,
  Loader,
  Popover,
  SegmentedControl,
  Select,
  Stack,
  Switch,
  Text,
  Tooltip,
  UnstyledButton
} from '@mantine/core'
import { useFileDialog } from '@mantine/hooks'
import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '@rtwiki/shared/constants'
import type { BatchMovePageInput, PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import { IMPORT_ACCEPT_ATTRIBUTE } from '@rtwiki/shared/import/policy'
import {
  IconAlertCircle,
  IconFocusCentered,
  IconFoldDown,
  IconHome,
  IconNavigation,
  IconSettings
} from '@tabler/icons-react'
import { memo, useRef, useState } from 'react'
import { SearchInput } from '../components/search-input.js'
import { UI_TEXT } from '../config/index.js'
import { PageTree, type PageTreeImperative } from '../features/sidebar/page-tree.js'
import { TREE_SORT_KEYS, TREE_SORT_LABELS } from '../features/sidebar/wb-adapter.js'
import type { TreeDensity, TreeSort } from '../features/workspace/layout-preferences.js'
import classes from './sidebar.module.css'

interface SidebarProps {
  pages: PageSummary[]
  loading: boolean
  error: string | null
  /** Local, client-only tree filter. Never sent to the server as `q`. */
  filter: string
  onFilterChange: (value: string) => void
  selectedId: string | null
  onSelect: (id: string | null) => void
  searchInputRef?: React.RefObject<HTMLInputElement | null>
  /** Hierarchy mutation hooks supplied by the page controller owner. */
  onRename: (id: string, title: string, expectedVersion?: number) => Promise<boolean>
  onDuplicate: (id: string) => void
  /** Toggles template marking from the tree context menu. */
  onToggleTemplate?: (id: string, next: boolean, expectedVersion?: number) => void
  /** Toggles snippet marking from the tree context menu. */
  onToggleSnippet?: (id: string, next: boolean, expectedVersion?: number) => void
  onDelete: (id: string) => void
  /** Bulk soft-delete for a multi-selection (selection bar / context menu). */
  onDeleteMany?: (ids: string[]) => void
  /** True while a page mutation is in flight; disables the selection bar. */
  busy?: boolean
  onCreateChild: (parentId: string) => void
  onCreateChildHtml?: (parentId: string) => void
  /** Creates a child of any type (Diagram / Mind Map entry points). */
  onCreateChildOfType?: (parentId: string, pageType: PageType) => void
  /** Creates a sibling of a page of any type, placed directly after it. */
  onCreateAfterOfType?: (pageId: string, pageType: PageType) => void
  onMoveTo: (id: string, newParentId: string | null) => Promise<boolean>
  onMoveRelative: (id: string, delta: number) => Promise<boolean>
  /** Positional move used by drag-and-drop (optimistic + rollback). */
  onDropMove: (id: string, newParentId: string | null, newPosition: number) => Promise<boolean>
  /** Batch positional move for a multi-page drag (sidebar-tree Phase 9). */
  onDropMoves?: (moves: BatchMovePageInput[]) => Promise<boolean>
  /**
   * Authoritative page-list refetch (plan Phase 13): keyboard
   * hierarchy operations and paste refetch once on failure / after
   * paste so partial sequential moves reconcile from server truth.
   */
  onRefreshPages?: () => void
  /** Creates a new ROOT page from the tree's empty-space context menu. */
  onCreateRoot?: (pageType: PageType) => void

  /** Session-restoration seed for tree expansion (see usePageTree). */
  seedExpandedIds?: ReadonlySet<string>
  /** Expansion observation for session persistence. */
  onExpandedChange?: (ids: ReadonlySet<string>) => void
  /**
   * Previews one or more local files through the server's one ingest pipeline.
   *
   * Returns whether the preview succeeded (the review modal then owns Confirm
   * and Cancel). The picker shows a failure, so a rejected preview has to be
   * reportable here rather than vanishing; see `handleImportFile` in `App.tsx`.
   */
  onImportFile: (files: File[]) => Promise<boolean>
  /** Exports the given page (context-menu action). */
  onExportPage: (pageId: string) => void
  /** Opens the Quick Edit popup for a page (context menu / Ctrl+right-click). */
  onQuickEdit?: (id: string) => void
  /**
   * Follow Active Page (plan Phase 10): when true (default), navigating to
   * a page scrolls/expands the tree to reveal it. Owned by App's layout
   * preferences; the header toggle below flips it through the setter.
   */
  followActive?: boolean
  /** Persists the Follow Active Page toggle (layout-preferences owner). */
  onFollowActiveChange?: (next: boolean) => void
  /**
   * Global tree display sort (plan Phase 12), persisted in layout
   * preferences. Display-only — never rewrites server `position` order.
   */
  treeSort?: TreeSort
  /** Persists the global sort switcher (layout-preferences owner). */
  onTreeSortChange?: (next: TreeSort) => void
  /**
   * Row density (plan Phase 14), persisted in layout preferences. The
   * settings popover below flips it; the sidebar root carries it as
   * `data-density` so the Home row follows the tree rows' height.
   */
  treeDensity?: TreeDensity
  /** Persists the density switcher (layout-preferences owner). */
  onTreeDensityChange?: (next: TreeDensity) => void
  /**
   * Backlink/reference count pill (plan Phase 15), persisted in layout
   * preferences. Default off (Q16); the settings-popover switch below
   * flips it through the setter.
   */
  showBacklinkCounts?: boolean
  /** Persists the backlink-count switch (layout-preferences owner). */
  onShowBacklinkCountsChange?: (next: boolean) => void
}

export const Sidebar = memo(function Sidebar({
  pages,
  loading,
  error,
  filter,
  onFilterChange,
  selectedId,
  onSelect,
  searchInputRef,
  onRename,
  onDuplicate,
  onToggleTemplate,
  onToggleSnippet,
  onDelete,
  onDeleteMany,
  busy,
  onCreateChild,
  onCreateChildHtml,
  onCreateChildOfType,
  onCreateAfterOfType,
  onMoveTo,
  onMoveRelative,
  onDropMove,
  onDropMoves,
  onRefreshPages,
  onCreateRoot,
  seedExpandedIds,
  onExpandedChange,
  onImportFile,
  onExportPage,
  onQuickEdit,
  followActive,
  onFollowActiveChange,
  treeSort,
  onTreeSortChange,
  treeDensity,
  onTreeDensityChange,
  showBacklinkCounts,
  onShowBacklinkCountsChange
}: SidebarProps): JSX.Element {
  const [importError, setImportError] = useState<string | null>(null)
  // Header utility controls (Locate / Collapse All) drive the mounted tree
  // through its imperative handle; the handle is a no-op until mount.
  const treeRef = useRef<PageTreeImperative | null>(null)
  const follow = followActive ?? true

  // Filtering is native and in place (Phase 5): the full `pages` collection
  // goes to PageTree untouched and the `filter` text is applied inside the
  // tree via filterNodes. No pre-filtered view, no reload per keystroke, and
  // `pages` stays complete for hierarchy and drag-and-drop index math.

  // Mantine owns the hidden file input and its lifecycle. The hook lives here in
  // the Sidebar (not inside the context Menu), so the menu closing cannot unmount
  // the input before onChange fires — the documented FileButton-in-Menu trap.
  const fileDialog = useFileDialog({
    accept: IMPORT_ACCEPT_ATTRIBUTE,
    multiple: true,
    resetOnOpen: true,
    onChange: (files) => {
      const selected = Array.from(files ?? [])
      if (selected.length === 0) return
      // One cheap transport-size check before any bytes are sent. Everything else
      // — format detection, character limits, conversion — is the server's job in
      // the one ingest path, and its refusal carries the actionable message.
      if (selected.some((file) => file.size > PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES)) {
        setImportError(UI_TEXT.importErrorTooLarge)
        return
      }
      setImportError(null)
      void onImportFile(selected)
        .then((created) => {
          if (!created) setImportError(UI_TEXT.importErrorCreateFailed)
        })
        .catch((err: unknown) => {
          setImportError(err instanceof Error ? err.message : UI_TEXT.importErrorCreateFailed)
        })
    }
  })

  const requestImport = (): void => fileDialog.open()

  return (
    <div className={classes.sidebarRoot} data-density={treeDensity ?? 'relaxed'}>
      <div className={classes.searchSection}>
        <SearchInput ref={searchInputRef} value={filter} onChange={onFilterChange} />
      </div>

      {/*
        Tree header utilities (plan Phase 10): Locate reveals the open page
        on demand (the explicit override when Follow is off), Follow toggles
        whether navigation moves the tree at all, Collapse All folds every
        branch except the active page's chain, and the settings popover
        hosts the global display-sort switcher (plan Phase 12), the
        row-density switcher (plan Phase 14) and the backlink-count
        switch (plan Phase 15).
      */}
      <div className={classes.treeToolbar} data-testid="tree-toolbar">
        <Tooltip label={UI_TEXT.treeLocateActive} position="bottom">
          <ActionIcon
            variant="subtle"
            color="gray"
            size="sm"
            disabled={selectedId === null}
            onClick={() => {
              if (selectedId !== null) treeRef.current?.locatePage(selectedId)
            }}
            aria-label={UI_TEXT.treeLocateActive}
            data-testid="tree-locate-active"
          >
            <IconFocusCentered size={16} />
          </ActionIcon>
        </Tooltip>
        <Tooltip label={UI_TEXT.treeFollowActive} position="bottom">
          <ActionIcon
            variant={follow ? 'filled' : 'subtle'}
            color={follow ? undefined : 'gray'}
            size="sm"
            onClick={() => onFollowActiveChange?.(!follow)}
            aria-label={UI_TEXT.treeFollowActive}
            aria-pressed={follow}
            data-testid="tree-follow-active"
          >
            <IconNavigation size={16} />
          </ActionIcon>
        </Tooltip>
        <Tooltip label={UI_TEXT.treeCollapseAll} position="bottom">
          <ActionIcon
            variant="subtle"
            color="gray"
            size="sm"
            onClick={() => treeRef.current?.collapseAll()}
            aria-label={UI_TEXT.treeCollapseAll}
            data-testid="tree-collapse-all"
          >
            <IconFoldDown size={16} />
          </ActionIcon>
        </Tooltip>
        <Popover position="bottom-end" withArrow shadow="md" withinPortal>
          <Popover.Target>
            <ActionIcon
              variant="subtle"
              color="gray"
              size="sm"
              aria-label={UI_TEXT.treeSettings}
              data-testid="tree-settings"
            >
              <IconSettings size={16} />
            </ActionIcon>
          </Popover.Target>
          <Popover.Dropdown>
            {/* Global display sort (plan Phase 12), row density (plan
                Phase 14) and backlink counts (plan Phase 15). */}
            <Select
              label={UI_TEXT.treeSortLabel}
              data-testid="tree-sort-select"
              value={treeSort ?? 'manual'}
              onChange={(value) => {
                if (value !== null) onTreeSortChange?.(value as TreeSort)
              }}
              data={TREE_SORT_KEYS.map((key) => ({ value: key, label: TREE_SORT_LABELS[key] }))}
            />
            {(treeSort ?? 'manual') !== 'manual' ? (
              <Text size="xs" c="dimmed" mt="xs">
                {UI_TEXT.treeSortManualHint}
              </Text>
            ) : null}
            <Text size="sm" fw={500} mt="sm">
              {UI_TEXT.treeDensityLabel}
            </Text>
            <SegmentedControl
              fullWidth
              mt="xs"
              data-testid="tree-density-control"
              value={treeDensity ?? 'relaxed'}
              onChange={(value) => {
                if (value === 'relaxed' || value === 'dense') {
                  onTreeDensityChange?.(value)
                }
              }}
              data={[
                { value: 'relaxed', label: UI_TEXT.treeDensityRelaxed },
                { value: 'dense', label: UI_TEXT.treeDensityDense }
              ]}
            />
            <Switch
              mt="sm"
              label={UI_TEXT.treeShowBacklinkCounts}
              data-testid="tree-backlink-counts-toggle"
              checked={showBacklinkCounts ?? false}
              onChange={(event) => onShowBacklinkCountsChange?.(event.currentTarget.checked)}
            />
          </Popover.Dropdown>
        </Popover>
      </div>

      {/*
        Wunderbaum owns internal scrolling and needs a bounded parent, so the
        former ScrollArea wrapper is a plain flex region here.
      */}
      <div className={classes.listSection}>
        {/*
          The tree stays mounted across a refresh. Swapping it for the loader
          while `loading` unmounted PageTree, and its expansion lived only in
          the Wunderbaum host — the session seed is applied once at restore
          and never re-seeded — so every delete/duplicate/restore refresh
          collapsed the user's expanded nodes. A refresh now overlays the
          loader on the mounted tree (below); the bare loader / alert are
          only for the initial load, when there is no tree to preserve.
        */}
        {loading && pages.length === 0 ? (
          <Stack align="center" gap="sm" py="md">
            <Loader size="sm" />
            <Text size="sm" c="dimmed">
              {UI_TEXT.loadingPages}
            </Text>
          </Stack>
        ) : error && pages.length === 0 ? (
          <Alert
            icon={<IconAlertCircle size={16} />}
            color="red"
            variant="light"
            title={UI_TEXT.errorTitle}
          >
            {error}
          </Alert>
        ) : (
          <>
            <Stack gap={0} className={classes.treeStack}>
              {error ? (
                <Alert
                  icon={<IconAlertCircle size={16} />}
                  color="red"
                  variant="light"
                  title={UI_TEXT.errorTitle}
                >
                  {error}
                </Alert>
              ) : null}
              {/* Home / Dashboard entry - always visible, outside role=tree.
                Styled as a tree row rather than a Mantine NavLink so its
                height, padding, icon size and selected/hover treatment are
                identical to the rows below it. Two components with two sets of
                metrics is what made the gap above the first page look wrong. */}
              <UnstyledButton
                type="button"
                className={classes.navItem}
                data-active={selectedId === null}
                aria-current={selectedId === null ? 'page' : undefined}
                onClick={() => onSelect(null)}
                data-testid="tree-root-entry"
              >
                <span className={classes.navExpander} aria-hidden="true" />
                <span className={classes.navIcon} aria-hidden="true">
                  <IconHome size={18} />
                </span>
                <span className={classes.navLabel}>{UI_TEXT.rootEntryLabel}</span>
              </UnstyledButton>

              {/* Genuinely empty collection only. A filter with no matches is
                  shown by the tree's own noData status node (strings.noData =
                  UI_TEXT.noResults), so no second empty-state text here. */}
              {pages.length === 0 ? (
                <Text size="sm" c="dimmed" ta="center" className={classes.listEmpty}>
                  {UI_TEXT.emptyDescription}
                </Text>
              ) : null}
              <PageTree
                ref={treeRef}
                pages={pages}
                filter={filter}
                followActive={followActive}
                treeSort={treeSort}
                treeDensity={treeDensity}
                showBacklinkCounts={showBacklinkCounts}
                activePageId={selectedId}
                onOpen={(id) => onSelect(id)}
                hooks={{
                  onRename,
                  onDuplicate,
                  onToggleTemplate,
                  onToggleSnippet,
                  onDelete,
                  onDeleteMany,
                  onCreateChild,
                  onCreateChildHtml,
                  onCreateChildOfType,
                  onCreateAfterOfType,
                  onMoveTo,
                  onMoveRelative,
                  onDropMove,
                  onDropMoves,
                  onRefreshPages,
                  onRequestImport: requestImport,
                  onExportPage,
                  onQuickEdit
                }}
                onCreateRoot={onCreateRoot}
                busy={busy}
                seedExpandedIds={seedExpandedIds}
                onExpandedChange={onExpandedChange}
              />
            </Stack>
            {loading ? (
              <div className={classes.loadingOverlay} data-testid="sidebar-loading-overlay">
                <Stack align="center" gap="sm">
                  <Loader size="sm" />
                  <Text size="sm" c="dimmed">
                    {UI_TEXT.loadingPages}
                  </Text>
                </Stack>
              </div>
            ) : null}
          </>
        )}
      </div>

      {importError ? (
        <Alert
          color="red"
          variant="light"
          title={UI_TEXT.importErrorTitle}
          onClose={() => setImportError(null)}
          withCloseButton
          className={classes.importError}
        >
          {importError}
        </Alert>
      ) : null}
    </div>
  )
})
