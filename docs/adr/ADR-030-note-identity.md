# ADR-030: Per-Page Note Identity (Icons and Colours)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (decisions applied in implementation; formal owner sign-off still pending — see [PENDING_ACTIONABLE.md](../PENDING_ACTIONABLE.md)) |
| **Date** | 2026-11-28 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. This ADR records the per-page note identity semantics already implemented on `feature/external-ai-integration`. It does not supersede [ADR-004](ADR-004-canonical-block-json-format.md), [ADR-005](ADR-005-portable-data-layout.md), [ADR-008](ADR-008-page-hierarchy-and-workspace-tree.md), or any other accepted ADR. |

## Context

RTWiki pages needed an optional per-page identity — an icon and a colour — so users can distinguish notes visually across the workspace. The plan ([PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md](../PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md) §4.9, §6, Phase 8) marked this as requiring an ADR and six owner decisions before implementation. The implementation exists; this ADR records the decisions that were applied in implementation so the architecture, storage, revision, restore, purge, and UI contracts are explicit. It does **not** claim formal owner approval that did not happen.

## Decisions Applied in Implementation

The six decisions below are recorded as applied in implementation, with rationale visible in code and tests. Formal owner sign-off is still needed.

1. **Surfaces.** The identity is shown on six UI surfaces: the workspace tree, workspace tabs, the status bar, the right sidebar, the breadcrumb, and dashboard cards. The editor header exposes the one `PageIdentityPicker` control for changing it. All surfaces render through the shared `PageIdentityBadge` / `pageIdentityIconElement` / `noteIdentityColorVar` helpers; the tree host uses the same mapping imperatively.

2. **Storage.** `pages.icon` and `pages.color` are nullable `TEXT` columns added by migration `016_note_identity` (`src/server/database/migrations.ts`). `NULL` means unset and falls back to the page-type default. There is no CHECK constraint: the allowed values live once in `src/shared/schemas/note-identity.ts` (`NOTE_ICONS`, `NOTE_COLORS`, derived Zod enums and runtime guards) and are validated at API/service boundaries. A database CHECK would be a second source of truth that could drift and cannot be altered in place in SQLite.

3. **Revision capture.** `page_revisions.icon` and `page_revisions.color` are nullable `TEXT` columns added by the same migration. Identity writes capture a revision before the change, so an icon/colour change is undoable. The revision snapshot, insert, and row-to-snapshot paths carry identity; optimistic-concurrency failures (409) leave no revision and no operation row.

4. **Undo restore.** An explicit undo/restore to a named revision overwrites the page identity with the snapshot's values, including `NULL` (unset). This is implemented by `restoreIdentity: input.requireTrashed !== true` in `src/server/services/page-service.ts` and the conditional identity write in `src/server/repositories/page-repository.ts`.

5. **Trashed restore.** A normal trash restore keeps the row's current icon/colour. Soft delete does not clear identity, so "put it back as it was" preserves the row values rather than silently travelling back to the pre-delete snapshot. An explicit revision restore while trashed follows decision 4.

6. **Permanent delete purge.** Permanently deleting a page removes the row and its revisions; identity has no separate storage and no undo path may resurrect it. Backup refusal/validation already covers migration 016 through the required migration set derived from migration calls.

## Implementation Contract

- **Allowlist single source:** `src/shared/schemas/note-identity.ts` defines `NOTE_ICONS`, `NOTE_COLORS`, `NoteIcon`, `NoteColor`, Zod schemas, and runtime guards. No other module defines a second allowlist.
- **UI labels:** friendly accessible labels for icon/colour choices live in `src/web/config/index.ts` as `NOTE_ICON_LABELS` and `NOTE_COLOR_LABELS`, keyed by the shared unions. The picker uses these labels for `aria-label`s; stored keys remain unchanged.
- **API/contracts:** page create/update/import schemas and contracts accept nullable icon/colour; list/search/get payloads include them; duplicate copies them.
- **Migration:** `016_note_identity` adds nullable `icon`/`color` to `pages` and `page_revisions`. `tests/recovery-migrations.test.ts` asserts the migration name, required-migration membership, and the exact `page_revisions` column set including `icon` and `color`.

## Alternatives Considered

| Alternative | Reason not chosen |
|-------------|-------------------|
| Store raw hex colours | Rejected in implementation. Mantine theme colour names resolve through tokens, so theme changes update every surface without data migration. |
| Database CHECK constraint for allowlist | Rejected. It would duplicate the shared TypeScript allowlist and SQLite cannot alter a CHECK in place. Validation at API/service boundaries keeps one source of truth. |
| Restore identity from snapshot on every trash restore | Rejected. Normal trash restore should return the row as it was when trashed; only explicit revision undo should time-travel identity. |

## Consequences

- Page identity is optional, portable with the database, and covered by revision/restore/purge semantics.
- Adding a new icon or colour requires updating the shared allowlist, UI label maps, icon component mapping, and tests; TypeScript `Record<NoteIcon|NoteColor, ...>` typing makes omissions visible.
- The feature has no formal owner sign-off recorded before this ADR; the pending-action item tracks that gap.

## Risks

- **Owner sign-off gap.** The decisions were applied in implementation and are recorded here for traceability, but formal owner approval is still pending. If the owner wants different semantics, a follow-up change must preserve data safety and revision integrity.
- **Allowlist evolution.** Removing an allowlisted value would require a data migration and compatibility policy; adding values is low risk because of typed maps.

## Revisit Conditions

- Owner requests different icon/colour semantics, surfaces, or restore behaviour.
- A future theme/token system cannot represent the selected Mantine colour names.
- Identity needs to be exported/imported in a portable note-package format with its own compatibility contract.