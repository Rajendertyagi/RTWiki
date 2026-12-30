import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import type { TreeDensity, TreeSort } from '../workspace/layout-preferences.js'
import type { DropMove } from './wb-adapter.js'

export interface PageTreeHostCallbacks {
  /** Opens a persisted page through RTWiki's controller/tab flow. */
  onOpenPage: (pageId: string) => void
  /** Commits a positional move resolved by the pure adapter. */
  onDropMove: (move: DropMove) => void
  /**
   * Commits a multi-page drag (sidebar-tree Phase 9): one positional move
   * per ancestor-deduped dragged page, in landing order, plus the actual
   * drag source page id (the row the gesture started on, which is not
   * necessarily the first move). Optional so hosts built without a
   * batch-move hook fall back to the single move for that source.
   */
  onDropMoves?: (moves: DropMove[], sourcePageId?: string) => void
  /**
   * Creates a child page under the given parent (row hover quick-create
   * `+`, plan Phase 11). The host guards against double-clicks firing this
   * twice for the same parent.
   */
  onCreateChild: (pageId: string) => void
  /** Requests RTWiki's portalled context menu at pointer coordinates. */
  onContextMenu: (
    payload:
      | { kind: 'page'; pageId: string; x: number; y: number }
      | { kind: 'root'; x: number; y: number }
  ) => void
  /**
   * Opens Quick Edit for a row on Ctrl/Cmd+right-click, instead of the menu.
   * Absent when the host was built without a quick-edit hook.
   */
  onQuickEditPage?: (pageId: string) => void
  /** Commits an inline rename with the title Wunderbaum's editor collected and the version captured when editing began. */
  onRenameCommit: (pageId: string, title: string, expectedVersion?: number) => void
  /** Expansion observation for session persistence. */
  onExpandedChange?: (ids: ReadonlySet<string>) => void
  /**
   * Multi-selection mirror for React. The host's synchronous Set is
   * authoritative; this fires once per selection change with the full id
   * list. Optional so hosts built without a React mirror still work.
   */
  onSelectionChange?: (ids: string[]) => void
  /**
   * Escape priority hook (plan Phase 13): consulted before the host
   * clears the selection on Escape. Return true when the keypress was
   * handled elsewhere (PageTree cancels an active cut first) so the
   * host leaves the selection untouched; return false (or omit) for
   * the default clear-selection behaviour.
   */
  onEscapeKey?: () => boolean
}

export interface PageTreeHostOptions {
  pages: PageSummary[]
  activePageId: string | null
  untitledLabel: string
  callbacks: PageTreeHostCallbacks
  /** Self-or-descendant check from the controller's parent map. */
  isSelfOrDescendant: (ancestorId: string, candidateId: string) => boolean
  /**
   * Native filter display mode (owner option, plan Q8): `'hide'` (default)
   * removes non-matching rows; `'dim'` keeps them greyed. Applied in place by
   * `setFilter()` via Wunderbaum's `filterNodes` — React no longer
   * pre-filters the page list, so a filter change never reloads the tree.
   */
  filterMode?: 'hide' | 'dim'
  /**
   * Global display sort (plan Phase 12) and per-branch overrides keyed by
   * parent page id. Display-only: the server `position` order is never
   * rewritten. Applied in place via the library's native `sort()` (see
   * `applySorts`) and re-applied after every `load()`.
   */
  treeSort?: TreeSort
  branchSorts?: ReadonlyMap<string, TreeSort>
  /**
   * Row density (plan Phase 14): `'relaxed'` (default) rows are
   * `LAYOUT.treeRowHeight` tall, `'dense'` rows are
   * `LAYOUT.treeRowHeightDense` tall. Applied live by `setDensity`
   * (mutating `rowHeightPx` + the inline `--wb-row-*` vars) and re-applied
   * after every `load()`; also exposed as `data-density` on the tree
   * element so CSS can select the dense inner/subfile tokens.
   */
  treeDensity?: TreeDensity
  /**
   * Ids currently on the internal cut clipboard (plan Phase 13). The
   * render hook cannot read React state, so PageTree passes the cut
   * ids here (and keeps them current via `setCutIds`); rows in the set
   * render with `data-cut="true"` (dimmed in the CSS module).
   */
  cutIds?: ReadonlySet<string> | readonly string[]
  /**
   * Backlink/reference count pill (plan Phase 15): when true, rows whose
   * page has incoming links render a small count pill after the title.
   * Default off (Q16). Applied live by `setShowBacklinkCounts` (a row
   * re-render, no reload) and re-applied after every `load()`.
   */
  showBacklinkCounts?: boolean
  /**
   * Follow Active Page (plan Phase 10): when false, the active apply in
   * `mount`/`init` and `reload` must not scroll or expand ancestors to
   * reveal the active page (`applyActive(..., { scroll: false })`).
   * Absent keeps the current value (default true).
   */
  followActive?: boolean
}
