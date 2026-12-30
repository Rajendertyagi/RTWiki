# RTWiki — Stage 2 Execution Plan Amendment

**Status:** Owner-approved decisions locked against `e9235fe` — ready for `WP-2-0` (no production edits yet).  
**Repository:** `Rajendertyagi/RTWiki` (`D:\Temp\RTWiki`)  
**Branch:** `feature/rust-backend-migration`  
**Current HEAD:** `e9235fe` (`WP-1B` landed and pushed; prior `3c6f3de` CI runs `52735716206`, `52735717083`, `52735434416` green; roadmap reorganized at `03ed281`).  
**Scope:** Windows-only desktop application. Supersedes Stage 2 ordering in [`docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md`](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) §0A; retains other stages except §10 below.

---

## 1. Local Verification & Evidence

Verified directly against `e9235fe` (2026-12-30):

- **Data model (`src-tauri/src/features/pages/models/records.rs`):** `Page` carries `content`, `i64` `position`/`version`, nullable `parent_id`/`deleted_at`/`icon`/`color`, `#[serde(default, skip_serializing_if = "Option::is_none")] pub backlink_count: Option<i64>`, and `#[serde(skip)] pub structure_version: i64`.
- **Route registration (`src-tauri/src/features/pages/routes/router.rs`):** `pages_router()` mounts static routes (`/batch`, `/batch-delete`, `/batch-move`, `/batch-restore`, `/trash`) ahead of `/{id}`. Place `/tree` right next to `/trash`.
- **List/trash implementations:**
  - `list_pages` and `list_trashed_pages` service entrypoints: `src-tauri/src/features/pages/service/queries.rs` (lines 56, 74).
  - `list_pages_core`: `src-tauri/src/features/pages/repo/search.rs:26`.
  - `list_trashed_pages_core`: `src-tauri/src/features/pages/repo/trash.rs:125`.
- **No-op write bug confirmed in both layers:**
  - `UpdatePageInput::is_noop()` (`src-tauri/src/features/pages/models/inputs.rs:136`).
  - `service::update_page` (`src-tauri/src/features/pages/service/pages_crud.rs:157`) returns `Ok(Some(existing))` before version check.
  - `repo::update_page_core` (`src-tauri/src/features/pages/repo/pages_crud.rs:168`, `if sets.is_empty()` at line 213) also returns `Ok(Some(existing))` before CAS check.
- **Shared TS & frontend transport:**
  - `src/shared/contracts/pages.ts` re-exports `Page` and `PageType` from `src/shared/schemas/pages.ts` (Zod runtime validation owner); `UpdatePageRequest.version` is optional only for client convenience in `src/web/services/pages-api.ts`.
  - `PagesResultSchema` consumers in `src/` (only 3 functions): `listAllPages` (`pages-api.ts:127`), `listPages` (`pages-api.ts:164`), and `listTrashedPages` (`pages-api.ts:412`).
  - `git grep '\.content'` across `src/web/features/{trash,finder,sidebar,workspace}/` found zero `Page.content` reads (only `document-toolbar.tsx:662` `menu.content(...)`), confirming Trash, Finder, and Sidebar can consume `PageSummary` directly.
- **Fixture inventory (`src-tauri/tests/fixtures/` — 15 files total):**
  - **12 Bun-era fixtures to retire:** `bun_page_responses.json` (`tests/pages_service/golden.rs:280`), `bun_schema_snapshot.json` (`tests/db_phase2/migrations.rs:176`), and 10 `phase0_{pages,attachments,import,schedule,settings}_{openapi,ai_tools}.json` (`tests/{pages,diagram,attachments,import,schedule,settings}_api/`).
  - **3 non-Bun fixtures — KEEP untouched:** `diagnostics-parity.json` (`tests/diagnostics_api/parity.rs:4`), `error-catalog.json`, and `parser-corpus-reference.json`.
- **OpenAPI test assertions (`src-tauri/tests/pages_api/openapi.rs`):** Asserts `bun_paths.len() == 13`, `rust_paths.len() == 26`, path order matching the Phase 0 capture, and `spec["components"] == {}`.
- **Verified upstream packages (2026-12-30):**
  - `ts-rs@12.0.1` (Docs.rs): MSRV **`1.88.0`** (<= pinned Rust `1.100.0`; note §0A previously listed `1.78`). Default feature: `serde-compat`. Programmatic export: `TS::export_all(&Config)` with `Config::with_out_dir(...)` and `Config::with_large_int("number")`. **Gotcha:** `#[serde(skip_serializing_if = "Option::is_none")]` alone does **not** omit `null` in `ts-rs`; **`#[ts(optional)]`** is required for optional-omitted fields (`backlink_count`).
  - `@tanstack/react-query@5.109.0` (npm): published 2026-12-28, 1 dep (`@tanstack/query-core`).

---

## 2. Execution Sequence

| Package | Work | Status / Dependency |
|---|---|---|
| **1B** | Remove `codemirror@6.0.2`, promote `@codemirror/commands@6.11.2` & `@codemirror/search@6.7.3`, update `@codemirror/view@6.44.5` & `@codemirror/lang-markdown@6.5.3` | **DONE & pushed (`e9235fe`)** |
| **2-0** | Capture comparable baseline measurements + full `Page`/`PagesResult` consumer inventory | Next (depends on `1B`) |
| **2-A** | Establish Rust-owned wire contracts (`ts-rs@12.0.1` or approved fallback) + drift check; zero wire changes | Depends on `2-0` |
| **2-B** | Atomic `PageSummary`/`PageDocument` split (list, search, **trash**), `GET /api/pages/tree`, consumers, and affected fixtures | Depends on `2-A` |
| **2-C** | Version-safe no-op writes in service + repo core + behavioral regression tests | Depends on `2-B` |
| **2-D** | Retire remaining Bun-era fixtures (10 `phase0_*` + `bun_schema_snapshot.json`) & expand contract coverage | Depends on `2-C` |
| **2-E** | Adopt `@tanstack/react-query@5.109.0` and delete redundant fetch/cache/abort plumbing | Depends on `2-D` |
| **2-F** | Full Windows CI verification, packaged desktop smoke, and comparable post-change measurements | Depends on `2-E` |

**Rules:** Every package leaves build and tests green. No temporary compatibility layers, dual server caches, or blanket upgrades. Stop immediately on unexplained contract changes.

---

## 3. `WP-2-0` — Baseline Measurements & Consumer Inventory

- Reuse `scripts/measure-bundle.ts`, `scripts/ci/windows-smoke-desktop.ps1`, `tests/browser/perf.pwspec.ts`, and `docs/PHASE_3_MEASUREMENT_REPORT.md` as format reference (do not create a second benchmark framework).
- Capture on the same Windows machine, WebView2 version, release profile, seed, and settings (record commit, toolchain, hardware, seed, page sizes, repetitions, raw observations, median/P95):
  - List/tree byte size and request count.
  - Cold/warm startup (≥5 pairs, median + range) and first tree render.
  - 1k/5k tree/title workload and 1k/10k/100k content-search corpus where practical.
  - Document-open latency, combined shell/WebView2 private working set, bundle raw/gzip.
  - Mark any metric lacking comparable instrumentation as non-comparable rather than inventing values.
- Inventory every `Page`, `PagesResult`, `listPages`, `listAllPages`, `listTrashedPages`, `.content` reader, mutation response, AI route, and fixture reference (`rg` + TS references); classify summary vs document.
- Record raw benchmark artifacts outside production data and save summary evidence in `docs/`.

---

## 4. `WP-2-A` — Rust-Owned Wire Contracts (Zero Wire Changes)

- **Recommended generator:** `ts-rs = "=12.0.1"` (MSRV `1.88.0`, default `serde-compat`) — **APPROVED by owner (2026-12-30)**.
  - Export only public wire DTOs via explicit test/dev command (`TS::export_all(&Config)` with `Config::with_out_dir("src/shared/contracts/generated")` and `Config::with_large_int("number")`), not on every production build.
  - Commit generated files to git; CI regenerates in a clean checkout and fails on `git diff --exit-code src/shared/contracts/generated/`.
  - Retain Zod for runtime validation and verify integer precision, nullable vs optional-omitted fields, and Serde compatibility.
- **Precision & Serde parity rules:**
  - Start with page wire DTOs and dependent enums (`PageType`, `NoteIcon`, `NoteColor`); expand to remaining changed contracts in `2-D`.
  - Keep `#[serde(skip)]` fields (`structure_version`) unexported.
  - Apply `#[ts(optional)]` on every `skip_serializing_if = "Option::is_none"` field (`backlink_count`) so generated TS emits `?:` instead of `| null`.
  - Audit every `i64` field (`version`, `position`, `backlink_count`, `total`) with explicit JS safe-integer bounds (`2^53 - 1`) and overflow tests; reject unsafe inputs before DB mutation.
  - Verify Zod schemas (`src/shared/schemas/pages.ts`) agree bidirectionally with generated types, and real serialized Rust fixtures pass Zod validation. Preserve stricter runtime validation (UUID, bounds, discriminants). Use `z.toJSONSchema()` only for supported shapes as explicit assertions, not full semantic proof.
  - Keep wire request DTOs separate from client convenience wrappers (`version` required on wire; optional only in `pages-api.ts`).
- **Acceptance gate:** Zero wire behavior change; `cargo test --locked`, `bun run typecheck`, `bun test`, and clean drift check pass.

---

## 5. `WP-2-B` — Atomic `PageSummary` / `PageDocument` Cutover

- **Exact affected areas:**
  - Rust: `models/records.rs`, `repo/pages_crud.rs`, `repo/search.rs`, `repo/trash.rs`, `service/queries.rs`, `service/pages_crud.rs`, `routes/router.rs`, `routes/handlers_pages.rs`, `routes/handlers_recovery.rs`, OpenAPI/AI manifest, `tests/pages_repo/`, `tests/pages_service/golden.rs`, `tests/pages_api/openapi.rs`.
  - Shared/Web: `src/shared/schemas/pages.ts`, `src/shared/contracts/pages.ts`, `src/web/services/pages-api.ts`, `src/web/hooks/use-pages-controller.ts`, plus consumers confirmed in `WP-2-0`.
- **Contract rules:**
  - `PageSummary` carries public metadata (`id`, `title`, `pageType`, `parentId`, `position`, `createdAt`, `updatedAt`, `deletedAt`, `version`, `icon`, `color`, `isTemplate`, `isSnippet`, optional `backlinkCount`); **strictly omits `content`**.
  - `PageDocument` contains the same metadata plus required `content`.
  - SQL queries for `list_pages_core`, `list_trashed_pages_core`, and the new tree snapshot **must never select `content`** (no load-and-discard).
  - Add `GET /api/pages/tree` in `pages_router()` before `/{id}`: returns complete living `PageSummary[]` + `total` in **one** `DbWorker` read transaction with deterministic `parent_id, position, id` ordering and snapshot-consistent `backlinkCount` (no N+1, no silent truncation).
  - OpenAPI/AI manifest visibility for `GET /api/pages/tree`: **APPROVED by owner (2026-12-30) — internal frontend infrastructure only.** Keep undocumented (no `utoipa` annotation, not `ai-safe`), matching `/api/pages/trash`, because AI already has page-listing operations. Add `/api/pages/tree` to the `absent` assertion list in `tests/pages_api/openapi.rs`.
  - Keep full `PageDocument` on detail/create/update/duplicate/convert responses; confirm move/batch/restore individually.
  - Content consumers explicitly fetch document by `id` (no empty-string placeholders or casts).
  - Remove `listAllPages` offset-pagination dedup loop (`pages-api.ts:127`) once `GET /api/pages/tree` is wired.
  - Preserve monotonic version observation and conflict latches; never let background summary observations silently advance an editor's offered version.
- **Fixture & OpenAPI updates (same commit, no blind blessing):**
  - Retire `bun_page_responses.json` with reviewed Rust-owned expected values; assert `content` absent on list/tree/trash and preserved on get/revision/operation.
  - Update `phase0_pages_openapi.json` / `phase0_pages_ai_tools.json` assertions deliberately (`rust_paths.len()` remains `26` because `/api/pages/tree` stays internal/undocumented; assert `/api/pages/tree` absent alongside `/api/pages/trash`; replace empty `components: {}` assertion with real schema/ref checks only if components become non-empty).
  - Leave unrelated `phase0_*` fixtures and `bun_schema_snapshot.json` for `2-D`.
- **Acceptance gates:** Empty/large tree, concurrent-mutation snapshot consistency, deleted exclusion, ordering ties, backlink counts, pagination/filter parity, Trash summary parity, document body preservation, `409` conflicts, targeted Rust suites (`pages_repo`, `pages_service`, `pages_api`, `contract_sweep`), `bun run typecheck && bun test && bun run build:web`, and targeted Playwright tests.

---

## 6. `WP-2-C` — Version-Safe No-Op Writes

- Inside the existing `BEGIN IMMEDIATE` transaction in `service::update_page` (`service/pages_crud.rs:157`) **and** inside `repo::update_page_core` (`repo/pages_crud.rs:168`):
  - Load existing page and compare `expected version` **before** any no-op return, search extraction, revision capture, or operation log.
  - Compare supplied fields against persisted values respecting omitted vs explicit `null` (`icon`, `color`); validate replacement content before accepting it.
  - Skip writes only when all effective persisted values match and no derived-state repair is required.
  - Preserve CAS (`WHERE id = ? AND version = ?`) for real writes; preserve missing-page `None`/`404` semantics.
  - No-op returns current `PageDocument` with zero version/timestamp/revision/log/search/link changes.
- **Tests:** Stale empty and stale identical requests (`409`), current empty/identical no-ops, explicit `null` clears vs no-op clears, mixed real/no-op fields, invalid content, rollback, and competing writers — asserting DB row counts and counters. No new crate.

---

## 7. `WP-2-D` — Remaining Fixture Retirement & Contract Coverage

- Retire the remaining 10 `phase0_*` OpenAPI/AI fixtures and `bun_schema_snapshot.json` only after replacement coverage is verified:
  - Replace `bun_schema_snapshot.json` with independent expected schema invariants + migration/backup checks.
  - Replace `phase0_{attachments,import,schedule,settings}_{openapi,ai_tools}.json` with reviewed Rust-owned snapshots/assertions preserving operation sets, visibility rules, error envelopes, and meaningful ordering.
- Explicitly **keep** `diagnostics-parity.json`, `error-catalog.json`, and `parser-corpus-reference.json`.
- Export remaining public DTOs where justified (never storage internals).
- Update `docs/API_ROUTE_INVENTORY.md` for changed routes (`GET /api/pages/tree`); confirm CI drift check + Zod/Serde parity.

---

## 8. `WP-2-E` — TanStack Query (`@tanstack/react-query@5.109.0`)

- Pin exact `@tanstack/react-query@5.109.0` (verified on npm 2026-12-28; 1 dep `@tanstack/query-core`).
- References: [query keys](https://tanstack.com/query/latest/docs/framework/react/guides/query-keys), [cancellation](https://tanstack.com/query/latest/docs/framework/react/guides/query-cancellation), [important defaults](https://tanstack.com/query/latest/docs/framework/react/guides/important-defaults).
- One `QueryClient`/provider + centralized key factory: tree, `document(id)`, filtered lists, links, schedule, trash, history, backups.
- Use `requestJson` with `AbortSignal`, `retry: false` (avoid stacking over transport retries), and explicit stale/refetch policy.
- **Boundaries:** Keep dirty drafts, editor runtime, selection, and conflict latches strictly outside `QueryClient`. Mutations send the editor's captured version (never an unrelated latest summary).
- **Lifecycle/restore safety:** Cancel relevant in-flight queries before applying confirmed results; block new reads/writes (including imperative `fetchQuery`/`prefetchQuery`) during restore/restart/close; fence late responses by lifecycle generation; clear stale data and version observations after restore; never cancel a committed mutation and pretend it rolled back.
- **Eviction:** Use `gcTime` first; add bounded inactive-document eviction (`QueryCache` public API, ~40 inactive docs / ~16 MB) only if `WP-2-0` measurements justify it (never evict active/dirty docs).
- **Removals (atomic after parity):** `use-page-links.ts` manual cache/inFlight map, `use-pages-controller.ts` fetch/seq/abort plumbing, `use-schedule-controller.ts` manual CRUD patches, manual fetch effects in Trash/History/Backup. Retain UI-only controller logic.

---

## 9. `WP-2-F` — Gates & Handoff

- Run `bun install --frozen-lockfile`, `format:check`, `lint`, `typecheck`, `build:web`, `bun test`, `verify-docs.ts`, `app-version.ts`, `check-file-sizes.ts`.
- Run `cd src-tauri && cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`.
- Run CI `full_verification=true` + Windows packaged desktop smoke + targeted Playwright (`close-dialog`, `backend-lifecycle`, page/editor/tree/search).
- Re-run `WP-2-0` measurements under identical conditions; investigate any regression before Stage 3.
- Report commits, CI run URLs, removed code/fixtures, drift-check result, and raw before/after numbers. Stage 3 requires independent approval.

---

## 10. Roadmap Amendments Beyond Stage 2

- **Stage 3 tree choice (`WP-3A`):** Keep owner-gated pending parity spike (`react-arborist@5.3.1` vs `@headless-tree/react@1.8.1` + `@tanstack/react-virtual@3.15.5`).
- **Stage 3 diagram runtime (`WP-3B`):** Verified locally that `src/web/features/html/diagram-frame-runtime.ts` attaches a `MutationObserver` on `document.body` to hydrate dynamically script-injected PlantUML/Graphviz blocks inside the iframe. Host-side `DOMParser` pre-rendering alone does not preserve that — require explicit parity or owner-approved removal of dynamic hydration before deleting the runtime and `@p10node/{graphviz,plantuml}`.
- **Stage 3 Mermaid:** Keep `mermaid@12.3.0` until v13 promotes to stable (or owner approves explicit pin).
- **Stage 5 & scope:** Compare against `WP-2-0` measurements; optional allocator (`mimalloc`) stays out by default; Windows-only scope preserved.
