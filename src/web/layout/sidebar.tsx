import { Alert, Loader, Stack, Text, Tooltip, UnstyledButton } from '@mantine/core'
import { useFileDialog } from '@mantine/hooks'
import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '@rtwiki/shared/constants'
import type { BatchMovePageInput, PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import { IMPORT_ACCEPT_ATTRIBUTE } from '@rtwiki/shared/import/policy'
import { IconAlertCircle, IconHome, IconPlus } from '@tabler/icons-react'
import {
  type JSX,
  memo,
  type MouseEvent as ReactMouseEvent,
  useCallback,
  useMemo,
  useRef,
  useState
} from 'react'
import { SearchInput } from '../components/search-input.js'
import { UI_TEXT } from '../config/index.js'
import { PageTree, type PageTreeImperative } from '../features/sidebar/page-tree.js'
import { typeFromAction } from '../features/sidebar/page-tree-helpers.js'
import {
  TreeContextMenu,
  type TreeContextMenuState
} from '../features/sidebar/tree-context-menu.js'
import { computeTreeFilterState } from '../features/sidebar/tree-model.js'
import type {
  TreeDensity,
  TreeFilterMode,
  TreeSort
} from '../features/workspace/layout-preferences.js'
import classes from './sidebar.module.css'
import { SidebarSettingsPopover } from './sidebar-settings-popover.js'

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
  onToggleTemplate?: (id: string, next: boolean, expectedVersion?: number) => void
  onToggleSnippet?: (id: string, next: boolean, expectedVersion?: number) => void
  onDelete: (id: string) => void
  onDeleteMany?: (ids: string[]) => void
  busy?: boolean
  onCreateChild: (parentId: string) => void
  onCreateChildHtml?: (parentId: string) => void
  onCreateChildOfType?: (parentId: string, pageType: PageType) => void
  onCreateAfterOfType?: (pageId: string, pageType: PageType) => void
  onMoveTo: (id: string, newParentId: string | null) => Promise<boolean>
  onMoveRelative: (id: string, delta: number) => Promise<boolean>
  onDropMove: (id: string, newParentId: string | null, newPosition: number) => Promise<boolean>
  onDropMoves?: (
    moves: BatchMovePageInput[],
    options?: { preserveSubtrees?: boolean }
  ) => Promise<boolean>
  onRefreshPages?: () => void
  onCreateRoot?: (pageType: PageType) => void
  seedExpandedIds?: ReadonlySet<string>
  onExpandedChange?: (ids: ReadonlySet<string>) => void
  onImportFile: (files: File[]) => Promise<boolean>
  onExportPage: (pageId: string) => void
  onQuickEdit?: (id: string) => void
  followActive?: boolean
  onFollowActiveChange?: (next: boolean) => void
  treeSort?: TreeSort
  onTreeSortChange?: (next: TreeSort) => void
  treeDensity?: TreeDensity
  onTreeDensityChange?: (next: TreeDensity) => void
  showBacklinkCounts?: boolean
  onShowBacklinkCountsChange?: (next: boolean) => void
  showTreeGuides?: boolean
  onShowTreeGuidesChange?: (next: boolean) => void
  treeFilterMode?: TreeFilterMode
  onTreeFilterModeChange?: (next: TreeFilterMode) => void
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
  onShowBacklinkCountsChange,
  showTreeGuides,
  onShowTreeGuidesChange,
  treeFilterMode,
  onTreeFilterModeChange
}: SidebarProps): JSX.Element {
  const [importError, setImportError] = useState<string | null>(null)
  const [emptyContextMenu, setEmptyContextMenu] = useState<TreeContextMenuState | null>(null)
  const treeRef = useRef<PageTreeImperative | null>(null)
  const follow = followActive ?? true
  const guides = showTreeGuides ?? true
  const filterMode = treeFilterMode ?? 'hide'
  const pageById = useMemo(() => {
    const map = new Map<string, PageSummary>()
    for (const page of pages) map.set(page.id, page)
    return map
  }, [pages])
  const trimmedFilter = filter.trim()
  const filterState = useMemo(
    () => computeTreeFilterState(pages, pageById, trimmedFilter, filterMode),
    [pages, pageById, trimmedFilter, filterMode]
  )

  // Mantine owns the hidden file input and its lifecycle in Sidebar (outside
  // any portalled Menu) so closing a menu cannot unmount the input before onChange.
  const fileDialog = useFileDialog({
    accept: IMPORT_ACCEPT_ATTRIBUTE,
    multiple: true,
    resetOnOpen: true,
    onChange: (files) => {
      const selected = Array.from(files ?? [])
      if (selected.length === 0) return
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

  const requestImport = useCallback((): void => fileDialog.open(), [fileDialog])

  const handleOpenPage = useCallback((id: string): void => onSelect(id), [onSelect])

  const treeHooks = useMemo(
    () => ({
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
    }),
    [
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
      requestImport,
      onExportPage,
      onQuickEdit
    ]
  )
  const handleEmptyContextMenu = (event: ReactMouseEvent<HTMLDivElement>): void => {
    event.preventDefault()
    setEmptyContextMenu({ kind: 'root', x: event.clientX, y: event.clientY })
  }

  const handleEmptyMenuAction = (action: string): void => {
    setEmptyContextMenu(null)
    if (action === 'importFile') {
      requestImport()
      return
    }
    const pageType = typeFromAction(action)
    if (pageType) onCreateRoot?.(pageType)
  }

  return (
    <div className={classes.sidebarRoot} data-density={treeDensity ?? 'relaxed'}>
      <div className={classes.searchSection}>
        <SearchInput
          ref={searchInputRef}
          value={filter}
          onChange={onFilterChange}
          matchCount={pages.length === 0 ? 0 : filterState.matchCount}
        />
      </div>

      <div className={classes.listSection}>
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

              {/* Pinned Home / Root row directly above the tree scroll list. */}
              <div
                className={classes.navRowWrap}
                data-active={selectedId === null ? 'true' : undefined}
              >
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
                    <IconHome size={16} stroke={1.7} />
                  </span>
                  <span className={classes.navLabel}>{UI_TEXT.rootEntryLabel}</span>
                </UnstyledButton>
                {onCreateRoot ? (
                  <Tooltip label={UI_TEXT.createRootPageAction} position="right" openDelay={350}>
                    <UnstyledButton
                      type="button"
                      className={classes.navAddBtn}
                      aria-label={UI_TEXT.createRootPageAction}
                      data-testid="tree-root-add"
                      onClick={(event) => {
                        event.stopPropagation()
                        onCreateRoot('rich')
                      }}
                    >
                      <IconPlus size={14} stroke={1.9} />
                    </UnstyledButton>
                  </Tooltip>
                ) : null}
              </div>

              {/* Do not mount <PageTree> when there are no pages; keep empty-space
                  right-click so users can still create a root page or import. */}
              {pages.length === 0 ? (
                // biome-ignore lint/a11y/noStaticElementInteractions: empty-space context menu surface; primary creation action is the Root + button above
                <div
                  className={classes.emptySurface}
                  data-testid="tree-empty-surface"
                  onContextMenu={handleEmptyContextMenu}
                >
                  <Text size="sm" c="dimmed" ta="center" className={classes.listEmpty}>
                    {UI_TEXT.emptyDescription}
                  </Text>
                </div>
              ) : (
                <PageTree
                  ref={treeRef}
                  pages={pages}
                  filter={filter}
                  filterMode={filterMode}
                  filterState={filterState}
                  followActive={followActive}
                  treeSort={treeSort}
                  treeDensity={treeDensity}
                  showBacklinkCounts={showBacklinkCounts}
                  showTreeGuides={guides}
                  activePageId={selectedId}
                  onOpen={handleOpenPage}
                  hooks={treeHooks}
                  onCreateRoot={onCreateRoot}
                  busy={busy}
                  seedExpandedIds={seedExpandedIds}
                  onExpandedChange={onExpandedChange}
                />
              )}
            </Stack>

            <SidebarSettingsPopover
              hasPages={pages.length > 0}
              selectedId={selectedId}
              followActive={follow}
              showBacklinkCounts={showBacklinkCounts ?? false}
              showTreeGuides={guides}
              treeSort={treeSort ?? 'manual'}
              treeDensity={treeDensity ?? 'relaxed'}
              treeFilterMode={filterMode}
              onLocateActive={() => {
                if (selectedId !== null) treeRef.current?.locatePage(selectedId)
              }}
              onExpandAll={() => treeRef.current?.expandAll()}
              onCollapseAll={() => treeRef.current?.collapseAll()}
              onFollowActiveChange={onFollowActiveChange}
              onShowBacklinkCountsChange={onShowBacklinkCountsChange}
              onShowTreeGuidesChange={onShowTreeGuidesChange}
              onTreeSortChange={onTreeSortChange}
              onTreeDensityChange={onTreeDensityChange}
              onTreeFilterModeChange={onTreeFilterModeChange}
            />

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

      <TreeContextMenu
        key={
          emptyContextMenu === null
            ? 'empty-closed'
            : `empty-root:${emptyContextMenu.x},${emptyContextMenu.y}`
        }
        menu={emptyContextMenu}
        moveTargets={[]}
        pasteDisabled
        onAction={handleEmptyMenuAction}
        onDismiss={() => setEmptyContextMenu(null)}
        onRequestImport={requestImport}
      />
    </div>
  )
})
