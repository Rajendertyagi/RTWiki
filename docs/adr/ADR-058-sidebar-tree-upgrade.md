# ADR-058: Sidebar Tree Upgrade (Multi-select, Bulk Trash, Native Tree Features)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decisions 2026-12-14, implemented 2026-12-15) |
| **Date** | 2026-12-14 |
| **Deciders** | Project Owner, Lead Developer |
| **Extends** | The page/tree behaviour in [ADR-007](ADR-007-sandboxed-custom-content.md) and [ADR-008](ADR-008-page-hierarchy-and-workspace-tree.md) (page hierarchy and the workspace tree), and the external AI surface in [ADR-057](ADR-057-external-ai-document-and-diagram-read-surface.md). Does not change the theme contract of [ADR-054](ADR-054-mantine9-native-theme-ssot.md) or [ADR-056](ADR-056-published-palette-ladder-and-hairline-contract.md). |

## Context

The sidebar page tree was single-select, its delete path was one page at a time, and several native Wunderbaum 0.15.0 capabilities (in-place filtering, selection badges, header utilities, sorting, indent/outdent, cut/paste, density, multi-drag) were unused. The owner asked for a Trilium/SiYuan-inspired upgrade with permanent delete kept single-ID and owner-only.

## Decisions

1. **Selection.** `selectMode:'multi'` with checkboxes off; plain click navigates and clears, Ctrl/Cmd toggles, Shift replaces with the visible range (Ctrl+Shift adds), Esc clears, Ctrl+A selects visible nodes, Space toggles the focused node. The host's synchronous Set is authoritative and React mirrors it. `unselectable` is removed from the node data (it defeated every selection API). `aria-multiselectable` is set host-side and `aria-selected` is never mirrored from activation.
2. **Bulk Trash.** `POST /api/pages/batch-delete` (`ai-safe`, `pages`) runs one transaction: dedupe, living-only, transitive ancestor drop, per-page revision + `page.trash` log, rollback on error, `{trashedIds,total}`. The UI adds a bottom-pinned selection bar and a counted confirmation. Subpages are reparented, not trashed, and the copy says so.
3. **Native tree features.** In-place `filterNodes` filtering (hide default, dim option), collapsed-parent selection/filter badges, header utilities (Locate, persisted Follow toggle, Collapse All, Expand/Collapse Subtree), row quick-create `+`, display sorting (global persisted, per-branch session-only, positional drag disabled on non-manual branches), `Ctrl+→/←` indent/outdent, internal cut/paste clipboard, Relaxed/Dense density, optional backlink count pill, and the Alt+[ Peek overlay.
4. **Multi-drag.** `POST /api/pages/batch-move` (`ai-safe`, `pages`) is one transaction over the extracted `movePageCore`, ancestor-deduped and all-or-nothing; the host implements multi-source drag from `getSelectedNodes()` because Wunderbaum's `multiSource` option is inert.
5. **Single-source row geometry.** Row heights live in `LAYOUT` and are published as CSS variables; the hand-mirrored `ROW_HEIGHT_PX` is gone. Permanent delete stays `DELETE /api/pages/:id/permanent?confirm=permanent`, single-ID, never `ai-safe`.

## Consequences

Easier: range selection and one confirmed bulk Trash, in-place filtering that preserves expansion/scroll, and one row-height source. Harder: selection must be restored or cleared across every tree reload; the batch endpoints are reversible but broad (an enabled AI can trash or move up to 500 pages per call), which the owner acknowledged by keeping permanent delete out.

Recorded implementation notes: the filter `dim` mode exists as a host option only (no product toggle); the library `wb-fade-expander` class is intentionally not applied because RTWiki's mask-based expander already fades on hover/focus (the class would be a no-op); and the backlink aggregate always runs with the page list rather than behind a query parameter (one indexed query per window).

## Revisit Conditions

A Wunderbaum upgrade that changes selection/filter/dnd/aria behaviour, a need for multi-select on touch devices, a persisted per-branch sort, or an authenticated/remote AI surface.
