# Pending — actionable items

**Snapshot date:** 2026-11-26 · **Branch:** `develop` · **HEAD:** `7e8580f` (in sync with `origin/develop`)

This file records the remaining **actionable** work. Accepted exceptions that need no action are deliberately excluded; see [theme-waivers.md](theme-waivers.md) for those.

## 1. Commit and push the W-005 changes

The desktop sidecar smoke test passed and W-005 was removed, but the resulting edits are **uncommitted**. `origin/develop` is at `7e8580f` with no unpushed commits; only these local edits remain:

- `docs/THEME_COVERAGE.md` — desktop sidecar spawn recorded as verified
- `docs/VISUAL_AUDIT_FINAL_REPORT.md` — finding F7, W-005 disposition, limitations
- `docs/theme-waivers.md` — W-005 row removed (waivers 12 → 11)
- `tests/theme-docs-sync.test.ts` — 11 expected IDs, non-vacuous W-005 removal assertion

**Action:** commit these four files and push to `origin/develop`. Awaiting owner authorization.

**Verification already run on this tree:** `bunx tsc --noEmit` clean; `bun run format:check` clean (511 files); `bunx biome lint` clean; `bun test` 2096 pass / 0 fail; `bun scripts/verify-docs.ts` PASS (0 failures/warnings).

## 2. W-004 — Mermaid theme-following

**Status:** deferred by owner Decision 2; left untouched at the owner's instruction.

**Blocker:** an owner go/no-go decision. If the answer is no, the waiver stays as a valid documented decision and no work is pending.

**If yes:**

1. Switch from scheme-only `theme: 'default' | 'dark'` (`src/web/features/rich-editor/blocks/mermaid-render.ts:117,175`) to Mermaid `theme: 'base'` with `themeVariables` derived from RTWiki semantic tokens.
2. Thread the active theme into `renderMermaidSvg` (it currently receives only `'default' | 'dark'`).
3. Keep `securityLevel: 'strict'`, `htmlLabels: false`, `look: 'classic'`, `layout: 'dagre'` intact — these are load-bearing and asserted by tests.
4. Verify contrast/readability across all 4 themes × 2 schemes; update `tests/mermaid-security.test.ts`, `tests/mermaid-cross-surface.test.ts`, `tests/browser/diagram-labels.pwspec.ts` and the docs; then remove W-004.

**Risk:** arbitrary theme colors can produce unreadable diagrams — this is why it was deferred. A contrast-validated mapping is required, not a blind palette injection.

## 3. W-006 — risky Mantine surface keys

**Status:** resolved — W-006 retired in Phase 5 (2026-12-14).

The three keys `--mantine-color-default`, `--mantine-color-disabled` and `--mantine-color-disabled-border` are emitted directly by `buildPrePaintSurfaceVariables` since Phase 2 (the fallback-log mechanism no longer exists). Phase 5 captured and visually inspected default and disabled controls (buttons, inputs, menu items) across all 4 themes × 2 schemes — `docs/evidence/w006-<theme>-<scheme>.png` (8 combos) — and every combo is visually distinct, backed by the default/disabled distinctness tests. W-006 is removed from [theme-waivers.md](theme-waivers.md); no action remains.

## 4. ADR-027 / plan stale `.xls` claim

**Status:** resolved by [ADR-038](adr/ADR-038-office-engine-file-note-viewer.md) (owner-authorized 2026-12-11). ADR-027 was not edited in place.

- [ADR-027-file-note-and-document-viewer.md:36](adr/ADR-027-file-note-and-document-viewer.md) states "`.xls` works via SheetJS." This was stale relative to the shipped File Note behaviour (legacy `.doc`/`.xls`/`.ppt` are refused at ingest by byte detection). ADR-038 supersedes that clause and records the corrected status.
- [PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md](PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md) §5.1 contained the same stale claim; corrected in the same authorized documentation change.
- [ADR-044](adr/ADR-044-legacy-office-view-only.md) supersedes ADR-038's deferred-legacy clause: legacy `.doc`/`.xls`/`.ppt` are now stored and previewed view-only in a File Note (no extracted text), classified from CFB stream names at ingest.

## Related proposed work (not part of this task)

[PLAN_EXTERNAL_AI_INTEGRATION.md](PLAN_EXTERNAL_AI_INTEGRATION.md) is a plan for external AI integration and recovery, approved by the owner with three targeted refinements on 2026-11-26. Its audit is in [PLAN_EXTERNAL_AI_INTEGRATION_AUDIT.md](PLAN_EXTERNAL_AI_INTEGRATION_AUDIT.md). Phase 0 of that plan is a hard gate; execute one phase at a time with review between phases.

## 5. Include Note plan wording alignment (ADR-029 / F3)

**Status:** pending owner alignment. Do **not** edit [PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md](PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md) as part of this task.

- [ADR-029](adr/ADR-029-include-note.md) records the owner-accepted scope decision that Include cards show metadata/text only for File Notes, with no inline viewer mounted inside an include card.
- The plan's §4.8 wording ("metadata/preview only if viewer policy permits") needs owner alignment with this implemented scope. The filePreviewAllowed flag was removed from the Include resolution because it implied an inline preview path that Include cards do not provide.

**Action:** owner to align the plan wording with ADR-029's metadata/text-only File Note include scope, or authorize the inline-preview behavior as a separate change.


## 6. ADR-030 note identity — formal owner sign-off

**Status:** pending owner sign-off. Do **not** edit [PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md](PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md) or any accepted ADR in place as part of this task.

- [ADR-030](adr/ADR-030-note-identity.md) records the six note icon/colour decisions as applied in implementation (surfaces, storage, revision capture, undo restore, trashed restore, permanent-delete purge). The implementation exists on `feature/external-ai-integration`; the ADR makes the contract explicit but does **not** claim formal owner approval.
- The plan's §4.9 still describes these as owner decisions required before implementation. That wording is now stale relative to the implemented code, but correcting it requires owner-authorized plan/doc alignment.

**Action:** owner to review ADR-030 and either formally sign off on the recorded decisions or authorize a follow-up change if different semantics are wanted. If sign-off is given, update ADR-030 status wording and align plan §4.9 in an owner-authorized doc change.
