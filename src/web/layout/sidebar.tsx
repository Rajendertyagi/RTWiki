import { Alert, Loader, Stack, Text, UnstyledButton } from '@mantine/core'
import { useFileDialog } from '@mantine/hooks'
import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '@rtwiki/shared/constants'
import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import { IMPORT_ACCEPT_ATTRIBUTE } from '@rtwiki/shared/import/policy'
import { IconAlertCircle, IconHome } from '@tabler/icons-react'
import { useState } from 'react'
import { SearchInput } from '../components/search-input.js'
import { UI_TEXT } from '../config/index.js'
import { PageTree } from '../features/sidebar/page-tree.js'
import { filterAncestorIds, visiblePagesForTree } from '../hooks/pages-controller-utils.js'
import classes from './sidebar.module.css'

interface SidebarProps {
  pages: Page[]
  loading: boolean
  error: string | null
  /** Local, client-only tree filter. Never sent to the server as `q`. */
  filter: string
  onFilterChange: (value: string) => void
  selectedId: string | null
  onSelect: (id: string | null) => void
  searchInputRef?: React.RefObject<HTMLInputElement | null>
  /** Hierarchy mutation hooks supplied by the page controller owner. */
  onRename: (id: string, title: string) => Promise<boolean>
  onDuplicate: (id: string) => void
  /** Toggles template marking from the tree context menu. */
  onToggleTemplate?: (id: string, next: boolean) => void
  /** Toggles snippet marking from the tree context menu. */
  onToggleSnippet?: (id: string, next: boolean) => void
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
  onMoveTo: (id: string, newParentId: string | null) => void
  onMoveRelative: (id: string, delta: number) => void
  /** Positional move used by drag-and-drop (optimistic + rollback). */
  onDropMove: (id: string, newParentId: string | null, newPosition: number) => void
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
}

export function Sidebar({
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
  onCreateRoot,
  seedExpandedIds,
  onExpandedChange,
  onImportFile,
  onExportPage,
  onQuickEdit
}: SidebarProps): JSX.Element {
  const [importError, setImportError] = useState<string | null>(null)

  // Filter only the rendered tree rows. `pages` stays the complete, unfiltered
  // collection for hierarchy, drag-and-drop index math and every other consumer;
  // this is a pure view over it, never a mutation or a server query.
  const visiblePages = visiblePagesForTree(pages, filter)
  const filterExpandedIds = filter.trim() ? filterAncestorIds(pages, filter) : undefined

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
    <div className={classes.sidebarRoot}>
      <div className={classes.searchSection}>
        <SearchInput ref={searchInputRef} value={filter} onChange={onFilterChange} />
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

              {visiblePages.length === 0 ? (
                <Text size="sm" c="dimmed" ta="center" className={classes.listEmpty}>
                  {filter.trim() ? UI_TEXT.noResults : UI_TEXT.emptyDescription}
                </Text>
              ) : null}
              <PageTree
                pages={visiblePages}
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
                  onRequestImport: requestImport,
                  onExportPage,
                  onQuickEdit
                }}
                onCreateRoot={onCreateRoot}
                busy={busy}
                seedExpandedIds={seedExpandedIds}
                onExpandedChange={onExpandedChange}
                filterExpandedIds={filterExpandedIds}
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
}
