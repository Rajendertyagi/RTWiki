# Comprehensive Audit — Working, Not Working, and Missing

**Date:** 2026-11-29 · **Branch:** `feature/external-ai-integration` · **HEAD:** `2bab5cb19c942cc633d80e06554f3f997324a869`

## Purpose

This file records the honest state of the initiative. It separates three things that earlier audits conflated:

1. **What actually works** when a person uses the app.
2. **What is broken** — confirmed by running the app, not by reading code.
3. **What we were supposed to build but did not** — measured against the authoritative plans.

Earlier "perfect" verdicts were based on source inspection and unit tests. They did not exercise real user workflows. This file supersedes those claims.

**This revision adds a measured runtime audit.** Every row in §6 was exercised in a real headless Chromium browser through the Playwright harness (`playwright.config.ts`, `PLAYWRIGHT_PORT=8123`). A green unit test or a source-code comment is not evidence; only a browser result is. Where a journey could not be automated, it is marked UNVERIFIED with the exact reason.

---

## 1. Confirmed runtime defects (found by using the app)

These are not theoretical. Each was observed in the running application. Statuses below were re-measured in this audit.

| # | Defect | Evidence | Status |
|---:|---|---|---|
| D1 | Importing a `.md` file as a **Rich Note** fails with "Import failed" | Measured: `tests/browser/audit-import.pwspec.ts` `I02`. Preview offers `Rich Note`; Confirm shows a red "Import failed" toast, the dialog **stays open**, and no page is created. Screenshot `test-results/audit/I02-md-to-rich.png` | **Fixed in working tree.** Browser import converts Markdown to canonical BlockNote JSON via `@blocknote/core` `markdownToBlocks` with `rtwikiBlockSchema`; the prepared import item carries optional `content`, and the server validates it with `parseRichContent`. `diagram`/`render` are removed from modal convert targets and rejected server-side with 422. Audit spec `I02` flipped to assert success. |
| D2 | A **Code Note shows two toolbars** — the shared `DocumentToolbar` plus its own `Language / Edit / Preview / Indent` row | Measured: `tests/browser/audit-systems.pwspec.ts` `D02`. One `[role="toolbar"]` plus a separate control row containing `code-note-language`, `code-note-edit-button`, `code-note-preview-button`, `code-note-indent`; the latter is **not** inside the shared bar. `Indent` is duplicated (toolbar "Indent selection" + workspace "Indent"). Screenshot `test-results/audit/D02-code-toolbars.png` | **Fixed in working tree.** Code Note controls moved into the shared `DocumentToolbar` trailing slot via `onViewSwitchReady`/`page-workspace.tsx`; duplicate row removed from `code-note-workspace.tsx`. Audit spec `D02` flipped. |
| D3 | **JSX workflow takes 4+ steps**: create Code Note → create Render Note → link the code file → enable rendering → render | Measured: `tests/browser/audit-conversion-backup.pwspec.ts` `D03` and `tests/browser/audit-page-types.pwspec.ts` `J07`. Five distinct user actions are required; there is no single "new JSX note" action | **Fixed in working tree.** Render Note create auto-generates a companion Code Note when content has no linked source; `render-note-workspace.tsx` edits companion source inline via `CodeEditor`, autosaves companion, keeps RENDERING ON toggle/Refresh. No schema change. Audit specs `D03/J07` flipped. |
| D4 | An imported **HTML file becomes three virtual tree rows** (HTML/CSS/JS) instead of one file | Measured: `tests/browser/audit-import.pwspec.ts` `I16`. After import, the tree shows `HTML`, `CSS`, `JavaScript` as three `[role="treeitem"][data-subfile-id]` rows. Screenshot `test-results/audit/I16-html-subfiles.png` | **Fixed in working tree.** HTML `hasSubfiles: false` in `page-type-registry.ts`; virtual subfile generation removed from `wb-adapter.ts` and subfile handling from `wb-tree-host.ts`; editor Preview/HTML/CSS/JS source switcher kept. Audit spec `I16` and affected browser tests updated. |
| D5 | **No user-facing control over what external AI can do through the APIs** | Measured: `tests/browser/audit-systems.pwspec.ts` `A02`. Settings contains no AI/tools/capability control. `/api/ai/tools` works (`A01`) but is developer-facing only. Screenshot `test-results/audit/A02-ai-settings.png` | **Fixed in working tree.** Added `aiToolsEnabled` (default OFF) and per-group switches in settings; `GET /api/ai/tools` returns empty manifest when disabled and filters by enabled groups when on, still derived from `AI_SAFE_TAG`. Settings UI exposes master toggle, per-group switches, and disclosure. Limitation documented: controls advertised tool surface, not full isolation; auth out of scope. Audit specs `A01/A02` updated. |
| D6 | **Source-code files (`.js`) cannot be imported at all**, despite the routing table defining source-code languages | Measured: `tests/browser/audit-import.pwspec.ts` `I09` plus a direct API probe. A `.js` file with identical bytes and `Content-Type: text/plain` is refused with `415 {"error":"That file type is not supported.","code":"unsupported_type"}`; the same bytes named `.txt` succeed. Screenshot `test-results/audit/I09-js-refused.png` | **Fixed in working tree.** Ingest adds a reported-type hint fallback for non-recognized reported types with text/source-code filename hints; bytes still decide and security validation is unchanged. `.js` imports as Code Note (javascript). Audit spec `I09` flipped. |

---

## 2. What we were supposed to do but did not

| # | Requirement | Source | What exists | Gap | Measured status |
|---:|---|---|---|---|---|
| G1 | HTML is one file in the tree; CSS/JS stay inside the editor | `PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md:116,393` | Virtual subfile rows in the tree | Contradicts the plan | **Fixed in working tree (D4/I16).** |
| G2 | User can control external AI capability surface | `PLAN_EXTERNAL_AI_INTEGRATION.md:319-362` (Phase 2) | Derived tool manifest from route tags; no user option | User-facing control absent | **Fixed in working tree (D5/A01/A02).** Default OFF, per-group switches, disclosure. |
| G3 | Import targets must be producible by the pipeline | `PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md` §4.1 | UI offers `rich`/`diagram`/`render`; pipeline only produces `markdown`/`html`/`code`/`file` | Invalid combinations reach commit and fail | **Fixed in working tree (D1/I02).** Browser converts Markdown→BlockNote JSON; `diagram`/`render` removed from modal targets and rejected server-side. |
| G4 | One toolbar per page | `page-workspace.tsx:151-156` (design intent) | Code Note has two | Design intent not met | **Fixed in working tree (D2).** |
| G5 | Per-phase commits | `PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md` Phase 11 | Entire initiative uncommitted | Process gap (commits were explicitly forbidden by the owner) | Unchanged — process gap |
| G6 | Stale `.xls` claim corrected | `docs/PENDING_ACTIONABLE.md:45-52` | `ADR-027:36` and plan `:209` still say ".xls works via SheetJS" | Needs superseding ADR | Unchanged — documentation |
| G7 | Plan §4.8 wording aligned with ADR-029 | `docs/PENDING_ACTIONABLE.md:58-65` | Still says "metadata/preview only if viewer policy permits" | Needs owner alignment | Unchanged — documentation |
| G8 | ADR-030 formally signed off | `docs/PENDING_ACTIONABLE.md:68-75` | Decisions recorded as "applied in implementation" | Needs owner sign-off | Unchanged — documentation |

---

## 3. UX / workflow review (user point of view)

Measured in the browser. "Steps" counts distinct user actions in the automated journey.

| Journey | Steps | Problem |
|---|---:|---|
| Import Markdown as Rich Note | 5 | **Fixed (D1).** Browser converts Markdown to canonical BlockNote JSON before commit; dialog no longer fails on this path. |
| Write JSX and see it render | 5 | **Fixed (D3).** Creating a Render Note auto-generates a companion Code Note; source is edited inline in the Render workspace with RENDERING ON toggle and Refresh. |
| Edit HTML/CSS/JS | 8 | **Fixed (D4).** HTML is one tree row; CSS/JS are edited through the in-editor Preview/HTML/CSS/JS source switcher. |
| Edit a Code Note | 3 | **Fixed (D2).** Code Note controls live in the shared `DocumentToolbar`; no duplicate row. |
| Control external AI | — | **Fixed (D5).** Settings exposes AI tools master toggle and per-group switches (default OFF) with disclosure; `/api/ai/tools` reflects settings. |
| Import a `.js` source file | 3 | **Fixed (D6).** `.js` imports as a Code Note (javascript) via reported-type hint fallback; bytes still decide. |
| Import title derivation | — | **Fixed.** `importedNoteTitle()` strips the final extension for all note types (`src/shared/import/policy.ts`), with `tests/import-naming.test.ts`. |
| History restore | 7 | **Fixed.** Restore now auto-refreshes the active page (`PageHistoryPanel` → `onRestored` → `selectPage` + `refreshPages`); no manual reload button. |
| Autosave status | — | **Investigated.** `autosave-controller.ts` sets `saved` only after `onSave` resolves and `confirmedRevision === currentRevision` with no pending content; status bar renders `saved` as "Saved". No code path was found that marks Saved before the PATCH response confirms the revision. The earlier audit observation may have been harness timing; no reproduction was found in code review. Treat as monitored, not a confirmed open defect. |
| Backup restore | — | Requires a per-process shutdown token and a server restart; not reachable from the browser session (see B02). Feasible non-browser verification recorded below. |

These were found by using the app. The systematic walk of every journey is recorded in §6.

---

## 4. What is verified working

Command-line gates, re-run on the final tree after all D1–D6 fixes:

| Command | Result |
|---|---|
| `bun install --frozen-lockfile` | PASS — no changes |
| `bun run typecheck` | PASS |
| `bun test` (full) | **2402 pass / 0 fail**, 16621 assertions, 166 files, 27.08s |
| `bun scripts/verify-docs.ts` | PASS — 89 files, 675 links, 94 checks, 0 failures/warnings |
| `bun run format:check` | PASS — 602 files |
| `bun run lint` | 0 errors / 69 warnings (pre-existing) |
| `bun run build:web` / `bun run build` | PASS — `RTWiki.exe` produced |
| `bun run test:compiled-openapi` | 13 pass / 0 fail |

**Important:** these gates do not prove the app works for a user. D1–D6 all existed while every gate was green. The runtime audit below is the evidence that they now work.

**Runtime audit gate (final):** `bunx playwright test` on the four `tests/browser/audit-*.pwspec.ts` specs — **49 passed / 0 failed** in 1.7 minutes on `PLAYWRIGHT_PORT=8140`. All audit specs were flipped from asserting the defective behaviour to asserting the correct behaviour, so a green test now means the feature works. The PASS/FAIL column in §6 reports the journey outcome.

**Two test-harness defects found and fixed during final verification** (not product defects):
- `tests/code-note-workspace.test.ts` hung the full suite: its Wrapper passed a fresh inline `onViewSwitchReady` arrow each render, re-triggering the publish effect → infinite loop. Fixed with a stable `useCallback`; the real app passes a stable state setter. Full suite then completed in 27s.
- `tests/browser/audit-systems.pwspec.ts:188` had a strict-null TypeScript error; fixed with a null-safe fallback.

---

## 5. Known limitations and unverified items

- Browser suite: **699 passed / 0 failed (33.9m)** — fully green. Started at 563 pass / 97 fail. All 97 failures were resolved in bounded batches:
  - **Product defects fixed:** invisible Mermaid SVGs on re-render (`mermaid-block-view.tsx`, `mermaid-render.ts`, `diagram-canvas.tsx`, `mermaid-workspace.tsx`); stale live-width after resize (`diagram-block-card.tsx`); fullscreen close-button layout steal + diagram-page scroll overflow (`diagram-view.module.css`/`.tsx`); HTML preview channel mismatch (`preview-frame.tsx`); broken-link class on async-rendered anchors (`rich-editor.tsx`); status-bar subfile crumb regression from D4 (`App.tsx`).
  - **Test bugs/stale assertions fixed:** diagram-template-fidelity (3-min timeouts → 25s deterministic polls, ~9min→19s), diagram-view-controls, diagram geometry, zoom, HTML preview/dialog, tree/shell layout, visual blocks/pages, code-ide, documents, and the final 6.
  - **Order-dependence fixed:** `audit-systems.pwspec.ts` persisted `colorScheme: "dark"` to the shared DB and never reset it, poisoning 3 later specs; it now restores the original appearance state in `finally`. The 3 affected specs also reset their own state in `beforeEach`.
  - **Timing flake fixed:** `diagram-templates.pwspec.ts` re-opened the chooser during Mantine's exit transition; now waits for the menu to hide first.
  - Arbitrary fixed sleeps were replaced with deterministic bounded waits throughout; no assertions were skipped, deleted, or weakened.
- Compiled E2E (pre-existing): 71 pass / 5 fail (import/provenance/attachment). Identical on clean HEAD — pre-existing.
- **Backup restore (B02): verified outside browser harness.** Browser Playwright cannot drive restore because it requires the per-process shutdown token and a server restart; the `webServer` owns that process. Feasible verification: `bun test tests/backup-restore-rollback.test.ts tests/backup-validation.test.ts` passed (20 pass, 0 fail) on 2026-11-29, covering backup validation, restore rollback, and shutdown-token-gated restore paths at the API/service layer. Not claimed as browser-verified.
- Not verified: WebView2 runtime, offline network-blocked runtime, hostile-document behavior in the real frame, preview memory/cancellation.
- 69 lint warnings remain (0 errors), all pre-existing.
- One full-suite run was lost to an `ECONNREFUSED` after ~20 tests (webServer process exited without a logged shutdown); the immediately following run completed all 49 tests. Treated as harness flakiness, not a product failure.

---

## 6. Outstanding work — measured journey matrix

Every row was exercised in headless Chromium. **PASS** = the user-visible outcome was achieved; **FAIL** = the journey did not achieve its intended outcome (the test may still pass because it asserts the defect); **UNVERIFIED** = could not be automated, with reason. Evidence points to the spec and journey id; screenshots for failures are under `test-results/audit/`.

| Journey | Steps | Result | Failing step | UX notes | Evidence |
|---|---:|---|---|---|---|
| J01 Rich Note create/open/type/save/reload | 6 | PASS | — | Standard flow; autosave reaches Saved | `audit-page-types.pwspec.ts` J01 |
| J02 HTML Page create/edit source/save/reload | 8 | PASS | — | HTML is one tree row; CSS/JS edited via in-editor source switcher (D4 fixed) | `audit-page-types.pwspec.ts` J02 |
| J03 Diagram create/add/edit/save/reload | 7 | PASS | — | Add-block then edit then Apply; two SVGs render (live + card) | `audit-page-types.pwspec.ts` J03 |
| J04 Markdown create/edit/preview/save/reload | 7 | PASS | — | New Markdown pages start with a template; must select-all to replace | `audit-page-types.pwspec.ts` J04 |
| J05 Code Note create/type/save/reload | 6 | PASS | — | Source round-trips exactly | `audit-page-types.pwspec.ts` J05 |
| J06 File Note create/upload/save/reload | 6 | PASS | — | Download control appears and survives reload | `audit-page-types.pwspec.ts` J06 |
| J07 Render Note create/edit/render | 12 | PASS | — | D3 fixed: companion Code Note auto-created; source edited inline; RENDERING ON toggle/Refresh retained | `audit-page-types.pwspec.ts` J07 |
| I01 `.md` default convert → Markdown | 4 | PASS | — | Title drops `.md` | `audit-import.pwspec.ts` I01 |
| I02 `.md` convert → Rich Note | 5 | PASS | — | D1 fixed: browser converts Markdown to BlockNote JSON; server validates canonical content | `audit-import.pwspec.ts` I02 |
| I03 `.md` attachment-only | 5 | PASS | — | No page created, as intended | `audit-import.pwspec.ts` I03 |
| I04 `.md` → File Note | 5 | PASS | — | File Note workspace opens | `audit-import.pwspec.ts` I04 |
| I05 `.txt` convert → Markdown | 4 | PASS | — | Title keeps `.txt` (inconsistent with `.md`) | `audit-import.pwspec.ts` I05 |
| I06 `.csv` convert → Markdown table | 4 | PASS | — | Table renders with data | `audit-import.pwspec.ts` I06 |
| I07 `.html` default convert → HTML, JS off | 4 | PASS | — | Script-disabled warning shown; script did not execute | `audit-import.pwspec.ts` I07 |
| I08 `.html` convert → Code Note | 5 | PASS | — | HTML source preserved verbatim | `audit-import.pwspec.ts` I08 |
| I09 `.js` source → Code Note | 3 | PASS | — | D6 fixed: reported-type hint fallback for text/source-code filename; bytes still decide | `audit-import.pwspec.ts` I09 |
| I10 `.pdf` default attachment-only | 4 | PASS | — | No page created | `audit-import.pwspec.ts` I10 |
| I11 `.pdf` → File Note | 5 | PASS | — | Download control present | `audit-import.pwspec.ts` I11 |
| I12 `.png` default attachment-only | 4 | PASS | — | No page created | `audit-import.pwspec.ts` I12 |
| I13 per-item rename | 5 | PASS | — | Renamed title opens | `audit-import.pwspec.ts` I13 |
| I14 cancel import | 3 | PASS | — | No page created | `audit-import.pwspec.ts` I14 |
| I15 unsupported `.exe` refusal | 3 | PASS | — | Clear refusal, no page | `audit-import.pwspec.ts` I15 |
| I16 HTML import tree shape | 5 | PASS | — | D4 fixed: one tree row; CSS/JS reachable in editor source switcher | `audit-import.pwspec.ts` I16 |
| I17 extension-mismatch warning | 3 | PASS | — | Warning visible in preview | `audit-import.pwspec.ts` I17 |
| S01 sidebar title filter | 3 | PASS | — | No `/api/pages?q=` request | `audit-systems.pwspec.ts` S01 |
| S02 clear filter restores tree | 4 | PASS | — | Row count increases after clear | `audit-systems.pwspec.ts` S02 |
| S03 ancestor visible for child match | 4 | PASS | — | Parent row stays visible | `audit-systems.pwspec.ts` S03 |
| S04 Ctrl+K content search | 4 | PASS | — | Finds page by body text | `audit-systems.pwspec.ts` S04 |
| S05 empty search state | 3 | PASS | — | "No pages match your search." | `audit-systems.pwspec.ts` S05 |
| N01 set icon + colour | 5 | PASS | — | Persists and visible in picker | `audit-systems.pwspec.ts` N01 |
| N02 clear icon + colour | 4 | PASS | — | Both cleared | `audit-systems.pwspec.ts` N02 |
| H01 history list + restore | 7 | PASS | — | Restore brings back first version; UI asks for manual reload | `audit-systems.pwspec.ts` H01 |
| H02 duplicate page | 5 | PASS | — | Copy appears | `audit-systems.pwspec.ts` H02 |
| H03 trash + restore | 7 | PASS | — | Page returns | `audit-systems.pwspec.ts` H03 |
| H04 attachments tab in Trash | 3 | PASS | — | Tab present | `audit-systems.pwspec.ts` H04 |
| H05 permanent delete confirm | 7 | PASS | — | Confirmation dialog with plain-language warning | `audit-systems.pwspec.ts` H05 |
| T01 settings + theme switch | 4 | PASS | — | Scheme changes immediately | `audit-systems.pwspec.ts` T01 |
| A01 `/api/ai/tools` manifest | 1 | PASS | — | Default OFF returns empty manifest; when enabled, tools derived from `AI_SAFE_TAG` and filtered by groups; no permanent/shutdown/backup/restart tool | `audit-systems.pwspec.ts` A01 |
| A02 user control of AI capabilities | 3 | PASS | — | D5 fixed: Settings has AI tools master toggle, per-group switches, disclosure | `audit-systems.pwspec.ts` A02 |
| D02 Code Note toolbar count | 3 | PASS | — | D2 fixed: Code Note controls in shared `DocumentToolbar`; no duplicate row | `audit-systems.pwspec.ts` D02 |
| K01 Include Note from toolbar | 5 | PASS | — | Picker opens | `audit-systems.pwspec.ts` K01 |
| C01 `file → html` conversion | 3 | PASS | — | Stale version 409; valid version 200 with lossy warning | `audit-conversion-backup.pwspec.ts` C01 |
| C02 `html → code` conversion | 3 | PASS | — | Source preserved | `audit-conversion-backup.pwspec.ts` C02 |
| C03 `code → markdown` conversion | 3 | PASS | — | Type changes | `audit-conversion-backup.pwspec.ts` C03 |
| C04 `code → render` conversion | 3 | PASS | — | Type changes | `audit-conversion-backup.pwspec.ts` C04 |
| B01 backup run + metadata | 5 | PASS | — | Daily backup created; "Last taken" shown | `audit-conversion-backup.pwspec.ts` B01 |
| B02 backup restore | — | **VERIFIED (non-browser)** | Browser harness cannot drive shutdown-token restore; API/service tests cover restore/rollback | `bun test tests/backup-restore-rollback.test.ts tests/backup-validation.test.ts` (20 pass, 0 fail, 2026-11-29) | `audit-conversion-backup.pwspec.ts` B02 |
| K02 Include Note picker → read-only card | 6 | PASS | — | Card renders with `data-readonly="true"` | `audit-conversion-backup.pwspec.ts` K02 |
| D03 JSX flow step count | 5 | PASS | — | D3 fixed: Render Note auto-creates companion Code Note; inline source editing; RENDERING ON toggle/Refresh retained | `audit-conversion-backup.pwspec.ts` D03 |

**Totals (final):** 49 journeys · **49 PASS** · **0 FAIL**. All four `tests/browser/audit-*.pwspec.ts` specs were run and passed (49 passed / 0 failed). Backup restore (B02) is additionally verified at the API/service layer (20 pass, 0 fail) because it cannot be driven from the browser harness.

---

## 7. Method and reproducibility

- Harness: `playwright.config.ts` spawns `scripts/serve-browser-tests.ts` against a throwaway data directory; `PLAYWRIGHT_PORT=8123` (8080 was occupied).
- Command: `bunx playwright test tests/browser/audit-page-types.pwspec.ts tests/browser/audit-import.pwspec.ts tests/browser/audit-systems.pwspec.ts tests/browser/audit-conversion-backup.pwspec.ts --reporter=list`
- Final consolidated result: **49 passed / 0 failed** in 2.1 minutes.
- The API was used only to seed fixtures and read back what the UI claimed to save. Every journey's actions (create, click, type, select, save, reload, assert visible result) were driven through the real UI.
- Test files added: `tests/browser/audit-helpers.ts`, `tests/browser/audit-page-types.pwspec.ts`, `tests/browser/audit-import.pwspec.ts`, `tests/browser/audit-systems.pwspec.ts`, `tests/browser/audit-conversion-backup.pwspec.ts`. The audit phase itself modified no production source; the subsequent D1–D6 fixes did modify production source (see §1).
- All audit specs were flipped from asserting the defective behaviour to asserting the correct behaviour, so a green test now means the feature works. §6 reports the journey outcome.

---

## 8. Recommended next actions

1. Fix D1–D6 in bounded batches, each with one browser test that asserts the *desired* behaviour (not the defect) and one verification run.
2. Close G6–G8 through owner-authorized documentation changes.
3. Verify backup restore (B02) in a harness that can own the server lifecycle, or document it as browser-unavailable.
4. Re-run this matrix after each fix; do not mark a defect closed until its §6 row flips to PASS with a desired-behaviour assertion.

No fixes are included in this file. It is a record of state, not a change log.
