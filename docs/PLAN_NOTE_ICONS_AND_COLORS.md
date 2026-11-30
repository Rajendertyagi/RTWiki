# Plan — Per-Page Icons and Colors

> **Restoration note (2026-11-28):** This file was deleted during a plan-consolidation step and is reconstructed from the working conversation. Section headings and decisions are preserved; some prose detail from the original may be abbreviated. It is a proposal awaiting owner approval and audit — not the authoritative plan (`docs/PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md`).

**Status:** Proposed — awaiting owner approval and audit.

## 1. Objective

Give each page an optional icon and color, Trilium-inspired, so pages can be recognized at a glance in the tree and tabs without relying on title alone.

## 2. Current state (verified from source)

- `pages` table has no icon/color columns; `page_revisions` has no icon/color columns.
- `Page` contract (`src/shared/contracts/pages.ts`) has no icon/color fields.
- Tree rows (`wb-adapter.ts`, `page-tree.tsx`) derive icons from `pageType` only.
- Tabs (`tab-strip.tsx`) and status/info surfaces (`status-bar.tsx:175,334`, `right-sidebar.tsx:188`, `App.tsx:910`) show type labels, not per-page identity.
- Revision capture/restore (`page-repository.ts`) handles title/content/page_type only.

## 3. Design decisions required from the owner

1. **Surfaces** — where icon/color appear: tree, tabs, status bar, right sidebar, breadcrumb.
2. **Storage** — new columns on `pages` and a migration; single source of truth for allowed values.
3. **Revision capture** — do icon/color changes create revisions? If yes, `page_revisions` needs columns and the snapshot mapper must carry them.
4. **Undo/restore** — does undoing an icon/color change restore the previous values? `restoreLivingPageCore` and `restorePageCore` currently restore only title/content/page_type.
5. **Trashed-page restore** — soft delete keeps the row's icon/color; decide whether revision-backed restore overrides them.
6. **Permanent delete** — confirm icon/color are purged with the row and with revisions; no undo path may resurrect them.

## 4. Implementation plan (only after approval)

- Shared schema for allowed icons/colors (single source of truth).
- Numbered migration adding columns to `pages` and `page_revisions`.
- Repository/service changes for capture and restore.
- UI in the decided surfaces, using Mantine tokens and `UI_TEXT`.
- Tests for set/clear, revision capture/undo, trashed restore, purge, and optimistic concurrency.

## 5. Files expected to change

- `src/shared/contracts/pages.ts`, shared schemas
- `src/server/database/migrations.ts` (new migration)
- `src/server/repositories/page-repository.ts`, `src/server/services/page-service.ts`
- `src/web/features/sidebar/*`, `src/web/features/tabs/*`, `src/web/features/workspace/status-bar.tsx`, `right-sidebar.tsx`, `App.tsx`
- `src/web/config/index.ts` (`UI_TEXT`)
- `tests/recovery-migrations.test.ts` and new tests

## 6. Risks and mitigations

- Revision-backed restore may disagree with soft-delete restore — decide explicitly.
- Adding columns to `page_revisions` breaks exact-column-set assertions in migration tests — update them.
- Optimistic concurrency: a 409 must leave no revision and no operation row.

## 7. Verification gates (when implemented)

- Set/clear icon and color.
- Revision capture and undo restore.
- Trashed restore and permanent-delete purge.
- Migration test `tests/recovery-migrations.test.ts:116-132` updated; backup-refusal tests extended.
- Concurrency test: 409 leaves no revision/operation row (`page-service.ts:403-406,453-456`).

## 8. Out of scope

- Cloud sync, themes beyond Mantine tokens, arbitrary user-uploaded icons, and any change to accepted ADRs without a superseding ADR.
