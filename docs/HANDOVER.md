# RTWiki — Technical Handover for an AI Project Manager

**Inspected:** `D:\Temp\RTWiki` at `feat/backup-restore` @ `9cf3a76`, working tree clean.
**Method:** direct inspection of code, config, tests and git history. Earlier agent reports were used only as pointers and independently re-checked.

Confidence labels: **VERIFIED** (read from code/config/tests) · **DOCUMENTED** (stated in project docs) · **UNVERIFIED** (could not confirm).

**This document is a read-only inspection. Nothing in the project was modified to produce it.**

> **Superseded dependency versions and limits.** This is a point-in-time inspection of commit `9cf3a76`. The version numbers below describe that commit and are intentionally left unchanged. For the current, authoritative dependency versions see [DEPENDENCY_STATUS.md](DEPENDENCY_STATUS.md). Likewise, the attachment size limit and document-format details below describe that commit: the hard attachment ceiling is now **100 MB** with a separate **50 MB** advisory document warning, and the accepted format list is wider. For the current values see [AGENTS.md](../AGENTS.md) §8, [SECURITY.md](SECURITY.md) §3 and [ADR-015](adr/ADR-015-document-attachments.md).
>
> **Rust backend migration (Phases 9–10 + Phase 0b retirement).** The application backend is the Rust crate in `src-tauri/` (Axum + Tokio + `rusqlite`), embedded in the Tauri shell `RTWiki.exe` ([ADR-060](adr/ADR-060-rust-backend-embedded-server.md)). The former Bun/Hono backend (`src/server/`) and the `RTWikiServer.exe` sidecar are **retired**; Rust/Axum embedded in `RTWiki.exe` is the only backend. Bun remains the frontend/workspace build, package and unit-test toolchain. Statements below that call Bun the application runtime, cite `src/server/`, or say the desktop shell was never built, describe the earlier historical commit and are superseded. For current post-Phase-3 status, see [RTWiki_Frontend_Rust_Integration_Durability_Plan.md](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) and [PHASE_3_MEASUREMENT_REPORT.md](PHASE_3_MEASUREMENT_REPORT.md).

---

## 0. Historical migration snapshot (2026-12-20; superseded — see Durability Plan & Phase 3 Measurement Report)

**Repo/branch:** `D:\Temp\RTWiki`, `feature/rust-backend-migration`, HEAD `0022642` (pushed). `develop`/`main` remain untouched; nothing is merged.

**What we are doing:** hardening the integration between the React/TypeScript frontend and the embedded Rust/Axum backend, following `docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md` (7 phases; the plan is audited and APPROVED). Rust/Axum inside `RTWiki.exe` is the only backend; Bun is only the frontend/workspace build, package and unit-test toolchain. The Bun backend (`src/server/`) and Tauri sidecar mode are already deleted (Phase 0).

**How we work:** one small task at a time. Coding runs on `opencode/subq-savant-1.4-free#max`; every diff is audited read-only by `opencode/iceman-free`. Findings go back until APPROVED, then a checkpoint commit. Never advance until the current phase is verified. Commit only the necessary files (never `git add -A`). Update the plan/ADRs/API inventory when a contract changes. Never merge into `develop`/`main` without explicit authorization.

**Done in this session (newest first):**
- Phase 1 P1.1 (backup-gate lease + staged, hashed, validated restore artifact) and P1.2 (atomic shutdown admission barrier) - audited, committed `0022642`.
- Phase 0 closed: inventory/baseline `e3c0d29`; sidecar retirement and the legacy Bun backup fixture `50a903f`; Bun backend + TS surface deletion, docs and dev flow `e7e2674`; browser baseline `a09ea56`; `AGENTS.md` pointer refresh and lifecycle-test fix `dc6654e`.
- Before that: the Phase 10 batch (`5b04837`), Phase 9 (`d17e960`), Phase 8 (`4132d70` onward), Phase 5/6/7 (`bacb233`), the Step-4 modularization workflow (`0bfb38d`), and the original migration phases 0-10.

**Commit range note:** `b3a9df7` (dead re-exports and stale legacy comments in the shell and web) is an out-of-band cleanup commit that sits inside the Phase 1 commit range; it is not part of the Phase 1 restore/lifecycle work unit.

**Where we are:** Phase 1 in progress. P1.1 and P1.2 are done. **P1.3 is next (not started):** shell settings through `DbWorker` (close-behaviour cache, coalesced geometry with a bounded flush in shutdown, no raw SQLite after startup, unique temp roots). Then P1.4 + P2.1 (supervised restore, journal, operation IDs/status route, shell recovery UX). Phases 2-6 follow.

**Verification state:** `cargo test --locked` debug **840 passed / 1 ignored**; `cargo test --release --locked` **814 / 1** (Phase 0 tree); `bun test` **1977 / 0**; embedded-Rust Playwright 933 passed / 32 failed, of which **16 are deterministic pre-existing failures** recorded in `docs/API_ROUTE_INVENTORY.md` (not Phase 0 regressions; revisit after the Phase 3 editor work). clippy, fmt, format:check, lint, typecheck and verify-docs are green.

**Known flakes:** `tests/shell_backend.rs::an_existing_rtwiki_instance_is_borrowed_and_nothing_is_created` (`PortInUse`, load-dependent). The release CI job was cancelled once - most likely its 60-minute timeout against a cold release build.

**Open owner calls:** `ts-rs` vs checked-in golden fixtures (Phase 4); optional portable crash-recovery drafts (defer unless needed).

**Operational notes:** `D:` was full at points and build targets were cleaned (92 GB); builds can be cold and slow. The RTWiki app was killed for measurements and not restarted. Never kill a user's RTWiki instance.

---

## 1. Project Overview

**What it is.** A local-first, offline personal knowledge wiki that runs entirely on one Windows PC. No accounts, no internet at runtime, no cloud. **VERIFIED** from `README.md` and `src/server/config/index.ts` (loopback bind to `127.0.0.1:8080`).

**Primary purpose — two, and they conflict.** The README says RTWiki "is designed first and foremost to **receive rich study notes generated by external AI tools**" and store them as structured pages. But [AI_CONTENT_IMPORT.md](AI_CONTENT_IMPORT.md) describes that entire note-package pipeline as unbuilt. A narrower ingest foundation now exists (one server-side module, two HTTP consumers, DOCX→Markdown conversion, `import_sources` provenance — [ADR-024](adr/ADR-024-one-ingest-pipeline-and-structured-import.md)), but the full pipeline and the `.rtwiki.zip` path do not. **The AI-receiving workflow is still the product vision, not the product.** What is built is a general block-based wiki with a Markdown pipeline, a calendar, attachments, backup/restore, and the file-ingest foundation.

**Target users.** One family sharing a single PC. Stated in `README.md`, [SECURITY.md](SECURITY.md) §1 ("runs entirely offline on a shared family PC"), and [ADR-001](adr/ADR-001-browser-first-local-application.md).

**Development status — read the README carefully, it overstates.** `README.md` says "**MVP foundation implemented**", but the same document's tech table names **Drizzle ORM and `@blocknote/diagram-block`, neither of which is installed**. [ADR-018](adr/ADR-018-documented-vs-built.md) exists precisely because the docs once described an architecture that was never built. **The README's own table is wrong. VERIFIED** by checking `package.json`.

**Already built:** pages and hierarchy, BlockNote rich editor, Markdown pages (micromark) with math/columns/diagrams, calendar with recurrence and notifications, attachments (images, documents), search, trash, tabs, theming, autosave, settings, desktop shell, and — on this branch — backup/restore.

**Planned, not built:** the full eight-stage shared import pipeline, the `.rtwiki.zip` note-package path, the block registry, version history, LAN access, a mind-map editor, export formats, AI chat. A narrower file-ingest foundation is built ([ADR-024](adr/ADR-024-one-ingest-pipeline-and-structured-import.md)).

---

## 2. Tech Stack

### Frontend

| Concern | Technology | Version | Status |
|---|---|---|---|
| Framework | React | 19.2.8 | **VERIFIED** |
| Language | TypeScript 7.0.2, `strict: true` | | **VERIFIED** |
| Build | Vite | 8.2.2 | **VERIFIED** |
| UI kit | `@mantine/core` 9.6.2, plus `dates`, `hooks`, `notifications`, `schedule` all 9.6.2 | | **VERIFIED** |
| Styling | CSS Modules (`*.module.css`) + one plain `.css` for runtime-emitted class names | | **VERIFIED** |
| Rich editor | `@blocknote/core`, `/react`, `/mantine` 0.54.0; `@blocknote/math-block` 0.54.0 | | **VERIFIED** |
| Markdown editor | CodeMirror 6 — `codemirror` 6.0.2, `@codemirror/{state,view,language}`, `@codemirror/lang-{css,html,javascript,markdown}`, `@lezer/highlight` 1.2.3 | | **VERIFIED** |
| Markdown render | `micromark` 4.0.3 + `-gfm` 3.0.0, `-directive` 4.0.0, `-math` 3.1.0, `micromark-util-symbol` 2.0.1, `micromark-util-types` 2.0.3 | | **VERIFIED** |
| Diagrams | `mermaid` | 12.0.0 | **VERIFIED** |
| Tree widget | `wunderbaum` | 0.14.1 | **VERIFIED** |
| Spellcheck | `nspell` | 2.1.5 | **VERIFIED** |
| State | **None.** No Redux/Zustand/Jotai. `useState` in `App.tsx`; one `createContext` in `linked-page-block.tsx` | | **VERIFIED** |
| Routing | **None.** No router library. Workspaces are `useState` booleans (`settingsOpen`, `calendarOpen`, `trashOpen`, `favoritesOpen` at `App.tsx:277-283`); URL sync is manual History API (`syncHistory`, `App.tsx:89`) | | **VERIFIED** |
| Forms | Mantine inputs, hand-rolled; **zod 4.4.3** for schema validation | | **VERIFIED** |
| Icons | `@tabler/icons-react` 3.46.0; also `react-icons` 5.7.0 | | **VERIFIED** |
| Animation | `motion` | 13.4.4 | **VERIFIED** |
| Doc/asset parsing | `officeparser` 8.0.0, `parse5` 8.0.1, `file-type` 22.1.1, `image-size` 2.0.4 | | **VERIFIED** |
| Sanitisation | `dompurify` ^3.4.15 | | **VERIFIED** |
| Runtime formatting | `prettier` 3.6.2 — a **production** dependency despite being a formatter | | **VERIFIED** |

### Backend

| Concern | Technology | Notes |
|---|---|---|
| Runtime | **Rust** (Axum + Tokio) is the only application backend; **Bun 1.4.5** is the frontend/workspace build, package and unit-test toolchain | Version skew — see §20 |
| Framework | `hono` 4.13.3 | **VERIFIED** |
| Language | TypeScript, run directly by Bun | |
| API style | One Hono app, feature routers mounted under `/api/*` | `src/server/app.ts:217-273` |
| Middleware | 4 layers: CSP override, `secureHeaders`, cross-origin + Host guard, `serveStatic` | **VERIFIED** |
| Auth | **None, by design.** No accounts, users, sessions or login | **DOCUMENTED** ADR-001 |
| Auth-adjacent | A per-process **shutdown token** (`x-rtwiki-shutdown-token`), compared with `timingSafeEqual` | `routes/shutdown.ts`, `routes/backup.ts` |
| Validation | zod schemas in `src/shared/schemas/` (10 files); `MAX_*_BODY_BYTES` byte caps | |
| File handling | Attachment bytes are **BLOBs in SQLite** (ADR-014), not files on disk | `migrations.ts` adds `data BLOB` |

### Database

| Concern | Answer | Status |
|---|---|---|
| Engine | SQLite via `bun:sqlite`, **no ORM** | **VERIFIED** — ADR-002 names Drizzle; never adopted |
| WAL | `PRAGMA journal_mode = WAL` | `src/server/database/index.ts:97` |
| `auto_vacuum` | `INCREMENTAL` | `database/index.ts:53` |
| `synchronous` | **Never set anywhere.** All 5 grep hits for "synchronous" are the English word in comments | **VERIFIED** |
| `foreign_keys` | `ON` at every connection | `database/index.ts:98` |
| Tables | `pages`, `page_links`, `search_index`, `schedule_entries`, `reminders`, `schedule_presets`, `attachments`, `_migrations` | **VERIFIED** |
| FTS | `search_index_fts`, FTS5, `content='search_index'`, `content_rowid='page_id'` | `migrations.ts:64` |
| **FTS is never queried** | Search is `LIKE`. The FTS5 table exists and is unused | **VERIFIED**; [AGENTS.md](../AGENTS.md) §6 states this |
| Indexes | `idx_pages_parent_position` (partial, `(parent_id, position)`), `idx_page_links_target`, `idx_schedule_entries_enabled`, `idx_reminders_enabled`, `idx_attachments_created_at` | **VERIFIED** |
| Migrations | Name-keyed, not numeric: `SELECT id FROM _migrations WHERE name = ?`. Eight, `001_create_pages` … `008_drop_stored_name` | **VERIFIED** |
| Transactions | Hand-rolled `db.run('BEGIN IMMEDIATE')` … `COMMIT`/`ROLLBACK`. 10 real sites; 2 further textual matches are comments | **VERIFIED** |
| Pagination | 50-row default window on `GET /api/pages` | |

### Desktop

| Concern | Answer |
|---|---|
| Framework | **Tauri 2** — `@tauri-apps/api` 2.11.1, CLI 2.11.5 |
| WebView | Tauri default (WebView2 on Windows) |
| Rust source | `src-tauri/src/`: `main.rs` (entry), `lib.rs` (shell), plus `core/`, `http/`, `features/`, `documents/`, `shell/` (the embedded Rust backend) |
| Capabilities | `default.json` (autostart + notification plugins, window controls); `remote-loopback.json` (window controls for the loopback origin — required because Tauri treats `127.0.0.1:<port>` as remote) |
| CSP | `"csp": null` in `tauri.conf.json` — the webview likewise sends no CSP (main app sends no CSP header, ADR-046) |
| Packaging | `tauri build --no-bundle`; CI packages `RTWiki.exe` + `web/` |
| **Status** | **Built and tested on this machine** (`cargo test --locked`: 534 passed, 1 ignored). The live GUI window smoke check is CI/owner-only. |

### Development

| Concern | Answer | Version |
|---|---|---|
| Package manager | **Bun** (`bun.lock`) | |
| Linter + formatter | **Biome** — one tool for both | `@biomejs/biome` 2.5.9 |
| Lint config | presets `correctness`, `suspicious`, `style`; `noUnusedVariables: error`, `noNodejsModules: error`; `noUndeclaredDependencies: off` | |
| Formatter | 2-space indent, width 100, single quotes, semicolons `asNeeded` | |
| Unit tests | **`bun test`** (Bun's own runner) — Phase 10: 3165 tests / 207 files; Rust backend: `cargo test --locked` 534 passed / 1 ignored | **VERIFIED by running** |
| E2E | **Playwright** — 40 specs, ~387 declared tests, `workers: 1`, `retries: 0` | `@playwright/test` 1.62.1 |
| DOM tests | `jsdom` 26.1.0 (dev) | |
| Docs validation | `bun scripts/verify-docs.ts` — 56 files, 489 links, 60+ structural checks | |

### Infrastructure / Deployment

**None. No hosting, no database hosting, no web deployment, no external services. VERIFIED.** The only network activity is fetching a **vendored** Hunspell dictionary from `public/` — `vite.config.ts` comments that it is "served by RTWiki itself and nothing is ever requested from the internet."

**Environment variables:** `PLAYWRIGHT_PORT` is the only one read by configuration (`playwright.config.ts:5`). **VERIFIED.**

---

## 3. Dependency Inventory

**Production (44).** Grouped by purpose:

- *Editor/render:* `@blocknote/core|react|mantine|math-block` 0.54.0, `prosemirror-model` 1.25.11, `prosemirror-state` 1.4.4, `prosemirror-view` 1.42.2, `micromark*`, `mermaid` 12.0.0, `wunderbaum` 0.14.1
- *UI:* `@mantine/*` 9.6.2, `react` 19.2.8, `react-dom` 19.2.8, `@tabler/icons-react` 3.46.0, `react-icons` 5.7.0, `motion` 13.4.4
- *Content processing:* `dompurify` ^3.4.15, `parse5` 8.0.1, `officeparser` 8.0.0, `file-type` 22.1.1, `image-size` 2.0.4, `prettier` 3.6.2, `mdast-util-from-markdown` 2.0.3, `mdast-util-to-string` 4.0.0
- *Data:* `zod` 4.4.3, `dayjs` ^1.11.23
- *Desktop:* `@tauri-apps/api` 2.11.1, `plugin-autostart` 2.5.1, `plugin-notification` 2.4.0
- *Code editor:* `codemirror` 6.0.2, `@codemirror/{state,view,language,lang-css,lang-html,lang-javascript,lang-markdown}`, `@lezer/highlight`
- *Misc:* `nspell` 2.1.5

**Development (11).** `@biomejs/biome` 2.5.9, `@playwright/test` 1.62.1, `@tauri-apps/cli` 2.11.5, `@types/bun` 1.4.0, `@types/node` 26.2.0, `@types/react` 19.2.18, `@types/react-dom` 19.2.4, `@types/jsdom` 21.1.7, `@vitejs/plugin-react` 6.1.0, `jsdom` 26.1.0, `typescript` 7.0.2, `vite` 8.2.2.

**Dependency observations — VERIFIED:**

- `AGENTS.md` §6 forbids floating major versions. Four deps use `^`: `@codemirror/lang-markdown` ^6.5.2, `dayjs` ^1.11.23, `dompurify` ^3.4.15. Held in check by the lockfile, but a deviation from the stated rule.
- `prettier` is a **production** dependency.
- `react-icons` 5.7.0 appears **unused** in `src/`.
- **`fflate` is present in `node_modules` transitively but NOT declared.** Relevant because Bun has no ZIP support — see §6.

---

## 4. Architecture

**Modular monolith** ([ADR-002](adr/ADR-002-bun-hono-sqlite.md)): one Bun process, one Hono app, one SQLite file. Three source roots:

| Root | Files | Contents |
|---|---|---|
| `src/server/` | 39 | `routes/` 8, `services/` 3, `repositories/` 2, `database/` 2, `backup/` 4, `attachments/` 5, plus `config/`, `settings/`, `logging/`, `utils/`, `shutdown-coordinator.ts` |
| `src/web/` | 169 | `features/` 126, `layout/` 8, `services/` 8, `components/` 5, `hooks/` 5, `theme/` 3, `diagnostics/` 3, `util/` 5 |
| `src/shared/` | 19 | `contracts/` 4, `schemas/` 10, `constants/`, `schedule/` 2, `attachments/` 2 |

**Layering: routes → services → repositories → database.** Routes validate and delegate; services hold business rules; repositories own SQL. **VERIFIED** across `routes/pages.ts` → `services/page-service.ts` → `repositories/page-repository.ts`.

**Shared code** via tsconfig paths `@rtwiki/shared/*`, `@rtwiki/server/*`, `@rtwiki/web/*` and a matching Vite alias. `src/shared/constants/index.ts` is the single source for ~55 named constants; `AGENTS.md` §5 requires this and forbids restating values.

**Configuration** derives all paths from the **executable's** directory, never the working directory ([ADR-005](adr/ADR-005-portable-data-layout.md)). `config/index.ts` exports `createConfig`, `resolveRuntimePaths`, `joinPaths`, `dirname`. All persistent settings (port, close behavior, backup schedule, window geometry) live in the `settings` table inside `rtwiki.sqlite` — one source of truth. The legacy JSON files are no longer read or written.

**Data flow.** React state in `App.tsx` → hooks (`use-pages-controller`, `use-schedule-controller`) → thin API clients (`services/pages-api.ts`, `schedule-api.ts`) → `fetch` → Hono routes → services → repositories → `bun:sqlite`. Autosave is a debounced controller (`rich-editor/use-autosave.ts`, `PROVISIONAL_AUTOSAVE_DEBOUNCE_MS` = 2000).

**Architectural boundaries that matter:**

- **BlockNote JSON is canonical page storage**; HTML and Markdown are conversion formats ([ADR-004](adr/ADR-004-canonical-block-json-format.md))
- **No parallel import paths** — `AGENTS.md` §4 mandates one shared pipeline
- **`bun:sqlite` only, hand-written parameterised SQL, no ORM** ([ADR-002](adr/ADR-002-bun-hono-sqlite.md))
- Markdown pages use a separate `{version, markdown}` content schema from BlockNote pages
- Unknown blocks are preserved via `containUnknownBlocks` (`rich-editor/document.ts`)

---

## 5. Features Already Built

| Feature | Status | Main files | Tests |
|---|---|---|---|
| **Page CRUD** | Built | `routes/pages.ts`, `services/page-service.ts`, `repositories/page-repository.ts` | unit + many specs |
| **Page hierarchy** (tree, drag-reorder, reparent) | Built | `repositories/page-repository.ts`, `features/sidebar/page-tree.tsx`, `tree-context-menu.tsx` | `tree-*` (4 specs), `tab-reorder` |
| **Rich Note editor** (BlockNote) | Built | `features/rich-editor/` (40 files) | `rich-note`, `rich-workspace`, `block-movement`, `toolbar-controls` |
| **Markdown pages** | Built | `features/markdown/` (12 files) | `markdown-columns`, `markdown-mermaid` |
| — micromark pipeline, GFM, math (KaTeX) | Built | `markdown-render.ts`, `math-inline-github-rule.ts` | `markdown-render.test.ts` |
| — `:::columns` with draggable dividers | Built | `markdown-columns*.ts` | `markdown-columns` + `-sizing` |
| — ` ```mermaid ` diagrams | Built | `markdown-mermaid.ts`, `markdown-mermaid-hydrate.ts` | unit + `markdown-mermaid.pwspec.ts` |
| **Diagram page** (Mind Map page retired, ADR-019) | Built | `features/visual-pages/`, `rich-editor/blocks/mermaid-*` | `visual-blocks`, `visual-pages`, `diagram-*` |
| **Visual blocks** (formula, diagram, callout) | Built | `rich-editor/blocks/` | `visual-blocks.pwspec.ts` |
| **Calendar / scheduler** | Built | `features/calendar/` (8 files), `routes/schedule.ts` | **no dedicated browser spec** |
| **Recurrence** | Built — **weekly or one-off only** | `shared/schedule/calendar.ts` | unit |
| **Notifications** (in-app + optional browser/OS) | Built | `calendar/schedule-notifications.tsx`, `services/schedule-notifier.ts` | unit |
| **Search** | Built — `LIKE`, **not FTS5** | `page-repository.ts:367,384` | `connect-find` |
| **Quick finder (Ctrl+K)** | Built | `features/finder/quick-finder.tsx` | `connect-find.pwspec.ts` |
| **Trash** (soft delete, restore, permanent) | Built | `routes/pages.ts`; `features/trash/trash-view.tsx` | `trash-view` |
| **Attachments — images** | Built, bytes as BLOB | `attachments/`, `attachments` table | `images.pwspec.ts` |
| **Attachments — documents** | Built | `document-detect.ts`, `image-detect.ts` | `documents`, `document-surfaces`, `html-subfiles` |
| **HTML pages** with sandboxed iframe | Built | `features/html/`, `html-editor/` | `html-preview`, `html-subfiles` |
| **Wiki links / backlinks** | Built | `blocks/wiki-link.tsx`, `page_links` table | unit |
| **Autosave** | Built, debounced 2 s | `use-autosave.ts` | `save-indicator.pwspec.ts` |
| **Settings** (appearance, layout, editor, scheduler, desktop, debug logs, **backup**) | Built | `features/settings/settings-workspace.tsx` (27 KB) | `settings-nav.pwspec.ts` |
| **Themes** (light/dark, follows OS) | Built | `theme/`, `config/index.ts` | `color-scheme.pwspec.ts` |
| **Tabs** | Built | `features/tabs/tab-strip.tsx` | `tab-reorder` |
| **Spellcheck** | Built | `features/rich-editor/spell/` | `spell-check.pwspec.ts` |
| **Keyboard shortcuts** | Built | `features/shortcuts/` | `window-chrome`, `connect-find` |
| **Debug mode / log viewer** | Built | `diagnostics/`, `debug-log-viewer.tsx` | unit |
| **Backup & restore** | **Built on this branch** | `server/backup/` (4 files) | 3 unit + 1 browser spec |
| **Export single page to Markdown** | Built | `sidebar.tsx` `onExportPage` | — |
| **Import single `.md`** | Built (1 MB cap) | `sidebar.tsx` | — |
| **`.rtwiki.zip` note-package** | **NOT BUILT** | — | — |
| **File-ingest foundation** (`POST /api/import`, `POST /api/attachments`) | **Built** | `server/ingest/`, `server/routes/import.ts` | `import-api`, `ingest-*`, compiled E2E |
| **Full eight-stage shared import pipeline** | **NOT BUILT** | — | — |
| **Block registry** | **NOT BUILT** — `schema.ts` is a hand-maintained 6-item list | `rich-editor/schema.ts` | — |
| **Authentication / users / permissions** | **NOT BUILT, by design** | — | — |
| **Version history** | **NOT BUILT** — `pages.version` is one integer for the 409 guard | — | — |
| **Charts** | **NOT BUILT** — [ADR-010](adr/ADR-010-chart-block.md) is titled "Future Feature" | — | — |

---

## 6. AI Features

**Nothing AI-related is implemented. VERIFIED.** No provider SDK, no model call, no API-key handling, no prompt, no inference anywhere in `src/`. `mermaid` and `nspell` are the only "intelligent" libraries and neither is an LLM.

**Documented but not built** � [AI_CONTENT_IMPORT.md](AI_CONTENT_IMPORT.md) specifies the whole contract:

- The `.rtwiki.zip` note-package format (`manifest.json`, `content.json`, optional `page.html`, `style.css`, `script.js`, `assets/`)
- Four import entry points: paste, file drop, a picker, and `POST /api/v1/import/pages`
- Eight pipeline stages: `adapter -> validation -> sanitize -> asset localization -> convert -> preview -> canonical JSON -> transactional save`
- A canonical `richHtml` block with seven fields for non-lossless storage

**Everything in that document is fictional except the pipeline shape. VERIFIED by search:**

| Claimed | Reality |
|---|---|
| `config.import.maxPackageBytes` (50 MB) | **No `import` key on `AppConfig`** |
| `richHtml` block, 7 fields | **0 matches in `src/`** |
| `POST /api/v1/import/pages` | **0 matches in `src/`** |
| "Unknown blocks flagged for review" | `isUnknownBlockPreserved` is imported by nothing in `src/` except one test � the *preservation* half is real, the *warning* half is not |
| "`.rtwiki.zip`" | **Bun cannot write ZIP.** `Bun.Archive` is tar-only and rejects a zip signature. The format cannot be produced by the current runtime without a new dependency |

`README.md` also describes a future optional AI chat: provider-neutral, a local-model adapter for offline use, or an explicitly opt-in cloud provider with disclosure. `AGENTS.md` �4 states RTWiki core has no AI dependency and that this is not part of the MVP.

---

## 7. Authentication & Security

**There is no authentication.** No users, no passwords, no sessions, no login. Single-user by design, documented in [ADR-001](adr/ADR-001-browser-first-local-application.md) and [SECURITY.md](SECURITY.md) �1. Anyone who can reach the loopback port has full access. **A deliberate product decision, not a gap.**

**What protects the loopback service instead � all four VERIFIED:**

1. **Host header allowlist on every request.** `src/server/utils/request-host.ts`, registered at `app.ts:163-167`. Stops DNS rebinding, where the browser sends no `Origin` and no `Sec-Fetch-Site` so `isSameOrigin` would otherwise accept. Cites CVE-2024-28224 (Ollama) and CERT/CC VU#652514. Deliberately permissive: a check that blocks a real user is treated as the worse bug.
2. **`isSameOrigin()` on unsafe methods only.** `utils/request-origin.ts`, `app.ts:170`. GET is exempt so health checks and the desktop shell keep working.
3. **Per-process shutdown token.** Header `x-rtwiki-shutdown-token`, compared with `timingSafeEqual`. Required by `POST /api/shutdown` and `POST /api/backup/restore`.
4. **Security headers.** Hono `secureHeaders` at `app.ts:91` (no `contentSecurityPolicy` option — the main app sends no CSP header, ADR-046).

**Known gaps, all documented in `AGENTS.md` �9:**

- `Cache-Control` is set at exactly four sites; **the entire JSON API returns no cache directives**
- A per-route `bodyLimit` exists on attachments; **there is no global request ceiling** � the right place would be a `bodyLimit` in `createApp()`, unbuilt
- `PRAGMA synchronous` is never set, so `VACUUM INTO` output durability rests on a compile flag inside Bun's SQLite
- LAN binding is forbidden until the cross-origin work is signed off

**Input validation:** zod schemas in `src/shared/schemas/` (10 files), byte-bounded strings, per-route body caps in `src/shared/constants/index.ts`, `sanitize-path.ts` for filesystem paths, and DOMPurify on the **Markdown render path only** � not on pasted HTML, the raw-HTML page, or diagram output.

**Secrets:** none. No `.env` consumption in `src/`. `AGENTS.md` �7 forbids `AppData`, `%LOCALAPPDATA%`, and environment-variable data overrides.

---

## 8. Database

**Eight tables**, all defined in the single file `src/server/database/migrations.ts`; eight name-keyed migrations run at startup from `bootstrap.ts`.

**`pages`** � `id TEXT PRIMARY KEY`, `title`, `content` (JSON, page-type-specific), `page_type`, `parent_id` (self-FK, `ON DELETE SET NULL`), `position`, `created_at`, `updated_at`, `deleted_at` (soft delete), `version` (single integer). Adjacency-list hierarchy. **`id` is TEXT, so `pages` is a rowid table** � see �17.

**`page_links`** � `source_id`, `target_id`. No FK constraints; broken links are deliberately preserved (`migrations.ts:81-82`).

**`search_index`** � `page_id`, `title`, `content`, mirrored to the unused `search_index_fts` virtual table.

**`attachments`** � metadata plus a `data BLOB` column ([ADR-014](adr/ADR-014-blob-stored-image-bytes.md)). `stored_name` is retained as `UNIQUE` when any row still has `data IS NULL`.

**`schedule_entries`**, **`reminders`**, **`schedule_presets`**, **`_migrations`**.

**Connection lifecycle** � `src/server/database/index.ts`. WAL plus `foreign_keys = ON` at every connection; `checkIntegrity()` at startup, now try/catch-wrapped so a throw counts as failure. **`closeDatabase()`** is idempotent and exists for the restore swap.

**Important queries � five tie-break on rowid, and `VACUUM INTO` may renumber it:**
- `page-repository.ts:365`, `:382` � `ORDER BY updated_at DESC, rowid DESC`
- `page-repository.ts:430`, `:435` � `ORDER BY position, rowid` (**this is page-tree order**)
- `migrations.ts:67` � a one-time data fix, not a live dependency

**Data layout** ([ADR-005](adr/ADR-005-portable-data-layout.md)), beside the executable:

```
RTWiki.exe
data/   rtwiki.sqlite   attachments/   backups/
logs/    rtwiki.log
```

---

## 9. API

All routes verified from source. `dataDir`-guarded handlers return 503 when unavailable (the default test instance). **No authentication on any route**; the cross-origin guard and shutdown token are the only gates.

**Pages** � `routes/pages.ts`

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/pages` | List, 50-row window, `?q=` search |
| POST | `/api/pages` | Create |
| GET | `/api/pages/trash` | Soft-deleted pages |
| GET | `/api/pages/:id` | Fetch one |
| PATCH | `/api/pages/:id` | Update; **409 on `version` mismatch** |
| POST | `/api/pages/:id/move` | Reparent / reorder |
| POST | `/api/pages/:id/duplicate` | Duplicate subtree |
| POST | `/api/pages/:id/restore` | Undelete |
| DELETE | `/api/pages/:id` | Soft delete |
| DELETE | `/api/pages/:id/permanent` | Hard delete |
| GET | `/api/pages/:id/links` | Outgoing wiki links |
| GET | `/api/pages/:id/backlinks` | Incoming links |

**Schedule** � `routes/schedule.ts`
`GET|POST /entries` � `GET|PATCH|DELETE /entries/:id` � `GET|POST /reminders` � `GET|PATCH|DELETE /reminders/:id`

**Schedule presets** � `routes/schedule-presets.ts`
`GET|POST /` � `PATCH|DELETE /:id` � `POST /apply`

> **Caution:** `POST /apply` with `mode:"replace"` runs unqualified `DELETE FROM schedule_entries` and `DELETE FROM reminders` inside one transaction. It is behind the origin guard, but a request with no named existing source erases the whole timetable. Flagged in `AGENTS.md` �9.

**Attachments** � `attachments/attachment-routes.ts`
`POST /` (bodyLimit) � `GET /:id` � `GET /:id/view` � `GET /:id/text` � `DELETE /:id`

**Backup** � `routes/backup.ts` *(this branch)*

| Method | Path | Purpose | Extra gate |
|---|---|---|---|
| GET | `/api/backup` | Slots, settings, which are due | � |
| GET | `/api/backup/inspect?file=` | Validate without side effects (for the confirm dialog) | � |
| PUT | `/api/backup/settings` | Enable flags and intervals | � |
| POST | `/api/backup/run` | Take a backup now | � |
| POST | `/api/backup/restore` | Validate, swap, shut down | **Shutdown token** |

**Settings** � `routes/settings.ts`
`GET|PUT /server` � `POST /server/restart` � `GET|PUT /desktop`. 4 KiB private body cap.

**Shutdown** � `routes/shutdown.ts`
`GET /token` � `POST /` (token + same-origin, returns 202)

**Diagnostics**
`POST|GET /api/client-errors` (8 KB cap, 20 per 60 s) � `POST|GET /api/client-debug-events` (32 KB cap, 120 per 60 s)

**Health** � `GET /health`, unauthenticated, runs `checkIntegrity()`, 503 on failure.

**Static** � `app.use('/*', serveStatic(...))`, registered last.

---

## 10. Frontend Pages & UI

**No routes.** Navigation is React state: `App.tsx:277-283` holds `settingsOpen`, `calendarOpen`, `trashOpen`, `favoritesOpen`; the page tree drives the central workspace. URL is synced manually through the History API (`syncHistory`, `App.tsx:89`).

**Shell** � `layout/app-shell.tsx` (Mantine AppShell, responsive drawer), `utility-rail.tsx` (Home, collapse, Search, New page, Favorites, Calendar, Trash, Shortcuts, Theme, Settings, Stop), `sidebar.tsx` (search + tree), `pane-divider.tsx` (draggable resize), `workspace/` (right sidebar, status bar, `workspace-session.ts`).

**Screens** � Dashboard (`features/dashboard/`) � Rich Note / Markdown / Diagram / HTML page editors � Calendar � Favorites � Trash � Settings.

**Settings sections** � the `Section` union at `settings-workspace.tsx:68`: `appearance`, `layout`, `editor`, `debugLogs`, `scheduler`, `desktop`, **`backup`**. Each renders as `<Stack className={classes.section}><Title order={5}>`.

**Dialogs and modals** � `new-page-dialog.tsx`, `delete-confirm-modal.tsx`, `restore-confirm-modal.tsx` *(this branch)*, `stop-confirm-modal.tsx`, `quick-finder.tsx`, `source-find-dialog.tsx`, and the calendar's `EventPopover` / `GhostPopover`.

**Design system** � Mantine 9.6.2 with CSS Modules. `src/web/theme/` holds the registry and customisation; `config/index.ts` holds the `UI_TEXT` dictionary holding every user-facing string.

**Component usage, VERIFIED by counting imports:** Text 24, Stack 20, Button 18, ActionIcon 15, Tooltip 14, Group 11, Box 9, Alert 8, TextInput 6, Modal 5, Menu 5, `Table` 2 files, `Notifications` 1. **`Progress` is used nowhere**, and `Loader` 3 times � so a progress bar would be an unfamiliar pattern.

---

## 11. Desktop Application

**A Tauri 2 shell that loads the app from the local server.** `tauri.conf.json`: `devUrl` `http://127.0.0.1:8080`, `frontendDist`, `withGlobalTauri: true`, `"csp": null`.

- **`main.rs`** manages the window with custom chrome and no OS titlebar (`features/window-chrome`), starts the **in-process Rust backend** (Axum), and handles `on_navigation` to refuse navigation away from loopback.
- **`geom.rs`** holds window geometry, deliberately **excluded from backups** (`AGENTS.md` �7).
- **Capabilities are least-privilege.** `default.json` grants window controls plus the autostart and notification plugins. `remote-loopback.json` separately declares window controls for `http://127.0.0.1:*`, because Tauri treats the loopback server as a remote origin; without it "every window command is denied and the custom chrome renders inert."

**Web vs desktop differences** � native mode adds window controls, OS notifications, autostart, and close behaviour (`ask` / `minimize` / `quit`); the browser build gets a tab and a Stop button. `services/native-bridge.ts` imports Tauri plugins dynamically, only in native mode.

**Bootstrap (startup sequence) and graceful shutdown.** Bootstrap detects a
running copy first (the only earlier access is a read-only port probe), then
checks the data folder, opens/migrates/verifies the database, reads settings per
key, chooses the port (a busy port produces a clear `--port` message and is never
auto-picked), starts the server and waits for health before opening the window.
Every step logs a named event. Graceful shutdown runs on window close, quit
menu, restart and system shutdown (`RunEvent::ExitRequested`): best-effort
geometry, bounded stop of new work, a full save into the main database file with
a short limit (log-and-continue on failure), clean database close, flag-file
cleanup, and stopping the server only when no other copy owns it. The folder is
**normally safe to copy after a clean close**. A clean-exit marker records an
unclean previous run; an owner marker with PID identity verification prevents a
stale marker from killing an unrelated process. The compiled server is a
GUI-subsystem PE image (`hideConsole: true`); fatal errors still reach the log
and a findable `STARTUP-ERROR.txt`.

**Status: Rust toolchain is available here** (`cargo`/`rustc` 1.99.1), so
`cargo test` from `src-tauri/` and `bun run build:desktop` can be run locally;
CI remains the authoritative build for the portable artifact.

**Former status note (superseded): never built or run on this machine** � there is no Rust toolchain, so `bun run build:desktop` is CI-only.

---

## 12. Testing

**Unit and integration � `bun test`. 1187 tests across 75 files, 0 fail, ~13 s. VERIFIED by running it.** Files at the `tests/*.test.ts` root plus `tests/utils/dom-harness.ts`.

**End-to-end � Playwright. 40 specs, ~387 declared `test()` calls.** `workers: 1`, `retries: 0`, `timeout: 30s`, `expect.timeout: 15s`, `trace: 'retain-on-failure'`. Each run launches a real server through `webServer` (`bun src/server/index.ts --no-open --port $PORT`).

**Component tests: none as a category.** React is exercised only through browser specs.

**API and database tests** are unit-level against a temp `dataDir`. `bootstrap()` accepts `dataDir?`, so tests never touch real data � **which means test runs do not corrupt the user's real database.**

### Uncovered and weak areas

1. **The backup browser spec has never passed.** `test-results/.last-run.json` records `status: "failed"` with three failed tests. `backup-panel.pwspec.ts:57` times out at 30 s waiting for `backup-enabled-monthly` to become clickable � the element resolves, is visible, enabled and stable, then the click hangs. **VERIFIED from the artifacts on disk.**
2. **No test that a written backup is itself valid.** `createBackup` moves the `.partial` onto the slot and returns `ok`; nothing calls `validateBackupFile` on the result. **VERIFIED** � a backup can land corrupt and go unnoticed until restore.
3. **FTS5 is entirely untested** because it is never queried.
4. **The calendar has no dedicated browser spec.** `tests/browser/` contains no `calendar.pwspec.ts`, despite ~8 feature files and a reminder notifier.
5. **The desktop shell is untested** and unbuildable on this machine.
6. **`tests/utils/dom-harness.ts` exists because per-file JSDOM breaks 26 tests** � `markdown-render.ts` binds DOMPurify at import time. A latent hazard: one incidental import re-creates it.
7. **A repo-wide `mock.module` leak** was reported and worked around rather than fixed: several suites call `mock.module("./client")` without `mock.restore()`, and Bun's registry is process-global.

---

## 13. CI/CD & Quality Gates

**Five workflows. Every action is pinned to a commit SHA. `permissions: contents: read`.**

| Workflow | Trigger | Gates |
|---|---|---|
| `build.yml` � *verify* | push to main/develop/`feature/**`, PR to main | `bun install --frozen-lockfile` -> app-version check -> diagram-runtime drift -> `format:check` -> `lint` -> `typecheck` -> `build:web` -> `bun test` |
| `build.yml` � *browser-tests* | same | install -> `build:web` -> `scripts/measure-bundle.ts` -> `playwright install --with-deps chromium` -> `bunx playwright test` -> upload diagnostics on failure |
| `docs-quality.yml` | � | `bun scripts/verify-docs.ts` |
| `windows-desktop.yml` | push to main/develop, manual | the one canonical Windows packaging workflow: Rust toolchain + cache, `validate-ico.ts`, `cargo metadata --locked`, `build:desktop`, `package-desktop.ps1` (`RTWiki.exe` + `web/`), desktop smoke, `verify-compiled-e2e.ts`, portable ZIP, PDB symbol artifact |
| `windows-smoke.yml` | � | build -> package -> Windows smoke test |
| `tmp-format.yml` | � | remote `biome check --write`, uploads a patch. **Temporary. VERIFIED** |

**Bun is pinned to `1.4.0` in every workflow. The local runtime is 1.4.2 — VERIFIED skew.**

**Local gate results, all run just now: VERIFIED**

| Gate | Result |
|---|---|
| `bun run typecheck` | exit 0 |
| `bun run format:check` | exit 0 |
| `bun run lint` | exit 0 (61 warnings, 0 errors) |
| `bun test` | 1187 pass, 0 fail |
| `bun scripts/verify-docs.ts` | exit 0 |

**Lint baseline is 61 warnings, 0 errors.** Warnings are not a gate failure; treat any change to that number as a signal.

---

## 14. Documentation

**26 files in `docs/`, plus 18 ADRs in `docs/adr/`.** Markdown links and structure are machine-verified by `bun scripts/verify-docs.ts` (56 files, 489 links, 60+ structural checks, currently passing).

| Document | KB | Purpose |
|---|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | 32.8 | System architecture as intended |
| [SECURITY.md](SECURITY.md) | 52 | Threat model and security requirements, with per-control verification status |
| [DEVELOPMENT_STANDARDS.md](DEVELOPMENT_STANDARDS.md) | 26.2 | Code and architecture standards |
| [PRODUCT_REQUIREMENTS.md](PRODUCT_REQUIREMENTS.md) | 10.8 | Requirements R-040+ |
| [ACCEPTANCE_CRITERIA.md](ACCEPTANCE_CRITERIA.md) | 23 | AC-063+ |
| [MVP_SCOPE.md](MVP_SCOPE.md) | 6.6 | MVP milestones |
| [ROADMAP.md](ROADMAP.md) | 16.9 | Phases 0�7 and approved slices |
| [AI_CONTENT_IMPORT.md](AI_CONTENT_IMPORT.md) | 10.6 | Import contract � **largely fictional, see �6** |
| [DATA_MODEL.md](DATA_MODEL.md) | 12 | Schema |
| [CI_CD.md](CI_CD.md) | 7.6 | Pipeline |
| [WIKI_LINKS.md](WIKI_LINKS.md) | 3.7 | Linking syntax |
| [VISUAL_BLOCKS.md](VISUAL_BLOCKS.md) | 8 | Visual block reference |
| [DEBUG_MODE.md](DEBUG_MODE.md) | 5.4 | Debug mode |
| [REFERENCE_RESEARCH.md](REFERENCE_RESEARCH.md) | 7.1 | External research |
| [BACKUP_PLAN.md](BACKUP_PLAN.md) | 38.2 | Backup design � see �17 for known defects |
| [BACKUP_RESEARCH.md](BACKUP_RESEARCH.md) | 23 | Trilium backup study |
| [HANDOVER.md](HANDOVER.md) | � | This document |
| [rtwiki-uiux.md](rtwiki-uiux.md) | 109.8 | UI/UX reference |
| [rtwiki-uiux-guide.md](rtwiki-uiux-guide.md) | 41.8 | UI/UX guide |
| [trilium-uiux-reference.md](trilium-uiux-reference.md) | 18.6 | Trilium UI reference |
| [trilium-uiux-spec.md](trilium-uiux-spec.md) | 52.4 | Trilium UI spec |
| [ui-ux-audit-report.md](ui-ux-audit-report.md) | 42.7 | UI audit |
| [ui-ux-audit-findings.md](ui-ux-audit-findings.md) | 8.7 | Audit findings |
| [UI_UX_PLAN.md](UI_UX_PLAN.md) | 7.8 | UI plan |
| [VISUAL_MVP_TRACKER.md](VISUAL_MVP_TRACKER.md) | 68.1 | Visual MVP tracker |

Also at the repository root: `README.md` and `UI-AUDIT-REPORT.md`. `AGENTS.md` is the binding agent protocol � see �19.

**ADRs, all marked Accepted.** 001 browser-first local application � 002 Bun/Hono/SQLite � 003 React/BlockNote/Mantine � 004 canonical Block JSON � 005 portable data layout � 006 rich content and import contract � 007 sandboxed custom content � 008 page hierarchy and workspace tree � 009 study scheduler notifications � 010 chart block *(Future Feature � not built)* � 011 Tauri desktop wrapper � 012 diagram rendering and sanitisation � 013 image attachments � 014 blob-stored image bytes � 015 document attachments � 016 inline document viewing � 017 Markdown engine micromark � 018 documented vs built.

**A warning that matters more than any single file:** `AGENTS.md` �13 states the rule that **"Verified" requires full enforcement**, and that a partial control must be enumerated half by half rather than rounded up. That rule exists because an earlier audit found **eight documents describing an architecture that was never built** � Drizzle, `@blocknote/diagram-block`, a drag-and-drop library, the import pipeline, the block registry, `richHtml`, FTS5 search, and backup. [ADR-018](adr/ADR-018-documented-vs-built.md) exists to reconcile them. **Where a document and the code disagree, the code is authoritative.**

---
## 15. Current Project Status

### Completed and verified

Pages and hierarchy; BlockNote rich editing; the micromark Markdown pipeline with maths, `:::columns` and Mermaid fences; diagram and mind-map pages; the calendar with recurrence and notifications; image and document attachments; search, quick finder, wiki links and backlinks; trash with soft delete; tabs; light/dark theming; autosave; the settings workspace; spellcheck; keyboard shortcuts; the Tauri desktop shell (CI-built only); and, on this branch, backup and restore.

**Unit: 1187 pass / 0 fail across 75 files. Browser: 387 declared tests, of which the 5 `backup-panel` tests have never passed.**

### In progress

Nothing mid-edit. The working tree is clean; four commits sit unmerged on `feat/backup-restore`.

### Partially implemented

- **Backup and restore** � built and unit-tested, but its browser spec has never passed, and nothing validates a backup after writing it.
- **Search** � works, on `LIKE` over a 50-row window. FTS5 is provisioned and unused, so it will not scale.
- **Calendar** � built with no browser-level coverage.
- **Desktop shell** � fully written, never compiled or run locally.

### Planned, documented, not built

The full eight-stage shared import pipeline and the `.rtwiki.zip` package; the block registry (which the full pipeline depends on); version history; LAN access; the mind-map editor; export-format evaluation; a chart block; optional AI chat. A narrower file-ingest foundation is built ([ADR-024](adr/ADR-024-one-ingest-pipeline-and-structured-import.md)).

### Blocked

- **`build:desktop` needs a Rust toolchain** this machine does not have. CI-only.
- **The documented `.rtwiki.zip` format cannot be produced by the runtime.** Bun has no ZIP writer; `Bun.Archive` is tar-only. A dependency decision is required.
- **The full import pipeline depends on the block registry**, which does not exist. Architectural, not tooling. The built file-ingest foundation does not depend on it.
### Technical debt

- **`rich-editor/schema.ts` is a hand-maintained six-spec list.** `AGENTS.md` �6 calls this a rule violation; every new block edits a central list.
- **Two test harnesses are shared global state** � `tests/utils/dom-harness.ts` and the `mock.module` leak. Both worked around, neither fixed.
- **`AGENTS.md` and `BACKUP_PLAN.md` contain known internal contradictions.** See �17.
- **Search will not scale** � `LIKE`, with FTS5 unused.
- **Attachment bytes live in the database**, so a large image library inflates the file `VACUUM INTO` rewrites on every backup. No mitigation exists.
- **The FTS5 table is created and never read or written** — no triggers maintain it, and none exist; an earlier version of this file claimed otherwise and was wrong. The table costs an empty file, not a running cost.

---

## 16. Git & Development History

**Current branch `feat/backup-restore` @ `9cf3a76`, branched from `docs/security-claims` @ `bc790b8`. Tree clean.**

| Branch | Tip | Note |
|---|---|---|
| `feat/backup-restore` | 9cf3a76 | **current**, 4 commits ahead |
| `docs/security-claims` | bc790b8 | long-lived integration branch |
| `main` | cd24834 | far behind � a formatting commit only |
| `develop` | 775797f | behind |
| `docs/adr-018-documented-vs-built` | 9d557b8 | superseded |
| 7 further `feat/*` and `docs/*` branches | various | historical |

**Recent commits, newest first:**

```
9cf3a76 test(backup): round trip, one case per rejection reason, named guards
046b64e feat(settings): Backup panel, with a restore dialog that says what it will do
135710b feat(backup): take backups with VACUUM INTO, validate before every restore
91ed803 docs: record the backup and restore design, and what is now built
bc790b8 feat(markdown): a ```mermaid fence in a note now draws its diagram
0194368 feat(markdown): a ```mermaid fence becomes a placeholder
68655ad refactor(theme): the toolbar divider reads its named colour source
013c8f2 refactor(markdown): a pane's share is a CSS variable
b1ab91f refactor: delete config nothing reads; stop a failed settings load showing as defaults
ab19e12 test(browser): two specs that only passed on a machine with a used database
899b752 fix(ui): five defects found by reading the code against what it claims
459502c docs: make every claim match the code
```

Before those: `6e0d800` (`:::columns` with a draggable divider), `f145259` (the Ctrl+K focus race), `45c1224` and `cfdb539` (Host allowlist plus a global origin check), `476de71` (409 on stale page writes).

**Major phases, inferred from history:**

1. Bun/Hono/SQLite backend, Hono routes, hand-rolled repository layer
2. BlockNote rich editing, then images, then documents as BLOBs (ADR-013/014/015/016)
3. The Tauri desktop shell (ADR-011)
4. A documentation-truth audit producing ADR-018, after eight documents were found describing an architecture that was never built
5. The micromark Markdown engine (ADR-017) with maths and columns
6. Backup and restore (current)

**Conventions.** Commits use conventional prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`) with long prose bodies explaining *why*, usually citing measured evidence. `AGENTS.md` �3 requires a dedicated branch per task and forbids merging to `main` without authorisation.

---

## 17. Current Backup & Restore Work

**Branch `feat/backup-restore` @ `9cf3a76`, clean tree, four commits unmerged.**

| Commit | Scope |
|---|---|
| `91ed803` | `docs:` design plus what is now built |
| `135710b` | `feat(backup):` server and shared constants |
| `046b64e` | `feat(settings):` Backup panel and restore dialog |
| `9cf3a76` | `test(backup):` round trip, per-reason validation, browser spec |

**Implementation.** `src/server/backup/` � `backup-service.ts` 11.3 KB, `restore-service.ts` 8.6 KB, `schedule.ts` 5.2 KB, `validation.ts` 8.8 KB. UI in `features/settings/backup-panel.tsx` and `restore-confirm-modal.tsx`. Routes in `routes/backup.ts`. Constants from `src/shared/constants/index.ts:161`.

**Mechanism: `VACUUM INTO`** against the live database, chosen because a file copy of a WAL database passes `integrity_check` while having lost committed data still in the `-wal` sidecar. **Three fixed slots** (`BACKUP_SLOTS`), each overwriting only itself, with **deliberately no retention code**; intervals configurable, 1 hour to 8760.

**Settings persist in the SQLite `settings` table** (`backup.slots`, `server.port`, etc.) — one source of truth. A backup is a `VACUUM INTO` of the whole database, so restoring a backup also restores the settings it contained.

### What is genuinely right

- **The WAL sidecars move with the database.** `PRE_RESTORE_SIDECARS = ['', '-wal', '-shm']`. Replacing only the main file leaves the previous database's `-wal` beside the new one; SQLite treats a mismatched WAL as a hot journal and replays it, writing the old wiki's pages over the restored one. Silent, and the restore would appear to have worked. **Not in the design document; the most important thing the implementation added.**
- **The connection closes before anything moves** (`restore-service.ts:153`). SQLite on Windows does not open files with `FILE_SHARE_DELETE`, so renaming a live database fails `EBUSY`. Ordering is load-bearing.
- **Rollback on a failed copy** � the previous wiki is renamed back; if that also fails the error names where the pre-restore copy is. Nothing is ever deleted.
- **The backup is copied, not consumed** � restoring a slot leaves it intact and a retry is possible.
- **Validation opens its own read-only connection** (`validation.ts:180`), never the live one.
- **A throw from any validation step is a refusal, never a pass** (`:88-94`, plus a whole-sequence catch at `:195`).
- **Path containment uses `basename` then `path.relative`**, not a prefix test, which fails at a drive root (`restore-service.ts:68-83`).
- **Windows `rename` over an existing file was measured**, not assumed; no delete-then-rename fallback was written because none is needed.
- **A dead branch was removed rather than shipped** � an "is this the live database?" check that containment already made unreachable.

### Two gaps, both verified

1. **The written backup is never validated.** `createBackup` moves the `.partial` onto the slot and returns `ok`; `validateBackupFile` is not called on the result, confirmed by search. A backup can land corrupt and go unnoticed until the restore, when it is the only copy that exists. SQLite's guidance is that a backup never confirmed "is indistinguishable from no backup at all", and verification must run against the **completed image**. **The previous good backup is already gone by that point**, which makes this urgent rather than tidy.
2. **The browser spec has never passed.** `test-results/.last-run.json` records `status: "failed"` with three failed tests. `backup-panel.pwspec.ts:57` times out at 30 s on `getByTestId('backup-enabled-monthly')` � the locator resolves and the element is visible, enabled and stable, then the click hangs. Five tests declared. **This is the only feature whose end-to-end behaviour is unproven**, and restore is the worst possible candidate for unit-only confidence: the round trip is only real through the actual app, the actual shutdown and an actual reopen.

### Open documentation inconsistencies

| Where | Defect |
|---|---|
| `BACKUP_PLAN.md` �5.1 vs �5.3/�11 | �5.1 says `rtwiki-backup-daily`; �5.3 and �11 say `backup-daily`. **The code uses `rtwiki-backup-daily`** (`BACKUP_FILENAME_PREFIX`). The document contradicts itself |
| `BACKUP_PLAN.md` �5.4 | Says "12 `BEGIN`�`COMMIT` blocks" while its own breakdown sums to 10. The two extra matches are **comments** at `page-repository.ts:412` and `page-service.ts:121` |
| `AGENTS.md` �9 and `BACKUP_PLAN.md` �7.1 | Both state 60% truncation returns rows and 30% throws. **I measured 30%, 60% and 90%: all three threw.** The 60%-returns-rows case did not reproduce. **The code is correct** � it refuses a throw and requires a literal `ok` � but the documented rationale is wrong and is stated as measured fact |

**Rowid and restore � resolved, not a live risk.** Five queries tie-break on `pages` rowid, two of them the page-tree sibling queries, and `VACUUM INTO` may renumber rowids. But `(parent_id, position)` is not `UNIQUE`-enforced, yet **every** `position` writer sits inside a real `BEGIN IMMEDIATE` � including the create path, which is synchronous, wrapped, and carries a comment stating the intent. A tie is unreachable today. A duplicate-position query against both local databases returns **zero**, though that is 25 pages of test residue and not evidence at scale. Documented in `BACKUP_PLAN.md` �3.3.

### Acceptance criteria

Not separately formalised; derived from �11 of the plan. A round-trip test; a failed backup must preserve the previous good one; each of the seven validation steps rejects exactly what it should; `.partial` files swept at startup; taking the daily must not touch the weekly or monthly; a missed run caught up exactly once; `incremental_vacuum` never invoked during a backup; Windows rename behaves as expected. **The first six have unit tests. None has been verified in a browser.**

### What remains

1. Run the browser spec; report failures rather than adjusting the spec to pass
2. Validate the written backup
3. Reconcile the three documentation defects
4. The 500 MB measurement, which decides whether a bare `Loader` is enough. The design explicitly forbids building the Settings UI before this � and the UI is already built, so that ordering was inverted
---

## 18. Roadmap

From [ROADMAP.md](ROADMAP.md). **No items invented.**

| Phase | Heading | Reality |
|---|---|---|
| 0 | Planning & Documentation | Complete |
| 1 | MVP (Milestone Sequence) | Largely built. Named items include the block registry and the full import pipeline, both **unbuilt**; a narrower file-ingest foundation is built |
| 2 | Polish & Robustness | Partial |
| � | *Slices 1�5* (tree polish, dashboard cards, settings + live debug logs, Markdown polish, rich document improvements) | Settings and debug logs are built. **Note: slices 1�5 each state "No automated tests added during implementation", which contradicts `AGENTS.md` �11. An unresolved scope question for the owner.** |
| 3 | LAN Access from Other Devices | Not built. `AGENTS.md` �9 forbids authorising it before the cross-origin work is closed |
| 4 | Visual Mind Map Editor | Not built � mind maps exist as a Mermaid template (ADR-019), but not as an editor |
| 5 | Export Format Evaluation | Not started |
| 6 | Native Desktop Wrapper | Authorised and built; unrun locally |
| 7 | Optional AI Chat and Page Generation | Not started. Optional by design |

---

## 19. Important Project Rules

**`AGENTS.md` is the binding protocol. Its most load-bearing clauses:**

**Precedence (�1).** `AGENTS.md` governs all work. The current task prompt defines immediate scope. Accepted ADRs define architecture. Requirements and acceptance criteria define expected behaviour. Development standards and security requirements are mandatory. **On conflict, stop and report it rather than choosing.** An accepted ADR may not change without explicit owner authorisation and a superseding ADR. **Never invent features or expand scope.**

**Pre-work (�2).** Confirm repository and branch; inspect `git status`; **preserve existing user changes � never discard uncommitted work**; read the relevant documents; identify authorised files; check for overlapping in-flight changes; report blockers before implementing; never assume permission for unrelated cleanup.

**Git (�3).** A dedicated branch per task. No nested repositories. No `git reset --hard`, forced checkout, or broad deletion. No history rewriting, no force-push. Focused, clearly named commits. Never commit runtime data, logs, secrets, build output or dependencies. **Do not merge to `main` without authorisation.** Report branch and commit hash. **If the tree is unexpectedly dirty, stop and report.**

**Scope (�4).** Smallest complete change. No speculative abstraction or "future-proofing". No unrelated formatting or dependency updates. **No accounts, cloud sync, real-time collaboration, audio or video.** **No native desktop wrapper or LAN mode during the MVP without authorisation.** **Never silently replace an accepted library or architecture decision** � record it as a new ADR. **Never silently lose content during import; surface warnings instead.** Preserve unknown blocks. **Partly met � do not read this as whole:** preservation is verified, warning-surfacing is not. The `richHtml` block named here **was never implemented** � do not write code against it.

**Define once (�5).** One authoritative definition per reusable value. No duplicated validation or data-access logic. No paths, limits, routes, labels, colours or timing values scattered across files. Centralised typed configuration, Mantine tokens, a UI text dictionary. Avoid uncontrolled global mutable state. **Literal process-wide singletons are appropriate only for immutable config, the database connection, and the logger.**

**Architecture (�6).** Bun, Hono, `bun:sqlite` with hand-written parameterised SQL, **no ORM**. React + Vite, BlockNote with `@blocknote/math-block`. Diagram and mind-map blocks are **first-party**; `@blocknote/diagram-block` was named and never adopted. Mantine. DOMPurify. Search is `GET /api/pages?q=` matching `search_index` with `LIKE`. **The FTS5 table exists and is never queried � do not describe search as FTS5-backed.** Strict TypeScript. **BlockNote JSON is canonical storage.** A modular block architecture with a registry is required and **is not met** � `rich-editor/schema.ts` is a hand-maintained list. Lazy-load heavy diagram and math features. Pin stable versions, no floating majors.

**Portable filesystem (�7).** All paths derive from the **executable's** directory, never the working directory. **No `AppData`, no `%LOCALAPPDATA%`, no environment-variable data override.** No silent fallback to another directory � show a clear error and stop. Define directory and file names **once**. Create missing directories at startup. Check write access. Keep SQLite **WAL** and **SHM** inside `data/`. **Include the database and attachments in backups; exclude logs. NOW BUILT** (`src/server/backup/`) � one bare SQLite file via `VACUUM INTO`, three fixed slots, no retention code, and a **refusal** when a database is mid-migration. Rotate and limit logs; **never log private page or pasted content.**

**Coding standards (�8).** Strict TypeScript, no unjustified `any`. No magic strings or numbers. Small modules, explicit interfaces at boundaries. Reusable components; **no inline CSS except documented runtime-calculated exceptions.** Mantine theme tokens for visual values; a central UI text dictionary. Parameterised queries only, versioned migrations, transactions for multi-step writes. Central error handling with non-technical user-facing messages. Safe filenames and path handling, atomic file operations where practical. Debounced autosave with a visible indicator. **Comments that explain decisions, not obvious syntax; no swallowed exceptions.** No runtime CDN dependency; no secrets in source control. The 2000 ms autosave debounce and 50 MB attachment limit are **provisional centralised defaults** � `PROVISIONAL_AUTOSAVE_DEBOUNCE_MS` and `PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES`. The 50 MB figure is the **attachment** limit only.

**Security (�9).** Localhost-only binding; **never `0.0.0.0` without authorisation.** DOMPurify before HTML reaches the editor or database. Mermaid's `securityLevel: "strict"` with `htmlLabels: false`; **the 21 `DIAGRAM_TEMPLATES` are not a security boundary** � a user can type arbitrary Mermaid. Extension, MIME and size validation; path-traversal protection. No execution of uploaded documents. No arbitrary scripts from pasted HTML. Custom HTML/CSS/JS runs only in a sandboxed iframe. Reject cross-origin requests and validate the `Host` header. Set security headers. Enable foreign keys and wrap multi-step operations in transactions. **Treat a throw as failure in any validator.** Validate a backup before restoring. **Logs must contain no private content.** **LAN binding requires a separate authorised phase and security review.**

**Development/verification separation (�10).** The manager issues an implementation-only prompt; the agent changes only the authorised scope and reports; the manager reviews; a **separate verification prompt** follows. **An implementation agent must not claim verification it did not perform**, and must report commands run, checks skipped, and known limitations honestly.

**Quality gates (�11).** Formatting, linting, type checking, risk-based tests, frontend and backend builds, Windows executable compilation, a portable-artifact smoke test, coverage with no arbitrary threshold. **Do not weaken or bypass a failed gate.** Tests are required for database migrations, autosave and recovery, backup and restore, import and sanitisation, attachment validation and path safety, and API validation and error handling.

**GitHub Actions (�12).** GitHub-hosted runners; the portable Windows executable on `windows-latest`. Pinned Bun; frozen lockfile. **The user's PC needs no Bun, Node or compiler installed.** A portable ZIP artifact. **A required gate failure must block publication.** Least-privilege `permissions`.

**Documentation (�13).** Update documentation when behaviour or architecture changes. Keep `README.md` concise. Relative links. Mermaid for relationship diagrams. Add or update an ADR for architectural decisions. **Never mark implementation complete when only documentation exists.** Run `bun scripts/verify-docs.ts` whenever documentation or links change. **"Verified" requires full enforcement, and only for the claim as written** � a partial control is enumerated half by half, naming a file for each. **A regression test can go red for a reason unrelated to the defect, so the red must be red for the intended reason.**

---

## 20. Environment & Commands

```bash
# install
bun install --frozen-lockfile

# run
bun run dev              # hot server, passes --no-open (no browser tab)
bun run start            # server without --hot, passes --no-open (no browser tab)
bun run dev:web          # Vite only, port 5173, proxies /api to 127.0.0.1:8080

# quality gates
bun run typecheck        # tsc --noEmit
bun run lint             # biome lint .        (baseline 61 warnings, 0 errors)
bun run format:check     # biome check --linter-enabled=false .
bun run format:fix       # biome check --write .

# tests
bun test                 # 1187 tests / 75 files
bun test --watch
bun test --coverage
bun run test:browser     # playwright test
bunx playwright test <spec>
PLAYWRIGHT_PORT=8241 bunx playwright test      # avoid a port collision

# builds
bun run build            # build:web then build:server
bun run build:web        # vite build -> build/web
bun run build:server     # bun compile -> build/RTWiki(.exe)
bun run build:desktop    # tauri build --no-bundle  (NEEDS RUST; unavailable here)

# docs
bun scripts/verify-docs.ts
bun scripts/measure-bundle.ts

# database
bun run db:migrate

# other
bun run desktop:icons
bun run test:compiled-images
```

**Environment variables � the complete list: `PLAYWRIGHT_PORT`** (`playwright.config.ts:5`). No others are read by configuration. `AGENTS.md` �7 forbids a data-directory override; `dataDir` is a `bootstrap()` option used by tests, not an env var.

**Prerequisites.** Bun (CI pins **1.4.0**; local is **1.4.2**). Node and a compiler are **not** required on the user's PC. The Rust toolchain is required **only** for `build:desktop`.

**No secrets are exposed anywhere in this repository or in this document.**
---

## 21. Important Files

### Configuration
| File | Why it matters |
|---|---|
| `package.json` | Exact dependency versions and every script. The authoritative version record |
| `tsconfig.json` | `strict`, path aliases for shared/server/web |
| `biome.json` | Lint rules and format settings; the 61-warning baseline derives from it |
| `vite.config.ts` | Web root, aliases, proxy, `es2024` target for Mermaid 12 |
| `playwright.config.ts` | Server launch, `workers: 1`, `retries: 0`, 30 s timeout |
| `src-tauri/tauri.conf.json` | Desktop identity, dev URL, `csp: null` |
| `src-tauri/capabilities/*.json` | Least-privilege grants; `remote-loopback.json` is load-bearing for window controls |

### Shared
| File | Why it matters |
|---|---|
| `src/shared/constants/index.ts` | ~55 single-source constants. **Never restate a value elsewhere** (`AGENTS.md` �5) |
| `src/shared/schemas/` (10 files) | zod contracts and byte-bounded strings for every payload |

### Backend
| File | Why it matters |
|---|---|
| `src/server/app.ts` | Route registration, all four middleware layers, `/health`. **The security posture lives here** |
| `src/server/index.ts` | Process entry, browser launcher, fatal-error reporting |
| `src/server/bootstrap.ts` | **Bootstrap (startup sequence)**: running-copy check (read-only port probe), writable check, DB open/migrate/integrity, per-key settings read, port choice (busy port → clear `--port` message, never auto-picked), server start + health, then browser. Logs a named step for each. Takes `dataDir?` for tests |
| `src/server/config/index.ts` | Executable-relative paths, runtime resolution |
| `src/server/database/index.ts` | Connection, pragmas, `checkIntegrity`, bounded `fullSaveToMainFile`, `closeDatabase` |
| `src/server/shutdown-coordinator.ts` | **Graceful shutdown**: bounded stop, full save (log-and-continue), DB close, marker cleanup, logger close |
| `src/server/database/migrations.ts` | All 8 tables, 8 migrations, indexes, FTS5, `requiredMigrationNames()` |
| `src/server/repositories/page-repository.ts` | All page SQL. The five rowid tie-breaks live here |
| `src/server/services/page-service.ts` | Page business rules; `createPage` opens `BEGIN IMMEDIATE` |
| `src/server/utils/request-host.ts` | Host allowlist; cites CVE-2024-28224 and CERT/CC VU#652514 |
| `src/server/utils/request-origin.ts` | `isSameOrigin()` |
| `src/server/backup/` (4 files) | The current feature. See �17 |
| `src/server/routes/backup.ts` | Backup API; the only non-shutdown route requiring a token |

### Frontend
| File | Why it matters |
|---|---|
| `src/web/App.tsx` | Composition root, workspace state, global shortcuts, History API |
| `src/web/config/index.ts` | The `UI_TEXT` dictionary � every user-facing string |
| `src/web/features/rich-editor/schema.ts` | The block list. **Known architectural debt** |
| `src/web/features/rich-editor/document.ts` | Canonical Block JSON; `containUnknownBlocks` |
| `src/web/features/markdown/markdown-render.ts` | The micromark composition point; `createMarkdownOptions()` and the no-resolver default |
| `src/web/features/settings/settings-workspace.tsx` | The `Section` union and every settings panel |
| `src/web/features/workspace/workspace-session.ts` | Tab and editor restoration |

### Desktop
`src-tauri/src/main.rs` (window, chrome, sidecar lifecycle, navigation guard) � `src-tauri/src/sidecar.rs` (spawns the compiled server) � `src-tauri/src/geom.rs` (window geometry, excluded from backups)

### Tests
`tests/utils/dom-harness.ts` � one shared, never-closed JSDOM. **Read its header before writing any DOM test.** � `tests/browser/utils/toolbar.ts` � `tests/browser/utils/open-page.ts` � `test-results/.last-run.json` � the last Playwright outcome

### Documentation
`AGENTS.md` � **read first; it is binding** � `docs/SECURITY.md` � read �7, �8, �8.1 before touching the database or backup � `docs/adr/ADR-018-documented-vs-built.md` � **read this before trusting any document** � `docs/BACKUP_PLAN.md` � the current feature's design, with three known defects

### CI
`.github/workflows/build.yml` � the two gates that block a merge � `.github/workflows/docs-quality.yml` � `scripts/verify-docs.ts` � `.github/workflows/windows-desktop.yml` � the canonical Windows packaging workflow

---

## 22. Executive Summary

### RTWiki in one paragraph

RTWiki is an offline-first, single-user block-based wiki that runs entirely on one Windows PC with no accounts, no internet and no cloud. It is built on Bun, Hono and `bun:sqlite` with hand-written SQL and no ORM; a React 19 and Mantine 9 frontend with a BlockNote rich editor, a micromark Markdown pipeline, a calendar with recurrence and notifications, and image and document attachments stored as database BLOBs. A Tauri 2 shell wraps it for Windows. It is currently mid-implementation of backup and restore, the feature that protects everything else.

### Current architecture

A modular monolith in one Bun process. React state at the root drives workspaces, with no router and no state library. Requests flow through thin API clients to Hono routes, then services, then repositories, then SQLite in WAL mode. Four middleware layers sit in front of every route, the important two being a Host allowlist and an origin check on unsafe methods. All paths derive from the executable's directory. There is no authentication by design; the loopback bind plus those two checks are the security model. `src/shared/constants/index.ts` is the single source for every repeated value.

### Current feature set

Pages with hierarchy and drag-reorder; BlockNote rich editing with formula, diagram, mind-map and callout blocks; Markdown pages with GFM, maths, `:::columns` and Mermaid fences; diagram and mind-map pages; a calendar with weekly-or-one-off recurrence, reminders and notifications; image and document attachments; `LIKE`-based search with a quick finder; wiki links and backlinks; trash; tabs; light and dark themes; autosave; a settings workspace; spellcheck; keyboard shortcuts; a desktop shell; and backup and restore.

### Current development phase

Backup and restore, on `feat/backup-restore`, four commits ahead of `docs/security-claims` and unmerged. The tree is clean and all four gates pass. `main` is far behind at a formatting commit, so **this branch is not on any release path** � merging it is a decision someone must take deliberately.

### What is currently being worked on

Backup and restore. The mechanism is sound and the two subtlest defects � WAL sidecars and close-before-move � were caught and fixed. Two gaps remain: **nothing validates a backup after writing it**, and **the browser spec has never passed**, with three failures recorded on disk. The design document also contradicts itself and the code in three places, one of which is stated as measured fact in `AGENTS.md` and did not reproduce.

### What remains

Validate the written backup. Run and fix the browser spec. Reconcile the three documentation defects. Take the 500 MB measurement that decides whether the current spinner is adequate. Then the larger unplanned work: the full import pipeline, blocked on the block registry, and the ZIP dependency it needs. A narrower file-ingest foundation is already built.

### Major risks and unknowns

- **The project's documentation has a documented history of describing things that do not exist** � eight documents were found asserting an architecture that was never built, and `README.md` still names two uninstalled libraries. **Where a document and the code disagree, the code is right.** This is the single most important thing for a new agent to internalise.
- **Backup and restore is unproven in a browser.** The one feature whose failure destroys a user's only copy has never been exercised end to end.
- **Nothing validates a backup after writing it.** A corrupt backup would be discovered at restore time.
- **Test harness debt.** Two shared-global hazards � the shared JSDOM and the `mock.module` leak � are worked around rather than fixed and will keep costing time.
- **The block registry is unbuilt**, and the full import pipeline depends on it. The built file-ingest foundation does not depend on it. `AGENTS.md` �6 calls the current central list a rule violation.
- **Search will not scale** � `LIKE` over a 50-row window, with FTS5 provisioned and unused.
- **The desktop shell has never been run** on any machine a developer has used.
- **A scope contradiction in `ROADMAP.md`:** five approved slices each forbid adding tests, which `AGENTS.md` �11 requires. Only the owner can resolve it.
- **The security posture described in `AGENTS.md` �9 and the `ROADMAP.md` slices predate recent fixes** and neither has been reconciled.

### Information that could not be verified

- **Desktop behaviour of any kind.** No Rust toolchain; `build:desktop` has never run here.
- **The executed browser test count and pass rate.** 387 `test()` calls are declared across 40 specs, but no full Playwright run has been executed on this branch.
- **Backup performance at scale.** Every timing in this inspection came from a 6-page or 19-page database and is meaningless for a real wiki. **The 500 MB measurement has not been taken.**
- **The documented truncation behaviour.** `AGENTS.md` states 30% truncation throws and 60% returns rows. I measured 30%, 60% and 90% and **all three threw**. The claim did not reproduce; the code is correct either way.
- **Whether the FTS5 table is maintained correctly.** It has no triggers at all and is never queried, so nothing exercises it.
- **The intended relationship between `docs/security-claims`, `main` and `develop`.** `main` sits at a formatting commit while substantial work lives on a feature branch, and no document explains the intended integration path.
- **The calendar's browser-level behaviour.** There is no calendar spec, so the notifier and recurrence are covered by unit tests only.

---

*This document was produced by read-only inspection. No project file was modified, fixed or committed in its creation. Confidence labels: **VERIFIED** (read from code, config or tests) � **DOCUMENTED** (stated in project documentation) � **UNVERIFIED** (could not be confirmed).*