import type { BatchMovePageInput, PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import type { TreeDensity, TreeSort } from '../workspace/layout-preferences.js'
import type { TreeFilterState } from './tree-model.js'

export interface MoveTarget {
  id: string
  label: string
  /** Concise ancestor path (e.g. "Parent / Subfolder") for disambiguation and search. */
  path?: string
  /** Pre-lowercased label + path for zero-allocation search filtering. */
  searchText: string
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
  /** Atomic batch positional move required for multi-page drag or paste. */
  onDropMoves?: (
    moves: BatchMovePageInput[],
    options?: { preserveSubtrees?: boolean }
  ) => Promise<boolean>
  /** Authoritative page-list refetch after single-page or keyboard moves. */
  onRefreshPages?: () => void
  /** Opens the OS file picker for a Markdown import (root context menu). */
  onRequestImport?: () => void
  /** Exports the given page (page context menu). */
  onExportPage?: (pageId: string) => void
  /** Opens the Quick Edit popup for a page (context menu / Ctrl+right-click). */
  onQuickEdit?: (id: string) => void
}

export interface PageTreeProps {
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
  /** Row density ('relaxed' = 32px, 'dense' = 26px). */
  treeDensity?: TreeDensity
  /** Backlink/reference count pill visibility (default off). */
  showBacklinkCounts?: boolean
  /** Vertical indent guide lines visibility (default on). */
  showTreeGuides?: boolean
  /** Optional pre-computed filter state from Sidebar to avoid duplicate scans and effect syncs. */
  filterState?: TreeFilterState
}

export type ContextMenuState =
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
