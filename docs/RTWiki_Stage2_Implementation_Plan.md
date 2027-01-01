# RTWiki — Stage 2 Execution Plan Amendment

**Status:** `WP-2-0` through `WP-2-F` complete and locally verified (`WP-2-E` at `0566515`, CI `53091073116`, 9/9 green; `WP-2-F` closeout measurements recorded in `docs/STAGE_2_BASELINE_REPORT.md` §9) — paused before Stage 3 awaiting independent Stage 2 approval.  
**Repository:** `Rajendertyagi/RTWiki` (`D:\Temp\RTWiki`)  
**Branch:** `feature/rust-backend-migration`  
**Audited Reference HEAD:** `0566515` (`WP-2-0` at `3d253b3`; `WP-2-A` at `0d73669`, CI `52774691808`; `WP-2-B2` at `21a2332`, CI `52804937252`; `WP-2-B3` at `82b8472`, CI `52886908376`; `WP-2-B4` complete at `c319093`, CI `52932355573` 9/9 green; `WP-2-C` complete at `342fdc7`, CI `53016285098` 9/9 green; `WP-2-D` complete at `ef39ac7` / `21c40b9`, CI `53030307339` green; `WP-2-E` complete at `0566515`, CI `53091073116` 9/9 green; `WP-2-F` closeout commit follows).
**Scope:** Windows-only desktop application. Supersedes Stage 2 ordering in [`docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md`](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) §0A; retains other stages except §10 below.

---

## 1. Local Verification & Evidence

Verified directly against `0d73669` (2026-12-30):

- **Data model (`src-tauri/src/features/pages/models/records.rs`):** `Page` carries `content`, `i64` `position`/`version`, nullable `parent_id`/`deleted_at`/`icon`/`color`, `#[serde(default, skip_serializing_if = "Option::is_none")] #[ts(optional)] pub backlink_count: Option<i64>`, and `#[serde(skip)] pub structure_version: i64`.
- **Route registration (`src-tauri/src/features/pages/routes/router.rs`):** `pages_router()` mounts static routes (`/batch`, `/batch-delete`, `/batch-move`, `/batch-restore`, `/trash`) ahead of `/{id}`. Place `/tree` right next to `/trash`.
- **List/trash implementations:**
  - `list_pages` and `list_trashed_pages` service entrypoints: `src-tauri/src/features/pages/service/queries.rs` (lines 56, 89).
  - `list_pages_core`: `src-tauri/src/features/pages/repo/search.rs:24`.
  - `list_trashed_pages_core`: `src-tauri/src/features/pages/repo/trash.rs:125`.
- **No-op write bug confirmed in both layers:**
  - `UpdatePageInput::is_noop()` (`src-tauri/src/features/pages/models/inputs.rs:136`).
  - `service::update_page` (`src-tauri/src/features/pages/service/pages_crud.rs:157`) returns `Ok(Some(existing))` before version check.
  - `repo::update_page_core` (`src-tauri/src/features/pages/repo/pages_crud.rs:179`, `if sets.is_empty()` at line 232) also returns `Ok(Some(existing))` before CAS check.
- **Shared TS & frontend transport:**
  - `src/shared/contracts/pages.ts` re-exports Rust-owned `ts-rs` wire DTOs from `src/shared/contracts/generated/index.js`, while `src/shared/schemas/pages.ts` retains Zod runtime validation with safe-integer bounds (`0..=Number.MAX_SAFE_INTEGER` / `1..=Number.MAX_SAFE_INTEGER`); `UpdatePageRequest.version` is optional only for client convenience in `src/web/services/pages-api.ts`.
  - `PagesResultSchema` consumers in `src/` (only 3 functions): `listAllPages` (`pages-api.ts:133`), `listPages` (`pages-api.ts:167`), and `listTrashedPages` (`pages-api.ts:415`).
  - `git grep '\.content'` across `src/web/features/{trash,finder,sidebar,workspace}/` found zero `Page.content` reads (only `document-toolbar.tsx:662` `menu.content(...)`), confirming Trash, Finder, and Sidebar can consume `PageSummary` directly.
- **Fixture inventory (`src-tauri/tests/fixtures/` — 16 files total):**
  - **12 Bun-era fixtures to retire:**
    - `WP-2-B2`: `bun_schema_snapshot.json` (`tests/db_phase2/migrations.rs:176`) — must retire atomically with `002_page_preview.sql`.
    - `WP-2-B3`: `bun_page_responses.json` (`tests/pages_service/golden.rs:280`), `phase0_pages_openapi.json` (`tests/pages_api/openapi.rs:3`), and `phase0_pages_ai_tools.json` (`tests/pages_api/openapi.rs:4`, `tests/diagram_api/manifest.rs:3`).
    - `WP-2-D`: 8 remaining `phase0_{attachments,import,schedule,settings}_{openapi,ai_tools}.json` (`tests/{attachments,import,schedule,settings}_api/manifest.rs`).
  - **4 non-Bun fixtures — KEEP:** `diagnostics-parity.json` (`tests/diagnostics_api/parity.rs:4`), `error-catalog.json`, `parser-corpus-reference.json`, and `pages-wire-parity.json` (`WP-2-A` Rust-serialized wire parity fixture, regenerated and drift-checked in `tests/contract_export.rs`).
- **OpenAPI test assertions (`src-tauri/tests/pages_api/openapi.rs` & `src-tauri/tests/diagram_api/manifest.rs`):** Asserts `bun_paths.len() == 13`, `rust_paths.len() == 26`, path order matching the Phase 0 capture, and `spec["components"] == {}`. Both test files consume `phase0_pages_ai_tools.json`.
- **Verified upstream packages (2026-12-30):**
  - `ts-rs@12.0.1` (Docs.rs): MSRV **`1.88.0`** (<= pinned Rust `1.100.0`). Default feature: `serde-compat`. Programmatic export: `TS::export_all(&Config)` with `Config::with_out_dir(...)`, `Config::with_large_int("number")`, and **`Config::with_import_extension(Some("js"))`** (or `TS_RS_IMPORT_EXTENSION=js`, required because RTWiki's `src/shared/` uses ESM `.js` relative imports).
  - **`ts-rs@12.0.1` Serde gotchas verified in changelog/docs:**
    1. `#[serde(skip_serializing_if = "Option::is_none")]` alone does **not** remove `null` in `ts-rs` — add **`#[ts(optional)]`** on `backlink_count` (and any optional-omitted field) so TS emits `?: number` instead of `number | null`.
    2. `Option<Option<T>>` with `#[serde(default, deserialize_with = "deserialize_double_option")]` (`UpdatePageInput.icon`, `.color`) requires **`#[ts(optional = nullable)]`** (emitting `icon?: NoteIcon | null`, matching Zod's `.nullable().optional()`).
  - `zod@4.6.7` (official docs): `z.toJSONSchema(schema)` defaults to `io: "output"` (`additionalProperties: false`); pass `{ io: "input" }` when checking request DTO schemas.
  - `@tanstack/react-query@5.109.0` (npm): published 2026-12-28, 1 dep (`@tanstack/query-core`).
- **SQLite storage & query optimization audit (`001_initial.sql`, `service/queries.rs`):**
  - `idx_pages_parent_position ON pages(parent_id, position) WHERE deleted_at IS NULL` already exists and aligns with `GET /api/pages/tree` (`WHERE deleted_at IS NULL ORDER BY parent_id, position, id`).
  - `GET /api/pages/tree` proposes computing `backlink_count` via a single SQL statement (`LEFT JOIN (SELECT pl.target_id, COUNT(*) ... FROM page_links pl INNER JOIN pages src ON src.id = pl.source_id WHERE src.deleted_at IS NULL GROUP BY pl.target_id)`) inside one `DbWorker` read transaction — **subject to `EXPLAIN QUERY PLAN` verification and repeatable benchmarks** against the existing chunked `count_backlinks_by_target_core` path on realistic page/link counts before locking the query shape.
  - *Row-layout note (for Stage 5):* In `001_initial.sql`, `content` is column 3 (before `parent_id`, `position`, `page_type`, etc.). Omitting `content` from `SELECT` eliminates Rust `String` allocations, JSON serialization, HTTP transfer, and JS heap retention of page bodies; if Stage 5 benchmarks still show SQLite overflow-page scan overhead on large corpora, a covering index or column/table adjustment is a Stage 5 evidence-gated decision.
- **Complete Frontend Surface Coverage & Preview Parity Audit (verified against `PAGE_TYPE_REGISTRY`, `page-plain-text.ts`, and Rust `extract_searchable_content` + `search_content_for_page_core`):**
  1. **Dashboard `PageCard` (`src/web/features/dashboard/page-card.tsx:36`) & Rich Editor `LinkedPageBlock` (`src/web/features/rich-editor/blocks/linked-page-block.tsx:168`, via `App.tsx:389` & `rich-editor.tsx:600`):** Both call `pagePreviewText(page)` (120-char plain-text preview). **Audit proved `search_index.content` is NOT equivalent to `pagePreviewText()` across all 7 page types:**
     - `rich`: `search_content_for_page_core` appends extracted attachment text (`attachments.rs:122`) and preserves newlines; `richPlainText` excludes attachment text and collapses whitespace.
     - `markdown`: `extract_searchable_content` stores raw Markdown (only stripping inline comments); `markdownPlainText` strips fenced code blocks, headings, list/quote markers, images, link URLs, emphasis, and collapses whitespace.
     - `code` & `render`: `extract_searchable_content` preserves raw newlines/indentation; `codePlainText`/`renderPlainText` collapse whitespace (`normalise`).
     - `file`: `search_content_for_page_core` appends extracted attachment body text after `displayName + detectedFormat`; `filePlainText` returns only `normalise(displayName + ' ' + detectedFormat)`.
     - `html`: both strip tags, but `htmlPlainText` uses a double-strip pass around entity decode and collapses whitespace; verify exact parity against `extract_searchable_html`.
     - `diagram`: both return `""` (exact match).
     - *Trashed pages:* `soft_delete_page_core` (`repo/trash.rs:101`) deletes `search_index` rows, so `search_index` is absent for trashed pages (Trash view does not render body previews).
     - **Binding `WP-2-B2` preview storage & migration rule (P1):** Do **not** substitute `search_index.content` for previews. Only after `WP-2-B1` durable migration infrastructure passes, persist `preview_text TEXT NOT NULL DEFAULT ''` on `pages` via additive migration `002_page_preview.sql` + transactional Rust backfill of **all pages (including trashed pages)** in `src-tauri/src/core/db/migrations/runner.rs`, computed by one Rust preview extractor covering all 7 `PAGE_TYPE_REGISTRY` types (preserving existing extraction semantics and the 120 UTF-16-unit limit, truncated at a valid Unicode boundary rather than producing an invalid surrogate). Recompute `preview_text` transactionally whenever `content` **or** `page_type` changes across **all 4 production content-writing SQL sites** verified at `0d73669`:
       1. `src-tauri/src/features/pages/repo/pages_crud.rs:31` (`create_page_core` — covers create, batch-create, import)
       2. `src-tauri/src/features/pages/repo/pages_crud.rs:252` (`update_page_core` — covers update, convert, diagram edit, file-note update)
       3. `src-tauri/src/features/pages/repo/pages_crud.rs:388` (`duplicate_page_core`)
       4. `src-tauri/src/features/pages/repo/restore.rs:316` (`restore_living_page_core`)
  2. **Shared On-Demand Document Fetcher — Zero Temporary Custom Cache (P2):**
     - Affected surfaces: Markdown `:::include` (`markdown-workspace.tsx:653`, `markdown-include.ts`), Rich `IncludeBlock` (`rich-editor.tsx:612`, `include-resolution.ts:103`), `/snippet` loaders (`snippet-sources.ts` ← `code-note-workspace.tsx:178`, `markdown-workspace.tsx:478`, `slash-menu.tsx:126`), and Markdown Export (`App.tsx:738-750` `handleExportPage`).
     - **Binding `WP-2-B3` rule:** Do **not** build a temporary custom document cache or dependency database. Install `@tanstack/react-query@5.109.0` and establish one `QueryClient` + one document query-key factory directly in `WP-2-B3`, using official `queryOptions`, `useQuery`, `useQueries`, `fetchQuery`, `invalidateQueries`, and `AbortSignal` cancellation (`requestJson`, `retry: false`, lifecycle generation fencing). `WP-2-E` then migrates the remaining controllers (`use-pages-controller.ts`, `use-schedule-controller.ts`, `use-page-links.ts`, Trash/History/Backup) onto the same `QueryClient` and deletes the legacy fetch boilerplate.
  3. **HTML Preview Bridge (`src/web/features/html/preview-document.ts:216`):** Posts `rtwiki-bridge-request` (`op: "listPages"`), which is currently unwired on the host (`render-note-workspace.tsx:241-244` handles only Render-note `readNote`/`showMessage`). Treat the unwired HTML `listPages` bridge as **outside `WP-2-B`**; do not implement new bridge functionality.

---

## 2. Execution Sequence

| Package | Work | Status / Dependency |
|---|---|---|
| **1B** | Remove `codemirror@6.0.2`, promote `@codemirror/commands@6.11.2` & `@codemirror/search@6.7.3`, update `@codemirror/view@6.44.5` & `@codemirror/lang-markdown@6.5.3` | **DONE & pushed (`e9235fe`)** |
| **2-0** | Capture comparable baseline measurements + full `Page`/`PagesResult` consumer inventory ([`docs/STAGE_2_BASELINE_REPORT.md`](STAGE_2_BASELINE_REPORT.md)) | **DONE (`WP-2-0`)** |
| **2-A** | Establish Rust-owned wire contracts (`ts-rs = "=12.0.1"`) + drift check + safe-integer enforcement | **DONE & CI green (`0d73669`, run `52774691808`)** |
| **2-B0** | Complete performance baseline (repeat warm RAM, 1k/5k corpus payload/request/tree/doc-open latency, backlink-count baseline) | **DONE (`docs/STAGE_2_BASELINE_REPORT.md` §6)** |
| **2-B1** | Durable migration infrastructure (ordered registry, prefix reference schema, prefix admission, backup validation & restore migration) | **DONE** |
| **2-B2** | Preview storage & migration (`002_page_preview.sql`, full backfill incl. trash, 7-type Rust extractor parity, 4 write sites, retire `bun_schema_snapshot.json`) | **DONE & CI green (`21a2332`, run `52804937252`)** |
| **2-B3** | Atomic `PageSummary`/`PageDocument` API & frontend cutover (`GET /api/pages/tree`, TanStack Query document queries & recursive includes, wire contracts, both AI manifest tests, Bun page/pages-API fixture retirement) | **DONE & CI green (`82b8472`, run `52886908376`)** |
| **2-B4** | Integration & acceptance verification (DB/backup/migration/preview/include/contract/CI/measurement gates) | **DONE & CI green (`c319093`, run `52932355573`, 9/9; re-audit PASS)** |
| **2-C** | Version-safe no-op writes in service + repo core + diagram edit + import callers + behavioral regression tests & write-reduction measurements | **DONE & CI green (`342fdc7`, run `53016285098`, 9/9)** |
| **2-D** | Retire remaining 8 Bun-era `phase0_*` fixtures & expand contract coverage | **DONE & CI green (`ef39ac7`, run `53030307339`; `21c40b9` verified in `WP-2-E` CI)** |
| **2-E** | Migrate remaining controllers onto `@tanstack/react-query@5.109.0` and delete redundant fetch/cache/abort plumbing | **DONE & CI green (`0566515`, run `53091073116`, 9/9)** |
| **2-F** | Full Windows CI verification, packaged desktop smoke, and comparable post-change measurements | **DONE (all gates, 39/39 targeted Playwright, 5/5 desktop smoke, 4/4 benchmark suites recorded in `docs/STAGE_2_BASELINE_REPORT.md` §9; final closeout CI dispatched)** |

**Rules:** Each package must remain independently buildable and testable. No unrelated upgrades, temporary compatibility layers, duplicate caches, or patch fixes. Stop immediately on unexplained contract changes.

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
- **Completed evidence:** Recorded in [`docs/STAGE_2_BASELINE_REPORT.md`](STAGE_2_BASELINE_REPORT.md) (`1880824`): exact bundle baseline, 5 cold/warm packaged Windows desktop smoke pairs (`3,439 ms` / `3,021 ms` median `time_to_health_ms`; `9.30` / `9.49 MiB` shell Private WS; `147.05` / `147.40 MiB` combined Private WS), complete contract consumer inventory, 4-site Rust content-write SQL inventory, and 15-file fixture inventory. Uninstrumented corpus/queue metrics (and absent `tests/browser/perf.pwspec.ts`) are explicitly marked non-comparable rather than invented.

---

## 4. `WP-2-A` — Rust-Owned Wire Contracts (Zero Wire Changes)

- **Recommended generator:** `ts-rs = "=12.0.1"` (MSRV `1.88.0`, default `serde-compat`) — **APPROVED by owner (2026-12-30)**.
  - Export only public wire DTOs via explicit test/dev command (`TS::export_all(&Config)` with `Config::with_out_dir("src/shared/contracts/generated")` and `Config::with_large_int("number")`), not on every production build.
  - Commit generated files to git; CI cleans `src/shared/contracts/generated/`, regenerates bindings in a clean checkout, and fails if **`git status --porcelain -- src/shared/contracts/generated/`** is non-empty (catching modified, deleted, **and untracked** generated files — `git diff --exit-code` alone is insufficient).
  - Retain Zod for runtime validation and verify integer precision, nullable vs optional-omitted fields, and Serde compatibility.
- **Precision & Serde parity rules:**
  - Start with page wire DTOs and dependent enums (`PageType`, `NoteIcon`, `NoteColor`); expand to remaining changed contracts in `2-D`.
  - Keep `#[serde(skip)]` fields (`structure_version`) unexported.
  - Apply `#[ts(optional)]` on every `skip_serializing_if = "Option::is_none"` field (`backlink_count`) so generated TS emits `?:` instead of `| null`.
  - **Safe-integer enforcement (intentional validation change — generating `number` alone is insufficient):** Enforce JS safe-integer bounds (`0..=9_007_199_254_740_991` / `1..=9_007_199_254_740_991`, `2^53 - 1`, preserving `Number.MAX_SAFE_INTEGER` as the frontend's append-to-end `newPosition` sentinel) across the entire contract surface:
    1. **Incoming HTTP/service requests (`400`):** Reject out-of-range integer inputs (`version`, `expectedVersion`, `position`, `newPosition`, `offset`) before any DB mutation.
    2. **Outgoing DB reads (`500` / `CoreError::IntegrityFailed`):** Validate every `i64` wire field read from SQLite (`Page.version`, `Page.position`, `SiblingRef.position`, `RevisionSnapshot.version`, `PageListResult.total`, merged `Page.backlink_count`) so corrupted or out-of-range stored integers can never silently lose precision across the JSON/JS boundary.
    3. **Every `version` increment & position calculation (`500` / `CoreError::IntegrityFailed`):** Guard all 4 SQL `version` increment sites (`update_page_core`, `write_sibling_order` on restore, `move_page_core` across parents, `restore_living_page_core`) plus `next_child_position_core` and `duplicate_page_core` with checked safe-integer bounds (`checked_next_version` / `ensure_safe_js_int`) so incrementing from `2^53 - 1` fails cleanly instead of persisting `2^53`.
    4. **Zod runtime schemas (`src/shared/schemas/pages.ts`):** Enforce `.int().max(Number.MAX_SAFE_INTEGER)` on `PageSchema` (`position`, `version`, `backlinkCount`), `PagesResultSchema.total`, `MoveReconciliationSchema` sibling `position`, `UpdatePageSchema.version`, `ConvertPageSchema.expectedVersion`, and `UpdateDiagramSourceSchema.version`.
    - Explicitly unit- and integration-tested for `2^53 - 1` (accepted) and `2^53` (rejected) across incoming requests, outgoing reads, version increments, and Zod schemas.
  - Verify Zod schemas (`src/shared/schemas/pages.ts`) agree bidirectionally with generated types, and real serialized Rust fixtures pass Zod validation. Preserve stricter runtime validation (UUID, bounds, discriminants). Use `z.toJSONSchema()` only for supported shapes as explicit assertions, not full semantic proof.
  - Keep wire request DTOs separate from client convenience wrappers (`version` required on wire; optional only in `pages-api.ts`).
- **Acceptance gate:** Existing API payload shapes and runtime behavior preserved except the explicitly approved safe-integer validation change above; `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `bun run typecheck`, `bun run format:check`, `bun run lint`, `bun test`, `bun run build:web`, and clean drift check pass.

---

## 5. `WP-2-B` — Staged `PageSummary` / `PageDocument` Cutover (`WP-2-B0`–`WP-2-B4`)

Each sub-package (`2-B0` through `2-B4`) must remain independently buildable and testable. No unrelated upgrades, temporary compatibility layers, duplicate caches, or patch fixes. Preserve `WP-2-A` safe-integer enforcement (`1..=9_007_199_254_740_991` for versions, `0..=9_007_199_254_740_991` for positions/totals/backlink counts) and CI drift checks across `src/shared/contracts/generated/` and `src-tauri/tests/fixtures/pages-wire-parity.json`.

### 5.1 `WP-2-B0` — Complete Performance Baseline

Before production changes:
- Repeat the incomplete warm RAM measurement (`STAGE_2_BASELINE_REPORT.md` Pair 5 warm) using a consistent WebView2 readiness condition.
- Capture 1k / 5k seeded corpus list payload sizes, request counts, first-tree rendering latency, and document-open latency.
- Benchmark the existing backlink-count implementation (`count_backlinks_by_target_core`).
- Preserve reproducible datasets, measurement scripts, and raw results in `docs/STAGE_2_BASELINE_REPORT.md`.
- Benchmark the proposed `GET /api/pages/tree` SQL during `WP-2-B3` against this baseline.

### 5.2 `WP-2-B1` — Durable Migration Infrastructure

Extend the existing migration runner, registry, admission, and reference-schema infrastructure (`src-tauri/src/core/db/migrations/{mod,registry,runner,schema}.rs`, `src-tauri/src/core/db/admission.rs`, `src-tauri/src/core/db/worker/thread.rs`, `src-tauri/src/shell/backend/startup_session.rs`, `src-tauri/src/features/backup/{validation.rs,restore_service/verify.rs}`):
- Maintain one authoritative ordered migration registry (`MIGRATION_NAMES`).
- Support reference-schema generation up to a specified migration using the same runner.
- Accept only exact current histories or verified non-empty strict prefixes; reject unknown, reordered, duplicated, skipped, or malformed histories.
- Validate historical databases against their corresponding historical reference schema before mutation.
- Apply pending migrations transactionally, and verify the latest schema before allowing normal application operations.
- Reuse the same history/schema validator for startup, backup validation, and restoration.
- Validate historical backups without modifying the original backup; migrate and verify the restore candidate before activating it.
- Preserve existing rollback and recovery mechanisms.
- Do not add a migration framework, duplicate schema definitions, or bypass admission.
- **Tests:** Historical admission, invalid histories (unknown, reordered, duplicated, skipped, malformed), schema mismatches, failed migration rollback, and historical/current backup restoration.

### 5.3 `WP-2-B2` — Preview Storage and Migration

Introduce `002_page_preview.sql` only after `WP-2-B1` passes:
- Add `preview_text TEXT NOT NULL DEFAULT ''` on `pages` via `002_page_preview.sql`.
- Backfill **all** pages, including trashed pages (`deleted_at IS NOT NULL`), within the migration transaction.
- Use one Rust preview extractor covering all 7 `PAGE_TYPE_REGISTRY` page types; do **not** substitute `search_index` content for previews.
- Preserve existing extraction semantics and the 120 UTF-16-unit limit, truncating at a valid Unicode boundary rather than producing an invalid surrogate.
- Verify cross-language parity against existing TypeScript extractors (`pagePreviewText` / `page-plain-text.ts`), including malformed content, whitespace, nested blocks, attachments, and Unicode.
- Recompute `preview_text` transactionally whenever `content` **or** `page_type` changes across all 4 production write sites:
  - `create_page_core` (`src-tauri/src/features/pages/repo/pages_crud.rs:31`)
  - `update_page_core` (`src-tauri/src/features/pages/repo/pages_crud.rs:252`)
  - `duplicate_page_core` (`src-tauri/src/features/pages/repo/pages_crud.rs:388`)
  - `restore_living_page_core` (`src-tauri/src/features/pages/repo/restore.rs:316`)
- Verify conversion, import, duplication, revision restoration, and trash restoration.
- **Retire `bun_schema_snapshot.json` in `WP-2-B2` (not `WP-2-D`):** Replace `tests/db_phase2/migrations.rs:131` with independently asserted schema invariants, historical `001_initial` → `002_page_preview` upgrade tests, data preservation, and rollback tests.
- Do not introduce additional tables, indexes, or background preview jobs without measured justification.

### 5.4 `WP-2-B3` — Atomic API and Frontend Cutover

Implement the `PageSummary` / `PageDocument` separation as one coherent integration change:
- **Exact affected areas:**
  - Rust: `models/records.rs`, `repo/pages_crud.rs`, `repo/search.rs`, `repo/trash.rs`, `repo/links.rs`, `service/queries.rs`, `service/pages_crud.rs`, `routes/router.rs`, `routes/handlers_pages.rs`, `routes/handlers_recovery.rs`, OpenAPI/AI manifest, `tests/contract_export.rs`, `tests/pages_repo/`, `tests/pages_service/golden.rs`, `tests/pages_api/openapi.rs`, `tests/diagram_api/manifest.rs`, `tests/sqlite_tuning_bench.rs`.
  - Shared/Web: `src/shared/contracts/generated/`, `src/shared/schemas/pages.ts`, `src/shared/contracts/pages.ts`, `src/web/services/pages-api.ts`, `src/web/hooks/use-pages-controller.ts`, `src/web/features/workspace/quick-edit-dialog.tsx`, `src/web/features/dashboard/page-card.tsx`, `src/web/App.tsx`, `src/web/features/markdown/markdown-workspace.tsx`, `src/web/features/rich-editor/rich-editor.tsx`, `src/web/features/rich-editor/blocks/include-block.tsx`, `src/web/features/snippets/snippet-sources.ts`, `src/web/features/code/code-note-workspace.tsx`, `src/web/features/rich-editor/slash-menu.tsx`, plus consumers confirmed in `WP-2-0`.
- **Backend & contract cutover:**
  - `PageSummary` carries public metadata (`id`, `title`, `pageType`, `parentId`, `position`, `createdAt`, `updatedAt`, `deletedAt`, `version`, `icon`, `color`, `isTemplate`, `isSnippet`, optional `backlinkCount`, and `preview` sourced from persisted `preview_text`) and **strictly omits `content`**; `PageDocument` adds required `content` and also carries `preview` (sourced from persisted `preview_text`) so `PageDocument -> PageSummary` projection is lossless without client-side recomputation.
  - SQL projections for `list_pages_core`, `list_trashed_pages_core`, and the tree snapshot **must never select `content`** (no load-and-discard).
  - Add internal `GET /api/pages/tree` in `pages_router()` before `/{id}`: returns complete living `PageSummary[]` + `total` in one `DbWorker` read transaction with deterministic `parent_id, position, id` ordering and snapshot-consistent `backlinkCount`. Keep it excluded from `/openapi.json` and `/api/ai/tools` (add `/api/pages/tree` to `absent` assertions in `tests/pages_api/openapi.rs`; `rust_paths.len()` stays `26`).
  - Benchmark backlink SQL alternatives (`EXPLAIN QUERY PLAN` + repeatable benchmarks against the `WP-2-B0` baseline) before selecting the final `GET /api/pages/tree` implementation.
  - Preserve ordering, backlink counts, filters, safe-integer bounds, and monotonic version semantics:
    - Never let background `PageSummary` / tree observations silently advance `observedVersions` or an editor's offered version.
    - Preserve independent editor version ownership and dirty drafts across both the main editor and `QuickEditDialog`. Capture the expected version when editing begins (not immediately before saving), and ensure sidebar mutations never bypass dirty-editor protection in either surface.
    - Reject stale/older query or mutation responses before `setQueryData` or summary list updates so older responses never overwrite newer cached documents or summaries.
  - Preserve existing endpoint semantics: full `PageDocument` on detail/create/update/duplicate/convert/move/restore/batch-create/import-confirm responses, ID lists on batch-delete/batch-move/batch-restore, and `PageSummary[]` on list/tree/trash.
  - Regenerate Rust-owned TypeScript contracts (`src/shared/contracts/generated/`) and Rust-serialized wire parity fixtures (`src-tauri/tests/fixtures/pages-wire-parity.json`); update `tests/contract_export.rs`, Zod schemas, all affected consumers, and both AI manifest test consumers (`tests/pages_api/openapi.rs` and `tests/diagram_api/manifest.rs`).
  - Retire `bun_page_responses.json`, `phase0_pages_openapi.json`, and `phase0_pages_ai_tools.json` atomically with independent Rust-owned behavioral assertions (assert `content` absent on list/tree/trash and preserved on get/revision/operation).
  - Remove `listAllPages` offset-pagination dedup loop (`pages-api.ts:133`) once `GET /api/pages/tree` is wired.
- **TanStack Query document infrastructure, lifecycle safety & recursive includes:**
  - Install `@tanstack/react-query@5.109.0` and establish one `QueryClient` and one shared document query-key factory. Do not build a custom secondary cache or dependency database.
  - Use official `queryOptions`, `useQuery`, `useQueries`, `fetchQuery`, `invalidateQueries`, `setQueryData` (guarded by monotonic version check), and cancellation APIs (`requestJson` + `AbortSignal`, `retry: false`).
  - Do not bind editor drafts directly to query results; background refetches must never overwrite unsaved content in the main editor or `QuickEditDialog`.
  - Wire `QuickEditDialog` to the shared document query infrastructure with an explicit loading state (only auto-closing on missing/404, not while loading) and independent dirty/conflict handling.
  - **Lifecycle/restore safety:** Block new reads and writes before database restoration begins; fence both query and mutation responses by monotonic lifecycle generation; cancel in-flight queries and clear stale cache/version observations on restoration start and completion.
  - For recursive includes (Markdown `:::include` and Rich `IncludeBlock`):
    - Preserve existing Markdown and Rich parser/rendering semantics (do not introduce a second Markdown parser).
    - Discover nested dependencies progressively and fetch independent targets in parallel via shared TanStack Query infrastructure, deduplicated by page ID.
    - Distinguish **loading**, **missing** (404 / deleted / unsupported), and **failed** (transport/server error) states explicitly.
    - Preserve `MAX_INCLUDE_DEPTH = 4`, ancestor-based cycle detection, Markdown fragments, and existing exclusion rules.
    - Keep synchronous renderers pure; resolve asynchronous documents outside rendering.
    - Subscribe to referenced document queries so updates, deletion, and restoration propagate to dependent previews.
    - Consume `AbortSignal` and prevent stale asynchronous results after navigation or database restoration.
    - Preserve existing dirty-editor state and version-conflict handling.
  - Use the same document query infrastructure for `/snippet` loaders and `handleExportPage`.
  - Treat the currently unwired HTML `listPages` bridge (`preview-document.ts:216`) as **outside this package**; do not implement new bridge functionality.

### 5.5 `WP-2-B4` — Integration and Acceptance

Verify end to end before proceeding to `WP-2-C`:
- Fresh and historical (`001_initial`) database startup.
- Historical and current backup restoration.
- Migration failure rollback and original data preservation.
- All 7 preview types (cross-language parity, malformed input, Unicode boundary).
- Nested includes, cycles, depth limits (`MAX_INCLUDE_DEPTH = 4`), Markdown fragments, and query invalidation.
- Snippets, exports, editor operations, conflict latches, and tree behavior.
- Rust / TypeScript / Zod parity, CI drift check, and safe-integer boundaries (`2^53 - 1` accepted, `2^53` rejected).
- Comparable payload, latency, startup, and memory measurements against `WP-2-B0`.
- All mandatory Windows CI gates (`cargo fmt`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, frontend format/lint/typecheck/test/build, drift check, and targeted Playwright tests).

---

## 6. `WP-2-C` — Version-Safe No-Op Writes

- **Single authoritative `PageUpdatePlan` & single-read execution:**
  - Load the living page **once** inside `BEGIN IMMEDIATE` (`repo::get_page_core`), calculate one authoritative typed `PageUpdatePlan` (`Noop` | `RepairDerived` | `Mutate`) **once**, and consume that exact plan during execution — never recalculating effective-change decisions independently in both layers or re-reading the full document inside `repo`.
  - Expose an internal `pub(crate)` execution entry point in `repo` (taking `&existing` and the computed plan) while preserving existing public `repo::update_page_core` and `repo::update_page` signatures and transaction ownership.
  - Compare supplied fields against persisted values respecting omitted (`None`) vs. explicit `null` (`Some(None)`) for `icon` and `color`, plus `title`, `content`, `page_type` (repo), `is_template`, and `is_snippet`. Keep `UpdatePageInput::is_noop()` DTO semantics intact (`models/tests.rs`).
- **Strict execution order inside `BEGIN IMMEDIATE` (`with_immediate_tx`):**
  1. Schema/range validation (`input.validate()` / version `1..=MAX_SAFE_JS_INT`).
  2. Single living-page lookup (`repo::get_page_core` → `None` returns `Ok(None)` / `404`).
  3. Version comparison (`existing.version != expected_version` → `409 VersionConflict`) **before** any no-op return, replacement-content validation, search extraction, revision capture, or `operation_log` write.
  4. Replacement-content validation (`validate_replacement_content(&existing.page_type, content)?` in `service::update_page`) whenever `input.content` is `Some`, **before** plan computation so invalid content is always rejected (`400`) even if it matches malformed stored content.
  5. Compute `PageUpdatePlan` once (effective field diff + scoped derived-state parity checks).
  6. Execute the plan atomically (`Noop`, `RepairDerived`, or `Mutate`).
- **Three explicit plan outcomes:**
  1. **`Noop`** (no page columns supplied, OR all supplied page columns match persisted values and all in-scope derived stores are clean): execute **zero** database writes (`pages`, `search_index`, `page_links`, `page_revisions`, and `operation_log` all untouched; `conn.total_changes()` delta = `0`) and return `existing` (`200 OK`).
  2. **`RepairDerived`** (all supplied page columns match persisted values, but one or more in-scope derived stores are missing or stale): repair only the stale derived state (`pages.preview_text`, `search_index`, and/or `page_links`) inside the same `BEGIN IMMEDIATE` transaction **without** incrementing `pages.version`, changing `pages.updated_at`, capturing a `page_revisions` row, or inserting an `operation_log` row (consistent with `reindex_page_search_core`). Because `version` does not increment, CAS-guarded `pages.preview_text` repair (`WHERE id = ? AND version = ? RETURNING 1`) succeeds even at `version == MAX_SAFE_JS_INT`. Return the patched `PageDocument` directly in memory (applying `preview_text` to `existing`) or `existing` directly (for `search_index`/`page_links`-only repair) with zero extra `SELECT` readbacks and without re-reading large `content` columns from SQLite.
  3. **`Mutate`** (one or more effective persisted page columns differ — including actual metadata changes to `icon`, `color`, `is_template`, or `is_snippet`): increment `pages.version` once via CAS (`WHERE id = ? AND version = ?`), update `updated_at`, and preserve `before_update` revision capture (`page_revisions`), `operation_log` recording, scoped `search_index` maintenance, and `page_links` maintenance. If `UPDATE ... RETURNING updated_at, version` unexpectedly yields `None` after `capture_revision_core` has already run inside `BEGIN IMMEDIATE`, disambiguate with one `get_page_core` lookup (`Some(current)` → `VersionConflict`; `None` → `CoreError::IntegrityFailed`) so `with_immediate_tx` rolls back the entire transaction rather than committing an orphaned `page_revisions` row (legitimate missing pages still return `Ok(None)` / `404` at step 2).
- **Explicit per-store derived-state repair scope & contracts:**
  - **`pages.preview_text`:** Checked/repaired only when `content` or `page_type` is supplied.
  - **`search_index`:**
    - When `content` or `page_type` is supplied (or `fields.search_content` is explicitly `Some`): verify row existence, `title`, and `content` against `(effective_title, expected_search_content)` on unchanged saves, and upsert on mutations.
    - When only `title` is supplied and unchanged (no `content`, `page_type`, or explicit `search_content`): check row existence and `search_index.title == effective_title` via `prepare_cached` + `OptionalExtension::optional()` without re-extracting `content` (**explicitly limited scope:** repairs a missing row or mismatched `title`, while intentionally skipping full search-content verification on unchanged title-only saves to avoid parsing large documents).
    - **Intentionally replace legacy repository-direct `search_index` overwrite behavior:** whenever `content` and `page_type` are unchanged and `fields.search_content` is `None` (on both unchanged saves and mutating title/metadata saves), never overwrite an existing service-extracted `search_index.content` with raw stored `content`. Specifically:
      - Metadata-only mutations (`icon`, `color`, `is_template`, `is_snippet` changed; `title`, `content`, `page_type` unchanged; `search_content: None`) emit `SearchIndexAction::None` (zero `search_index` SQL work and zero extraction on repo-direct saves).
      - Title-only mutations (`title` changed; `content`, `page_type` unchanged; `search_content: None`) check `search_index` row existence via `prepare_cached`: if a row exists, emit `SearchIndexAction::UpdateTitleOnly` (preserving extracted `search_index.content`); if missing, repair by upserting `(effective_title, expected_search_content)` (using `ServiceExtract` or repo-direct stored-content fallback).
      - Content or `page_type` mutations with `fields.search_content: None` in `repo::update_page_core` still fall back to `effective_content`.
      - Update `tests/pages_repo/search.rs:25-43` intentionally to reflect preserved extracted search text on title-only repo-direct updates.
    - Preserve the existing search-only repo no-op contract (`tests/pages_repo/search.rs`): when no page columns are supplied (even if `search_content` is `Some`), verify `existing.version == fields.version` first, then return `Ok(Some(existing))` with zero writes.
  - **`page_links` (`service::update_page`):** Checked/repaired only when `content` is supplied. Reuse `repo::list_outgoing_link_targets_core` (already deduplicated and sorted by `target_id`) and `extract_page_links` (already deduplicated; sort in place via `sort_unstable()` for zero-extra-`HashSet` comparison); skip `replace_outgoing_links_core` when `content` is unchanged and sorted target sets match.
  - **Unchanged metadata / empty saves:** Unchanged `icon`/`color`/`is_template`/`is_snippet` or empty `{ version }` requests perform zero JSON parsing, zero search extraction, and zero extra queries beyond `get_page_core` (`Noop`). Actual metadata changes still follow `Mutate` (revision capture, `operation_log`, CAS version bump, while skipping unchanged `content` and `search_index` writes).
- **Lean, durable SQLite / `rusqlite 0.43` execution:**
  - Keep existing `with_immediate_tx` (`BEGIN IMMEDIATE`).
  - Borrow changed fields in `PageUpdatePlan<'a>` / `PageMutationPlan<'a>` / `SearchIndexAction<'a>` (`Cow<'a, str>` where freshly extracted) for targeted copy reduction via borrowed SQL bindings (`Vec<&dyn rusqlite::ToSql>` + `rusqlite::params_from_iter`, moving `input.title`/`input.content` in `service::update_page` rather than cloning; note this is targeted SQL-binding copy reduction rather than end-to-end zero-copy, since the service still clones input for the worker and returns an owned page).
  - Assemble dynamic `SET` column fragments in `Vec<&'static str>` containing only actually changed columns (plus `preview_text` when `content`/`page_type` changed or needs repair, and `updated_at` + `version`), never rewriting unchanged `content` columns on metadata-only or mixed updates.
  - Use narrow `RETURNING` (`UPDATE pages SET ... WHERE id = ? AND version = ? RETURNING updated_at, version` for `Mutate`; `RETURNING 1` for `preview_text` repair) with `OptionalExtension::optional()` and patch `existing` in memory, preserving strict CAS verification without reading large unchanged `content` columns back from SQLite overflow pages.
  - Use conditional SQLite UPSERT (`ON CONFLICT(page_id) DO UPDATE SET title = excluded.title, content = excluded.content WHERE search_index.title IS NOT excluded.title OR search_index.content IS NOT excluded.content`) and `prepare_cached` for fixed SQL statements.
  - **Explicitly deferred (not in `WP-2-C`):** Hot-shape `prepare_cached` SQL routing and single-pass parsed JSON reuse are deferred to avoid speculative complexity or duplicate SQL paths.
- **Caller consolidation (diagram editing, conversion, and all `update_page_core` callers):**
  - Consolidate diagram editing (`service/diagrams.rs` and `routes/handlers_diagrams.rs`) into a single `BEGIN IMMEDIATE` transactional update path (single `get_page_core` read, reusing `plan_page_update_core` + `execute_page_update_plan_core`), preserving exact validation/error precedence (`400` body/input → `404` missing page → `400` malformed index → `422` malformed stored content → `404` out-of-range index → `409` stale version) and complete diagram-source extraction semantics (returning verbatim stored `content` without re-serialization-only writes when both complete source and effective language match).
  - Consolidate `import/pipeline/file_notes.rs` (`replace_file_note_attachment`) and `import/pipeline/commit.rs` (`commit_prepared_import_core` `attach_to_page`) to check `target.version != expected_version` before search extraction / revision capture and execute via single-read `plan_page_update_core` + `execute_page_update_plan_core` (eliminating duplicate `get_page_core` reads and wasted pre-conflict work).
  - Audit `service/conversion.rs` (single-read `plan_page_update_core` + `execute_page_update_plan_core`, transactional rollback on unexpected post-capture missing row) and update stale doc comments (`service/pages_crud.rs`).
- **Tests & write-reduction benchmarks:**
  - **Tests:** Stale empty and stale identical requests (`409`), current empty/identical no-ops, unchanged metadata vs. actual metadata changes (verifying revision + `operation_log` on actual changes and zero writes on unchanged metadata), explicit `null` clears vs. no-op clears (`icon`, `color`), mixed real/no-op fields, invalid replacement content rejected before no-op (`400`), derived-state-only repair (`preview_text`, `search_index`, `page_links` with zero version/`page_revisions`/`operation_log` changes), unchanged repository-direct save preserving valid service-extracted `search_index.content` when `search_content` is `None`, maximum safe version (`MAX_SAFE_JS_INT` no-op and derived-only `preview_text` repair succeed vs. real write overflows), competing writers, transaction rollback (including rollback of captured `before_update` revision on unexpected missing row after revision capture), diagram-edit validation precedence + complete-source identical/stale parity (including long sources exceeding preview truncation and Rich `PlainContent[]` blocks), HTTP response contracts (`PATCH /api/pages/{id}` & `PATCH /api/pages/{id}/diagrams/{index}`), and frontend save settlement on unchanged-version `200 OK`. Verify actual DB write deltas (`conn.total_changes()`), not merely unchanged row counts.
  - **Benchmarks:** Reuse the existing Rust `stage2_baseline_bench` harness to measure before/after P50/P95 latency and actual DB write counts (`conn.total_changes()`) for unchanged saves, metadata-only saves on large pages, and mixed title + unchanged large-content saves.
- **Constraints:** No new dependencies/crates, no schema migrations, no generic abstraction layers, no wire-contract changes, and no increased file-size limits (`scripts/ci/check-file-sizes.ts`).

---

## 7. `WP-2-D` — Remaining Fixture Retirement & Contract Coverage

- **Retire remaining 8 `phase0_*` fixtures (`phase0_{attachments,import,schedule,settings}_{openapi,ai_tools}.json`):**
  - Add one small shared OpenAPI/AI-tool assertion helper under `src-tauri/tests/common/` (re-exported via `common/mod.rs`) and reuse it across all 5 API groups (`src-tauri/tests/pages_api/openapi.rs` and `src-tauri/tests/{attachments,import,schedule,settings}_api/manifest.rs`) so every group shares one contract-verification implementation without duplicated test code.
  - Replace the 4 `manifest.rs` suites (`attachments`, `import`, `schedule`, `settings`) and `pages_api/openapi.rs` with reviewed Rust-owned `const` specs asserting: exact ordered paths & methods, `operationId` + `ai-safe` tag + non-empty `summary`/`description`, exact ordered parameters (name, location, required flag, schema type — rejecting unexpected/extra params), `requestBody` content-type schema objects, exact response status keys with non-empty descriptions, explicit absent internal/destructive routes & write methods (`attachments/trash`, `{id}/view`, `DELETE`, `restore`, `permanent`; `import/preview`, `confirm`, `file-note-revision`; `schedule/presets*` and `POST`/`PATCH`/`DELETE` on `entries`/`reminders`; `settings` `PUT`s), plus exact ordered enabled `/api/ai/tools` entries (full keys, descriptions, exact parameter lists/types, requestBody schemas), `groups.<name>: false`, and global `enabled: false` (`tools == []`).
  - Delete all 8 `phase0_*` JSON files once replacement coverage is verified (`bun_schema_snapshot.json` was retired in `WP-2-B2`, and `bun_page_responses.json` / `phase0_pages_{openapi,ai_tools}.json` in `WP-2-B3`).
  - Explicitly **keep** `diagnostics-parity.json`, `error-catalog.json`, `parser-corpus-reference.json`, and `pages-wire-parity.json` untouched.
- **Justified DTO export & parity (existing `ts-rs` + `contract_export.rs` pipeline):**
  - Derive `ts_rs::TS` on the 9 serialized Schedule wire DTOs in `src-tauri/src/features/schedule/models.rs` (`RecurrenceKind`, `PeriodNotificationPrefs`, `ReminderNotificationPrefs`, `ScheduleEntry`, `Reminder`, `PeriodTemplate`, `ReminderTemplate`, `SchedulePresetData`, `SchedulePreset`):
    - On `PeriodTemplate.notifications` and `ReminderTemplate.notifications`: use `#[serde(default, skip_serializing_if = "Option::is_none")]` + `#[ts(optional)]` so Rust omits `None` on the wire (never emitting `null`) and `ts-rs` emits `notifications?: PeriodNotificationPrefs` / `ReminderNotificationPrefs` — matching both `src/shared/contracts/schedule.ts` and `src/shared/schemas/schedule.ts` (where `notifications` is `.default(...)`, not `.nullable()`).
    - Keep `PeriodTemplate.weekdays` and `PeriodTemplate.date` required nullable (`Option<...>` without `#[ts(optional)]`, matching `contracts/schedule.ts`).
    - Use `#[ts(optional = nullable)]` on the optional nullable template fields (`category`, `color`, `notes`, `linked_page_id`, `message`) so `ts-rs` emits `?: string | null`.
  - In `src-tauri/tests/contract_export.rs`, replace the two separate manual lists (`EXPORTED_TYPES` and per-type `::export_all(&cfg)` calls) with a single macro or table so adding/removing a DTO is a one-line change and generated `index.ts` can never drift from exported `.ts` files; extend `exported_ts_preserves_serde_and_esm_invariants` for the 9 Schedule types (no `bigint`, `camelCase`, `.js` ESM imports).
  - Re-export the 9 generated Schedule types from `src/shared/contracts/schedule.ts` (keep frontend-only `CalendarEvent` and non-serialized `PresetApplyMode`/`PresetSource` handwritten).
  - Add a separate Rust-generated `src-tauri/tests/fixtures/schedule-wire-parity.json` fixture (leaving `pages-wire-parity.json` untouched), emitted by `bun run contracts:generate` and drift-checked by `src-tauri/tests/contract_export.rs` during normal `cargo test --locked` runs. Add `tests/contracts-schedule-parity.test.ts` with both compile-time `AssertBidirectional` checks aligned with `src/shared/schemas/schedule.ts` (accounting for Zod `.default(...)` `z.input` vs `z.infer` optionality and `SCHEDULE_COLORS` vs `string | null`) and runtime wire parity checks consuming `schedule-wire-parity.json` to validate real Rust `serde_json`-serialized `ScheduleEntry`, `Reminder`, and `SchedulePreset` JSON (including omitted vs `null` template fields), plus a lightweight Bun test pinning `API_ERROR_CODES` (`src/shared/contracts/errors.ts`) to `src-tauri/tests/fixtures/error-catalog.json`.
  - **Explicit non-goals (do NOT export):** storage/DB internals (`structure_version`, repo row structs, restore journal internals, rate-limit state) and ad-hoc attachments/import/settings/backup JSON payloads that have no `src/shared/contracts/*.ts` file.
- **Reconcile `docs/API_ROUTE_INVENTORY.md` & remove dead `503` annotation:**
  - Fix all 5 stale spots in `docs/API_ROUTE_INVENTORY.md`: add `GET /api/pages/tree` (deliberately untagged), update §3 totals (`Pages = 21`, `Total = 77` = `76` explicit + `1` fallback, `45` undocumented), update §8 `GET /api/pages` and `GET /api/pages/trash` to reflect `PageSummary` (`content` omitted, `preview` included), add `preview` to §8 `Page` wire shape, and update §19 (`45` undocumented, listing `GET /api/pages/tree`).
  - Remove the unreachable `503` ("Attachments unavailable") `utoipa::path` response annotation from `GET /api/attachments/{id}/markdown` (`src-tauri/src/features/attachments/routes/markdown.rs`) and remove the corresponding legacy mismatch notes in `docs/API_ROUTE_INVENTORY.md` (§11 and §20).
- **Verification & Exit Gates:**
  - Confirm `rg phase0_ src-tauri scripts .github` returns 0 matches.
  - Run `bun run check:contracts`, `bun test`, `bun run typecheck`, `bun scripts/verify-docs.ts`, `bun scripts/ci/check-file-sizes.ts`, `cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check`, `cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings`, `cargo test --manifest-path src-tauri/Cargo.toml --locked`, and full Windows CI (`-f full_verification=true`).
  - **Constraints:** Zero new crates/dependencies, zero migrations, zero file-size limit bumps, and zero working-tree drift from `contract_export`.

---

## 8. `WP-2-E` — Complete TanStack Query Migration (`@tanstack/react-query@5.109.0`)

- **Core client & official v5 defaults (`src/web/services/query-client.ts` + `src/web/services/query-options.ts`):**
  - Reuse the exact `@tanstack/react-query@5.109.0` installation (1 dep `@tanstack/query-core`) and single `QueryClient`/provider established in `WP-2-B3`.
  - Set `networkMode: 'always'` on both `queries` and `mutations` in `createAppQueryClient()` (critical for offline-first localhost `127.0.0.1`: TanStack Query's default `'online'` pauses fetches when Windows reports offline/airplane mode), alongside `retry: false` (avoiding multiplicative retries over `http.ts`), `refetchOnWindowFocus: false`, and explicit `staleTime` / `gcTime`.
  - Centralize all typed `queryKeys` and official `queryOptions(...)` factories (pages tree, `document(id)`, filtered lists, links, schedule entries/reminders/presets, settings server/desktop/appearance/ai-tools, trash pages/attachments, page revisions, backup overview) in `src/web/services/query-options.ts`, keeping `query-client.ts` focused on `QueryClient` configuration, lifecycle fencing, and document version reconciliation.
  - References: [query options](https://tanstack.com/query/latest/docs/framework/react/guides/query-options), [query keys](https://tanstack.com/query/latest/docs/framework/react/guides/query-keys), [cancellation](https://tanstack.com/query/latest/docs/framework/react/guides/query-cancellation), [important defaults](https://tanstack.com/query/latest/docs/framework/react/guides/important-defaults).
- **Transport `AbortSignal` & error-propagation prerequisites:**
  - Thread `signal?: AbortSignal` through `fetchBackups` (`src/web/services/backup-management-api.ts`), `fetchPageRevisions` (`src/web/features/page-history/page-history-api.ts`), and the trashed-attachments fetcher (`src/web/features/trash/trash-view.tsx`).
  - Stop swallowing `AbortError` / `ApiError` into `null` or `{ ok: false, status: 0 }` inside `queryFn`s so TanStack Query's native cancellation (`AbortSignal`) and error states work without poisoning the cache.
- **Lifecycle, restore, restart & close-quiesce safety:**
  - **Fix pre-existing `lifecycle-fence.ts:19` bug:** correct `RESTORE_EXEMPT_PREFIXES` to the actual Rust routes (`/api/backup/restore`, `/health`, `/api/client-errors`, `/api/client-debug-events`) and add a unit test.
  - **Shared restore fence & backend write serialization:** `lifecycle-fence.ts` (`beginRestoreFence`, `assertRestoreFenceOpen`, monotonic `lifecycleGeneration`) remains the shared fence contract for both query and mutation entry points—synchronously blocking new non-exempt reads and writes (including imperative `fetchQuery`/`prefetchQuery`), cancelling in-flight queries via `queryClient.cancelQueries(undefined, { silent: true })`, fencing late responses by lifecycle generation, and clearing stale cache + observed versions on restore completion. Already-started writes are protected at the backend by Rust's `RestoreGate` / `ShutdownBarrier` (`src-tauri/src/features/backup/routes.rs`: `POST /api/backup/restore` stops the HTTP server via `StopServer` and closes SQLite before swapping DB files), so no custom JS write-draining queue is needed; never abort a running write and falsely treat it as rolled back (and note `queryClient.clear()` clears cache records without cancelling or rolling back running mutations).
  - **One-shot backend restart recovery:** tie a single `queryClient.invalidateQueries({ refetchType: 'active' })` to `use-backend-lifecycle.ts` **only** when a `BackendLifecycleSnapshot` transitions from unavailable/non-running (`state !== 'running' || !serverAvailable`) back to `state === 'running' && serverAvailable` (deduped by `transitionId`)—never on every transition, and never automatically retrying or replaying failed mutations.
  - **Close-quiesce distinction (`close-quiesce.ts`):** cancel/suppress *background reads and prefetches* (`cancelQueries(..., { silent: true })`) during close-quiesce, but **never** block dirty-editor flush saves (`FlushableSurface.flush()`) required before window close.
- **Boundaries & cleaner architecture (delete duplicate state, keep UI/draft state outside `QueryClient`):**
  - Keep dirty drafts, editor runtime, selection, `sidebarFilter`, and conflict latches strictly outside `QueryClient`. Mutations always send the editor's captured version (never an unrelated latest summary).
  - **Per-surface mutation-to-cache reconciliation matrix** (patch only from authoritative server responses; invalidate derived/filtered slices; optimistic rollback strictly limited to DnD move):
    - **Pages (`use-pages-controller.ts`):** Derive `pages` from `useQuery` (`tree` when unfiltered; `list({ q: debouncedSearch })` with `placeholderData: keepPreviousData` and visible transitional styling via `isPlaceholderData` so stale search results aren't mistaken for the new query).
      - `create` / `update` / `duplicate` / `convert`: cancel only affected `tree`/`document(id)` keys, `setQueryData` from returned `PageDocument`, and invalidate `pageQueryKeys.lists()`, `pageQueryKeys.links()`, and `pageHistory(id)`.
      - `move` (DnD): optimistic `tree` patch with verified snapshot rollback on error; on success, patch `tree`/`document(id)` and invalidate `pageQueryKeys.lists()`.
      - `delete` / `restore`: remove/patch `document(id)` and `tree`, and invalidate `pageQueryKeys.lists()`, `pageQueryKeys.links()`, and trash queries.
    - **Links (`use-page-links.ts`):** Key cleanly by `['pages', 'links', kind, pageId]` (dropping the stale-prone `updatedAt` workaround) and invalidate `pageQueryKeys.links()` on confirmed page save/delete/restore/convert/import while preserving the consumer return contract (`null` loading / `[]` error).
    - **Schedule (`use-schedule-controller.ts`):** Replace the bundled `Promise.all` + 9 manual `setState` patches with 3 independent `useQuery` hooks (`entries`, `reminders`, `presets`) + `useMutation` patching/invalidating only the affected slice (fixing the unawaited `loadAll()` in `applyPreset`, which invalidates `entries` + `reminders` + `presets`).
    - **Settings (`settings-workspace.tsx` & `close-dialog.tsx`):** Replace the manual `Promise.allSettled` loader + 4 data / 4 error `useState` pairs with 4 independent `useQuery` hooks (`settingsQueries.{server,desktop,appearance,aiTools}()`), sharing the cached `desktop` query with `close-dialog.tsx`; each settings mutation patches/invalidates only its own slice.
    - **Other surfaces:** `quick-finder.tsx` (`q` search with `isPlaceholderData` transitional cue), `new-page-dialog.tsx` (`template: true`), `trash-view.tsx` (pages + attachments; restore/purge invalidates trash + `tree`/`lists`/`links`), `page-history-panel.tsx` (revisions; restore invalidates `tree`, `document(id)`, `links`, and `revisions`), and `backup-panel.tsx` (backup overview/settings; keep unsaved interval input drafts in local UI state, never mutating query cache per keystroke).
- **Explicit removals (delete dead plumbing atomically after verifying UI parity):**
  - Before deleting any surface's manual state, map its existing loading, empty, error, and stale/refetch-error UI behavior onto the TanStack Query result (`isPending`, `isFetching`, `isPlaceholderData`, `error`) and keep any non-server UI state local.
  - `src/web/hooks/pages-controller-reconcile.ts`: delete `LoadOwnerState` and `cancelLoadOwner`.
  - `src/web/hooks/use-pages-controller.ts`: delete `beginLoad`, `loadOwnerRef` (`seq`, `mutationEpoch`, manual `AbortController`, manual debounce timer), `pagesRef`, and duplicate `useState<PageSummary[]>`.
  - `src/web/features/workspace/use-page-links.ts`: delete manual LRU `cache` Map, `inFlight` Map, `MAX_PAGE_LINK_CACHE_ENTRIES`, `getCached`, `setCached`, `loadLinks`, and `__resetPageLinksCacheForTests`.
  - `src/web/features/settings/settings-workspace.tsx`: delete `loadControllerRef`, `loadSeqRef`, `settingsMounted`, `loadSettings` (`Promise.allSettled`), and the 4 manual data + 4 error `useState` pairs.
  - `src/web/hooks/use-schedule-controller.ts`: delete `entries`/`reminders`/`presets`/`loading`/`error` `useState` hooks, `loadAll`, `useEffect`, and all 9 manual array CRUD patches.
  - `src/web/features/finder/quick-finder.tsx`, `new-page-dialog.tsx`, `trash-view.tsx`, `page-history-panel.tsx`, `backup-panel.tsx`: delete all manual `let cancelled = false` / `useEffect` fetchers and redundant loading/error state.
- **Explicitly kept outside TanStack Query:** native Tauri/IPC state machines (`use-backend-lifecycle.ts`, `use-close-request.ts`, `use-restore-operation.ts`), background timer service (`schedule-notifier.ts`), and DOM/diagram render `AbortController`s (`mermaid`, `graphviz`, `file-note`).
- **Eviction:** Use TanStack Query's built-in `gcTime` only; explicitly skip custom `QueryCache` byte-size eviction in `WP-2-E` (`WP-2-B0` baseline showed no inactive-document memory pressure justifying custom eviction code; revisit only if Stage 5 profiling demonstrates a need).
- **Constraints:** Zero new packages/dependencies, zero file-size limit bumps (`scripts/ci/check-file-sizes.ts`), and full parity tests for offline `networkMode: 'always'`, one-shot backend restart recovery, restore/close fencing, per-mutation cache reconciliation, and `isPlaceholderData` search UX.

---

## 9. `WP-2-F` — Gates, Measurements & Handoff

- **Entry gate:** Confirm the final `WP-2-E` commit (including `d943901` public-API restore recovery and the `selectedPage` post-restore reset fix) is pushed to `origin/feature/rust-backend-migration` with a clean working tree (leaving untracked `docs/TEST_SPEED_BASELINE_AND_PLAN.md` untouched) and green Windows CI (`full_verification=true`).
- **Full local gates (zero new dependencies, zero file-size limit bumps, zero contract/doc drift):**
  - Frontend, contracts & docs: `bun install --frozen-lockfile`, `bun run format:check`, `bun run lint`, `bun run typecheck`, `bun run build:web`, `bun test`, `bun run check:contracts` (verify zero working-tree drift), `bun run check:diagram-runtime`, `bun scripts/verify-docs.ts`, `bun scripts/ci/app-version.ts`, `bun scripts/ci/check-file-sizes.ts`.
  - Rust backend: `cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check`, `cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings`, `cargo test --manifest-path src-tauri/Cargo.toml --locked`.
- **Targeted Playwright flows & full Windows CI:**
  - Run targeted Playwright specs (`bun run test:browser -- ...`) covering Stage 2 boundaries: `tests/browser/close-dialog.pwspec.ts`, `tests/browser/backend-lifecycle.pwspec.ts`, `tests/browser/backup-panel.pwspec.ts`, `tests/browser/include-note.pwspec.ts`, `tests/browser/card-opening.pwspec.ts`, and `tests/browser/audit-systems.pwspec.ts`.
  - Trigger and confirm 9/9 green on Windows CI (`full_verification=true`) on the final Stage 2 commit.
- **Re-run `WP-2-0` measurements under identical conditions (append raw before/after tables vs. `1880824` to `docs/STAGE_2_BASELINE_REPORT.md`):**
  - Bundle size: `bun scripts/measure-bundle.ts` (HTML-referenced JS/CSS, non-entry JS/CSS, worker/WASM totals).
  - Packaged Windows desktop smoke, startup & RAM (5 cold/warm pairs): `bun run build:desktop` + `scripts/ci/package-desktop.ps1` + 5 cold/warm pairs of `scripts/ci/windows-smoke-desktop.ps1` in an isolated temp directory outside the repo (`5/5` pass, zero leaked processes; record `RTWiki.exe` size, staged package size, `time_to_health_ms`, Shell/WebView2/Combined Private WS).
  - Backend 1k / 5k SQL & wire benchmarks (release profile): `cargo test --release --locked --manifest-path src-tauri/Cargo.toml --test stage2_baseline_bench stage2_baseline_benchmarks -- --ignored --exact --nocapture`.
  - Live Chromium 1k / 5k initial load, wire bytes, first-tree render & document-open: `bun scripts/measure-stage2-baseline.ts`.
  - Investigate and resolve any unexpected latency, memory, or bundle regression before closing Stage 2.
- **Handoff & Stage 3 gate:** Update this plan with final `WP-2-D`, `WP-2-E`, and `WP-2-F` commit SHAs and green CI run URLs, re-run `bun scripts/verify-docs.ts`, push cleanly, and report all commits, CI URLs, removed legacy code/fixtures, drift-check results, and raw before/after numbers. Stage 3 requires independent approval.

---

## 10. Roadmap Amendments Beyond Stage 2

- **Stage 3 tree choice (`WP-3A`):** Keep owner-gated pending parity spike (`react-arborist@5.3.1` vs `@headless-tree/react@1.8.1` + `@tanstack/react-virtual@3.15.5`).
- **Stage 3 diagram runtime (`WP-3B`):** Verified locally that `src/web/features/html/diagram-frame-runtime.ts` attaches a `MutationObserver` on `document.body` to hydrate dynamically script-injected PlantUML/Graphviz blocks inside the iframe. Host-side `DOMParser` pre-rendering alone does not preserve that — require explicit parity or owner-approved removal of dynamic hydration before deleting the runtime and `@p10node/{graphviz,plantuml}`.
- **Stage 3 Mermaid:** Keep `mermaid@12.3.0` until v13 promotes to stable (or owner approves explicit pin).
- **Stage 5 & scope:** Compare against `WP-2-0` measurements; optional allocator (`mimalloc`) stays out by default; Windows-only scope preserved.
