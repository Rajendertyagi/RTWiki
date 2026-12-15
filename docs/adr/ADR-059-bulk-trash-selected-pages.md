# ADR-059: Bulk Trash Trashes Every Selected Page

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-15) |
| **Date** | 2026-12-15 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | **Only** the ancestor-drop and subpage sentences of [ADR-058](ADR-058-sidebar-tree-upgrade.md) decision 2 ("transitive ancestor drop" and "Subpages are reparented, not trashed, and the copy says so"). Every other clause of ADR-058 stands. |

## Context

ADR-058 introduced `POST /api/pages/batch-delete` with ancestor deduplication, on the assumption that trashing a parent also trashes its subtree. It does not: `softDeletePageCore` (`page-repository.ts`) promotes the deleted page's children to its parent. With the multi-select UI, a Shift-range selection of Parent A + Child A1 + Child A2 confirmed "Move 3 pages to Trash?" but trashed only A, leaving A1/A2 alive at the root. The client also closed tabs for the raw requested ids instead of the ids the server actually trashed.

## Decision

1. `softDeletePages` trashes **every requested living id**, deepest-first (stable input tie-break, cycle-bounded), each with its revision snapshot and `page.trash` operation-log row in one `BEGIN IMMEDIATE`. Unknown and already-trashed ids are skipped. Unselected children of a trashed page are still promoted normally by the existing core.
2. The controller returns the server `trashedIds` (or `null` on failure); `selectedPage` and tab closing use that exact set, never the raw request.
3. The counted confirmation states the truth: selected subpages are moved to Trash too; unselected subpages move up to the parent level.

## Consequences

A range selection now does exactly what its confirmation says, and tabs only close for trashed pages. The batch is no longer "one action on the topmost selected ancestor" but N per-page trash operations in one transaction, each with its own revision and log row; this is reversible per page from Trash.

## Revisit Conditions

If nested Trash entries ever gain subtree semantics, or if a per-page skip needs to be surfaced individually in the UI.
