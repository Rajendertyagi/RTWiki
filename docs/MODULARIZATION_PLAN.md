# Modularization plan — splitting oversized Rust source and test files

| Field | Value |
|---|---|
| Status | Proposed; read-only analysis complete, no code changed |
| Repository / branch | `Rajendertyagi/RTWiki`, `feature/rust-backend-migration` |
| Measured at | commit `4c5226c7148d033a5c9eb441ce72f20d5ecb9296` (2026-12-17) |
| Scope | Structural file splits only, under `src-tauri/src/` and `src-tauri/tests/` |
| Target | [PLAN_RUST_BACKEND_MIGRATION.md](PLAN_RUST_BACKEND_MIGRATION.md) §2.2: focused files (~200–400 lines), large unit tests in sibling `tests.rs` files |
| Related | [POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md](POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md) (logic findings; a separate plan) |
| Behaviour change | None. Every split is move-only: no logic edits, no API changes |

This plan covers the Rust backend crate only. `src/web/` is untouched. The
audit's optimization findings (prepare_cached, Bytes end to end, panic
containment, rollback on `duplicate_page_core`, etc.) are deliberately **not**
part of this plan: they change logic and are tracked separately.

## Summary table

Every file over 400 lines (56 files) plus the one 300–400-line file that
splits cleanly (`http/middleware/limits.rs`, optional tier). "Proposed files"
counts the final files including the new `mod.rs` and `tests.rs`.

| File | Lines | Proposed files | Phase |
|---|---:|---:|---:|
| tests/pages_service.rs | 2550 | 13 | 4 |
| src/features/pages/service.rs | 2067 | 12 | 3 |
| src/features/pages/repo.rs | 2043 | 11 | 3 |
| src/features/pages/models.rs | 2034 | 10 | 3 |
| src/features/import/pipeline.rs | 2008 | 11 | 5 |
| tests/import_contract.rs | 1991 | 8 | 6 |
| src/features/pages/routes.rs | 1745 | 10 | 3 |
| tests/import_api.rs | 1603 | 7 | 6 |
| tests/pages_api.rs | 1510 | 7 | 4 |
| src/features/import/routes.rs | 1495 | 7 | 5 |
| src/lib.rs | 1361 | 8 | 1 |
| tests/backup_api.rs | 1350 | 6 | 9 |
| tests/pages_repo.rs | 1280 | 9 | 4 |
| src/features/schedule/routes.rs | 1227 | 8 | 7 |
| src/documents/detect.rs | 1208 | 5 | 5 |
| tests/diagram_api.rs | 1182 | 7 | 4 |
| src/http/static_assets.rs | 1161 | 6 | 2 |
| tests/attachments_api.rs | 1133 | 7 | 6 |
| src/features/settings/repo.rs | 1074 | 9 | 7 |
| src/features/pages/search.rs | 1038 | 5 | 3 |
| tests/db_phase2.rs | 980 | 4 | 9 |
| src/core/db/migrations.rs | 956 | 5 | 1 |
| tests/schedule_api.rs | 951 | 6 | 9 |
| tests/diagnostics_api.rs | 911 | 3 | 9 |
| tests/http_infra.rs | 898 | 8 | 9 |
| src/features/system/diagnostics.rs | 877 | 9 | 7 |
| src/features/pages/diagrams.rs | 860 | 5 | 3 |
| src/features/attachments/routes.rs | 845 | 7 | 5 |
| tests/backup_restore.rs | 803 | 5 | 9 |
| src/documents/trait_api.rs | 719 | 8 | 5 |
| tests/settings_api.rs | 718 | 8 | 9 |
| tests/contract_sweep.rs | 681 | 5 | 9 |
| src/shell/backend.rs | 667 | 7 | 8 |
| src/features/attachments/service.rs | 664 | 5 | 5 |
| tests/lifecycle.rs | 647 | 6 | 9 |
| src/spike.rs | 632 | 4 | 1 |
| tests/parser_adapter.rs | 617 | 6 | 6 |
| src/documents/anydoc.rs | 609 | 5 | 5 |
| src/features/backup/restore_service.rs | 578 | 6 | 8 |
| src/features/attachments/models.rs | 574 | 6 | 5 |
| src/shell/lifecycle.rs | 552 | 4 | 8 |
| src/core/logging.rs | 548 | 6 | 1 |
| src/documents/worker.rs | 536 | 5 | 5 |
| src/http/openapi.rs | 532 | 5 | 2 |
| src/documents/text_csv.rs | 531 | 5 | 5 |
| src/documents/pdf.rs | 525 | 2 | 5 |
| src/features/settings/routes.rs | 500 | 6 | 7 |
| src/sidecar.rs | 499 | 5 | 1 |
| src/features/import/models.rs | 491 | 6 | 5 |
| src/core/config.rs | 485 | 5 | 1 |
| src/features/schedule/repo.rs | 475 | 5 | 7 |
| tests/backup_interop.rs | 465 | 3 | 9 |
| src/features/backup/backup_service.rs | 458 | 5 | 8 |
| src/core/db/worker.rs | 439 | 3 | 1 |
| src/features/backup/schedule.rs | 410 | 4 | 8 |
| src/features/backup/models.rs | 406 | 5 | 8 |
| src/http/middleware/limits.rs | 341 | 4 | 2 (optional) |

## 1. Baseline and measurement method

### 1.1 File inventory

Counted with `[System.IO.File]::ReadAllLines(path).Count` over every `.rs`
file under `src-tauri/src/` and `src-tauri/tests/` (recursive), at
`4c5226c`. This counts every physical line including blanks and comments;
`wc -l` differs by at most one per file (trailing newline).

- 104 `.rs` files total: 78 under `src-tauri/src/`, 26 under `src-tauri/tests/`.
- 61,663 lines total.
- 56 files over 400 lines.
- 10 files between 300 and 400 lines.

The 300–400 group, reviewed and left alone (each is one cohesive
responsibility and already close to the target):

| File | Lines | Decision |
|---|---:|---|
| src/features/attachments/repo.rs | 396 | Keep; one repo file, no test module |
| src/features/backup/routes.rs | 388 | Keep; one router file |
| src/features/backup/validation.rs | 376 | Keep; one validation concern |
| tests/shell_backend.rs | 370 | Keep; one integration suite |
| tests/shutdown_api.rs | 349 | Keep; one integration suite |
| tests/spike_server.rs | 346 | Keep; one integration suite |
| src/shell/startup.rs | 342 | Keep; probe + decision are one concern |
| src/http/middleware/limits.rs | 341 | Optional split (JSON reader / content-length / tests), Phase 2 |
| src/features/schedule/service.rs | 326 | Keep; one service file |
| tests/openapi_parity.rs | 304 | Keep; one integration suite |

Entry points, for the record: `src-tauri/src/main.rs` is 21 lines (thin
Tauri entry) and `src-tauri/src/lib.rs` is 1,361 lines (split in Phase 1).
`src-tauri/tests/common/mod.rs` is 51 lines and is the shared test-helper
root every test target includes with `mod common;`.

### 1.2 Test baselines (recorded on 2026-12-17)

| Command | Result |
|---|---|
| `cargo test --locked` (in `src-tauri/`) | **534 passed, 1 ignored, 0 failed** |
| `bun test` (repo root) | **3165 pass, 0 fail** across 207 files |

The cargo number matches the figure quoted in the task prompt, but it is a
fresh measurement, not a copied one. The one ignored test is
`tests/alloc_probe.rs` (allocator probe, opt-in).

### 1.3 Per-suite cargo baseline

These counts are the acceptance numbers for every phase. Because test
splits keep the suite name (see §3.0), each count must stay identical after
its phase.

| Suite | Tests | Suite | Tests |
|---|---:|---|---:|
| lib (unit) | 206 | pages_api | 18 |
| attachments_api | 19 | pages_repo | 18 |
| backup_api | 33 | pages_service | 31 |
| backup_interop | 2 | parser_adapter | 13 |
| backup_restore | 9 | parser_worker | 6 |
| contract_sweep | 6 | schedule_api | 11 |
| db_phase2 | 14 | settings_api | 10 |
| db_spike | 1 | shell_backend | 7 |
| diagnostics_api | 19 | shutdown_api | 7 |
| diagram_api | 17 | spike_server | 8 |
| http_infra | 16 | alloc_probe | 0 (1 ignored) |
| import_api | 29 | | |
| import_contract | 18 | **total** | **534 passed, 1 ignored** |
| lifecycle | 13 | | |
| openapi_parity | 3 | | |

## 2. Non-goals and invariants

**Invariants (must hold after every phase):**

1. **Zero behaviour change.** Splits are move-only: code is moved verbatim
   into new files; only `mod`/`pub use` lines and file-path references
   (`#[path]`, `include_str!`) are added or adjusted. No statement is
   reordered, renamed or edited inside a moved block.
2. **No API or path change for callers.** Every `X.rs` becomes `X/mod.rs`
   plus submodules, and `X/mod.rs` re-exports exactly the names `X.rs`
   exported before (`pub`, `pub(crate)` and `pub(super)` visibility is
   preserved item by item). `crate::features::...::X` and
   `rtwiki_lib::...::X` paths used by tests and other modules keep
   resolving. A path changes only where explicitly stated (test
   `#[path = "../common/mod.rs"]`, `include_str!("../fixtures/...")`).
3. **No circular item dependencies between sibling modules.** Each split
   lists its layering; sibling modules depend only downward, and `mod.rs` is
   the re-export surface, not a logic hub. (Module declarations remain a
   tree; what this plan forbids is sibling modules importing each other in a
   cycle, so each module keeps one direction of dependency.)
4. **`src/web/` is never touched.** No frontend file, no shared TS type, no
   `src/shared/` change.
5. **`serde_json` `preserve_order` stays enabled**, and the hand-written
   iterative page-JSON parser in `features/pages/models.rs`
   (`parse_stored_json`, `parse_json_iterative`, `json_*`, `release_stored_json`)
   keeps identical semantics. It moves as one block to
   `models/stored_json.rs`; it is never rewritten, optimised or
   restructured during a split.
6. **No logic edits mixed into splits.** If a move reveals a bug, record it
   for the separate optimization plan; do not fix it in the split commit.
7. **Tests stay with their subject.** A file's `#[cfg(test)] mod tests`
   moves with it (to a sibling `tests.rs` when large); test count per suite
   never changes.
8. **Every phase ends green and committed as a checkpoint.** `cargo check
   --locked`, `cargo test --locked` (534/1/0) and `bun test` (3165/0) pass,
   then the phase is committed on the feature branch as a checkpoint commit
   (e.g. `refactor(rust): split pages models`). No phase is left
   half-applied in the working tree.
9. **Dirty working tree is preserved.** At measurement time the tree had a
   modified `docs/POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md` and two
   untracked `.tmp_phase*.txt` files. These are user changes and must not
   be discarded or committed by the split work.
10. **No new abstractions.** Splitting must not introduce traits, generics,
    helper functions or renamed items beyond what a move needs.

**Non-goals:**

- Performance or logic changes from the post-migration audit (separate plan).
- Frontend/TypeScript modularization (`src/web/`) — out of scope.
- Moving to a Cargo workspace or multiple crates.
- Changing test assertions, fixtures or serde shapes.
- Deleting the `spike` module or the Bun rollback path.

## 3. Split designs

### 3.0 Common rules for every design below

- **Source files:** `foo.rs` becomes `foo/mod.rs` plus `foo/<area>.rs`.
  `foo/mod.rs` keeps the module doc comment and contains only `mod`
  declarations, `pub use`/`pub(crate) use` re-exports and (where noted)
  one small item. Parent `mod.rs` files (`features/pages/mod.rs`,
  `http/middleware/mod.rs`, `core/mod.rs`, …) need no change because the
  names they re-export still resolve through the new `foo/mod.rs`.
- **Unit tests:** when a test module is moved out, `mod.rs` declares
  `#[cfg(test)] mod tests;` and `tests.rs` starts with `use super::*;`.
  Because `mod.rs` re-exports the module surface, `use super::*` still sees
  every item the inline tests saw.
- **Integration tests:** `tests/name.rs` becomes `tests/name/main.rs` plus
  `tests/name/<area>.rs`. Cargo auto-discovers `tests/*/main.rs` as a target
  named `name`, so `cargo test --test name` keeps working and the suite
  count is unchanged. Each test module is declared from `main.rs`
  (`mod area;`) and uses `use super::*;` or explicit imports. `main.rs`
  declares `#[path = "../common/mod.rs"] mod common;` (the path attribute
  is the only path change; `tests/common/` itself stays where it is).
  Fixture references change from `include_str!("fixtures/x.json")` to
  `include_str!("../fixtures/x.json")` when the file moves one level down.
  Fallback if the toolchain does not auto-discover: add explicit
  `[[test]] name = "name" path = "tests/name/main.rs"` entries to
  `src-tauri/Cargo.toml` (no behaviour change).
- **Shared test helpers:** the generic, suite-independent pieces move to
  `tests/common/`: the `Response` wrapper, `send`/`get`/`post_json`/
  `patch_json`/`delete`/`url`/`json_body`/`header_str`, the multipart
  builders (`Part`, `file_part`, `text_part`, `multipart_body`,
  `multipart_content_type`, `BOUNDARY`), and `REAL_PNG`/`corpus` where
  identical. Suite-specific fixtures (seeded DB state, per-suite `Fixture`)
  stay in each suite's `main.rs`. New generic helpers get
  `#[allow(dead_code)]` because every test binary compiles `common` and not
  every binary uses every helper (the existing `test_logger` already does
  this).

### Phase 1 — Shell root and core infrastructure (7 files, 36 final files)

#### `src/lib.rs` (1,361) -> 8 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/lib.rs` | crate docs; `mod` declarations for `core`, `documents`, `features`, `http`, `shell`, `desktop`, `geom`, `job`, `sidecar`, `spike`; `GLOBAL_ALLOCATOR`; `run()`; `mod tests` | 330 |
| `src/desktop/mod.rs` | docs; `mod` declarations; re-exports used by `lib.rs` | 40 |
| `src/desktop/logging.rs` | `SHELL_LOG_MAX_BYTES`, `SHELL_LOG_MAX_ROTATED_FILES`, `SHELL_LOG_FILENAME`, `ShellLogger`, `SHELL_LOGGER`, `shell_log_timestamp`, `rotate_shell_logs`, `impl log::Log for ShellLogger`, `init_shell_logger` | 130 |
| `src/desktop/state.rs` | `ClosePromptClaim`, `BackendEntry`, `BackendSlot` (+impl), `ShellState`, `shell_port`, `shell_backend_mode`, `backend_entry`, `take_child_from_state`, `set_quitting` | 160 |
| `src/desktop/window.rs` | `main_window`, `show_main`, `reveal_main_window`, `save_geometry`, `maybe_save_geometry`, `app_ready`, `close_dialog_ready`, `resolve_close_request`, `get_close_behavior` | 150 |
| `src/desktop/lifecycle.rs` | `CLOSE_REQUEST_EVENT`, `CLOSE_PROMPT_GRACE`, `BACKEND_ERROR_EVENT`, `BACKEND_CRASHED_EVENT`, `BACKEND_STOPPED_EVENT`, `BACKEND_STARTUP_QUIT_GRACE`, `report_error`, `try_shutdown_child`, `graceful_shutdown`, `quit_app`, `fatal` | 260 |
| `src/desktop/backend.rs` | `spawn_owned_server`, `watch_owned_server`, `start_server`, `start_embedded_backend`, `watch_embedded_shutdown`, `start_sidecar_server`, `wait_for_backend_ready`, `restart_server`, `restart_sidecar_server`, `navigate_and_reveal` | 280 |
| `src/desktop/tray.rs` | `autostart_enabled`, `build_tray_menu`, `toggle_autostart`, `on_menu` | 60 |

Path stability: `desktop` is a private crate-root module (`mod desktop;`);
only `run()` is public and stays in `lib.rs`. Layering: `logging` and
`state` are leaves; `window`, `backend`, `lifecycle` depend on them;
`tray` depends on `state`; `lib.rs` calls all of them.

#### `src/sidecar.rs` (499) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/sidecar/mod.rs` | docs; `mod settings; mod health; mod process;` `pub use` of every previous public item; `#[cfg(test)] mod tests;` | 40 |
| `src/sidecar/settings.rs` | `DEFAULT_PORT`, `SIDECAR_FILENAME`, `DATABASE_FILENAME`, `SETTINGS_KEY_SERVER_PORT`, `SETTINGS_KEY_CLOSE_BEHAVIOR`, `SETTINGS_KEY_WINDOW_GEOMETRY`, `SETTINGS_BUSY_TIMEOUT`, `CloseBehavior`, `database_path`, `read_setting`, `write_setting`, `configured_port`, `close_behavior` | 200 |
| `src/sidecar/health.rs` | `base_url`, `server_addr`, `FAST_POLL`, `SLOW_POLL`, `FAST_POLL_WINDOW`, `BOOT_TIMEOUT`, `IO_TIMEOUT`, `IO_TIMEOUT_FOR_TEST`, `HEALTH_CONNECT_TIMEOUT`, `http_exchange_with_timeout`, `http_exchange`, `status_ok`, `health_ok`, `adaptive_sleep`, `wait_for_healthy`, `boot_timeout` | 160 |
| `src/sidecar/process.rs` | `CREATE_NO_WINDOW`, `SHUTDOWN_TIMEOUT`, `spawn_sidecar`, `fetch_shutdown_token`, `shutdown_sidecar`, `open_in_browser` | 100 |
| `src/sidecar/tests.rs` | the current `mod tests` (line 307 to end), verbatim | 190 |

Path stability: `lib.rs` uses `sidecar::...`; `mod.rs` re-exports the same
names.

#### `src/spike.rs` (632) -> 4 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/spike/mod.rs` | docs; `mod server; mod routes; mod tools;` `pub use`; `SpikeError`, `Cli`, `SpikeState`, `SPIKE_PORT_ENV`, `SPIKE_DEFAULT_PORT`, `SPIKE_SLOW_DELAY_MS`, `SpikeFileAppender` | 110 |
| `src/spike/server.rs` | `resolve_port`, `bind_listener`, `serve_on`, `start`, `shutdown`, `resolve_web_dir` | 110 |
| `src/spike/routes.rs` | `HealthResponse`, `health`, `PingQuery`, `PingResponse`, `spike_ping`, `SpikePageQuery`, `SpikePageResponse`, `spike_get_page`, `CreateSpikePageRequest`, `CreateSpikePageResponse`, `spike_create_page`, `SpikeUploadForm`, `SpikeUploadResponse`, `spike_upload_attachment`, `spike_slow`, `build_router` | 260 |
| `src/spike/tools.rs` | `tool_group_for_path`, `fallback_tool_name`, `tools_from_spec`, `tools_from_spec_for_group`, `spike_tool_groups`, `AiToolsQuery` | 120 |

#### `src/core/config.rs` (485) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/core/config/mod.rs` | docs; `mod constants; mod paths; mod app_config;` `pub use` exactly the current re-export list; `#[cfg(test)] mod tests;` | 40 |
| `src/core/config/constants.rs` | `APP_NAME` through `CLIENT_DEBUG_MAX_EVENTS_PER_BATCH` (every constant currently at lines 27–225) | 200 |
| `src/core/config/paths.rs` | `COMPILED_EXE_BASENAMES`, `RuntimePaths` (+impl), `is_compiled_exe_basename`, `runtime_paths_for_exe_path`, `resolve_runtime_paths`, `find_project_root` | 100 |
| `src/core/config/app_config.rs` | `AppConfig`, `CreateConfigOverrides`, `create_config` | 45 |
| `src/core/config/tests.rs` | current `mod tests` (382 to end) | 105 |

Note: the constants file is a pure move; values are never edited.

#### `src/core/logging.rs` (548) -> 6 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/core/logging/mod.rs` | docs; `LogLevel`, `impl LogLevel`, `LogContext`, `Logger`, `SharedLogger`, `LoggerOptions`, `impl Default for LoggerOptions`, `create_logger`, `create_console_logger`, `mod format; mod rotating; mod loggers; mod redaction;`, `pub use`, `#[cfg(test)] mod tests;` | 110 |
| `src/core/logging/format.rs` | `timestamp_now`, `render_line`, `print_line`, `eprint_line` | 50 |
| `src/core/logging/rotating.rs` | `RotatingInner` (+impl), `RotatingJsonlSink` (+impl), `rotated_path_for` | 180 |
| `src/core/logging/loggers.rs` | `FileLogger` (+impls), `ConsoleLogger` (+impls) | 90 |
| `src/core/logging/redaction.rs` | `PathRedactionContext`, `user_profile_dir`, `normalize_prefix`, `sanitize_path_for_log`, `event_context` | 105 |
| `src/core/logging/tests.rs` | current `mod tests` (440 to end) | 110 |

#### `src/core/db/migrations.rs` (956) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/core/db/migrations/mod.rs` | docs; `mod registry; mod attachments; mod attachment_bytes; mod runner;` `pub use registry::required_migration_names; pub use runner::run_migrations;` | 50 |
| `src/core/db/migrations/registry.rs` | `required_set`, `required_add`, `clear_required`, `required_migration_names`, `apply_migration` | 130 |
| `src/core/db/migrations/attachments.rs` | `AttachmentColumn`, `attachment_columns`, `has_attachment_column`, `ensure_bytes_stored_column`, `is_expression_default`, `rebuild_attachments`, `ensure_stored_name_nullable`, `ensure_auto_vacuum`, `drop_stored_name` | 370 |
| `src/core/db/migrations/attachment_bytes.rs` | `migrate_attachment_bytes_to_blobs` | 165 |
| `src/core/db/migrations/runner.rs` | `run_migrations` (the 001–017 sequence, moved whole) | 330 |

Layering: `runner` -> `registry`, `attachments`, `attachment_bytes`;
`attachments` -> `registry`. No cycles. `run_migrations` is moved as one
function; its inline migration statements are not extracted into new
functions in this plan.

#### `src/core/db/worker.rs` (439) -> 3 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/core/db/worker/mod.rs` | docs; `DB_WORKER_QUEUE_CAPACITY`, `Job`, `WorkerSpec`, `CloseResult`, `DbWorker`; `mod handle; mod thread;` `pub use` | 90 |
| `src/core/db/worker/handle.rs` | `impl DbWorker` (submit, close, reopen, abandon_failed_start and helpers) | 230 |
| `src/core/db/worker/thread.rs` | `spawn_thread`, `join_bounded`, `impl Debug for DbWorker`, `impl Drop for DbWorker` | 130 |

Phase 1 verification (after all seven splits):

```
cd src-tauri
cargo check --locked                              # clean
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --lib                        # 206 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split shell root and core infrastructure`.

### Phase 2 — HTTP layer (2 files + 1 optional, 15 final files)

#### `src/http/static_assets.rs` (1,161) -> 6 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/http/static_assets/mod.rs` | docs; `mod serving; mod theme; mod theme_variables; mod theme_css;` `pub use serving::serve_static;` `#[cfg(test)] mod tests;` | 30 |
| `src/http/static_assets/serving.rs` | `content_type_for_ext`, `PREVIEW_NONCE_META_NAME`, `escape_html_attribute`, `inject_nonce_meta`, `percent_decode`, `hex_value`, `normalize_path`, `is_inside_root`, `bun_extension`, `html_response`, `serve_static` | 390 |
| `src/http/static_assets/theme.rs` | `ThemeBootstrap`, `ThemeDefinition`, `PrimaryShade`, `Accent`, `Canvas`, `is_hex_color`, `shade_index`, `reject_unknown_keys`, `required_string`, `parse_theme_definition` | 210 |
| `src/http/static_assets/theme_variables.rs` | `color_tuple`, `BUILTIN_GRAY`, `BUILTIN_DARK`, `BUILTIN_INDIGO`, `BUILTIN_BLUE`, `BUILTIN_CYAN`, `BUILTIN_TEAL`, `BUILTIN_VIOLET`, `builtin_tuple`, `tuple_at`, `tuple_at_static`, `SurfaceSet`, `resolve_theme_surfaces`, `resolve_with_tuples`, `resolve_primary_filled_hex` | 320 |
| `src/http/static_assets/theme_css.rs` | `scheme_variables`, `shared_variables`, `css_block`, `script_string`, `read_theme`, `build_theme_bootstrap` | 180 |
| `src/http/static_assets/tests.rs` | current `mod tests` (1069 to end) | 95 |

Layering: `serving` -> `theme_css` -> `theme_variables` -> `theme`.

#### `src/http/openapi.rs` (532) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/http/openapi/mod.rs` | docs; `mod spec; mod handlers; mod tools;` `pub use` exactly the current `http/mod.rs` re-export list; `#[cfg(test)] mod tests;` | 30 |
| `src/http/openapi/spec.rs` | `AI_SAFE_TAG`, `OPENAPI_TITLE`, `OPENAPI_VERSION`, `OPENAPI_DESCRIPTION`, `OPENAPI_SPEC_VERSION`, `ApiDoc`, `generate_spec` | 180 |
| `src/http/openapi/handlers.rs` | `health`, `openapi_json`, `ai_tools`, `HEALTH_ROUTE` | 150 |
| `src/http/openapi/tools.rs` | `derive_ai_tools`, `fallback_tool_name`, `tool_group_for_path` | 100 |
| `src/http/openapi/tests.rs` | current `mod tests` (379 to end) | 120 |

#### `src/http/middleware/limits.rs` (341) -> 4 files (optional tier)

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/http/middleware/limits/mod.rs` | docs; `JsonBodyResult`; `mod json; mod length;` `pub use json::{declares_json, read_json, read_json_with_limit}; pub use length::declared_content_length;` `#[cfg(test)] mod tests;` | 50 |
| `src/http/middleware/limits/json.rs` | `declares_json`, `read_json_with_limit`, `read_json`, `collect_body_limited` | 110 |
| `src/http/middleware/limits/length.rs` | `declared_content_length` | 30 |
| `src/http/middleware/limits/tests.rs` | current `mod tests` (176 to end) | 165 |

`http/middleware/mod.rs` needs no change (same re-export names).

Phase 2 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --lib                        # 206 passed
cargo test --locked --test http_infra            # 16 passed
cargo test --locked --test openapi_parity        # 3 passed
cargo test --locked --test spike_server          # 8 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split http static assets and openapi`.

### Phase 3 — Pages slice source (6 files, 53 final files)

This is the highest-risk phase: `models.rs` contains the hand-written
iterative JSON parser and `repo.rs`/`service.rs` are the core of the app.
Each file is split in its own commit and tested before the next.

#### `src/features/pages/models.rs` (2,034) -> 10 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/pages/models/mod.rs` | docs; `mod error; mod text; mod identity; mod recovery; mod records; mod inputs; mod stored_json; mod links;` `pub use`/`pub(crate) use` matching every current `pages/mod.rs` re-export and crate-internal path (`parse_stored_json`, `release_stored_json`, `last_utf16_units` stay `pub(crate)`); `#[cfg(test)] mod tests;` | 80 |
| `src/features/pages/models/error.rs` | `PageError`, `impl From<rusqlite::Error> for PageError`, `PageResult` | 110 |
| `src/features/pages/models/text.rs` | `utf16_len`, `js_trim`, `last_utf16_units`, `is_hex_ascii`, `is_uuid`, `is_schema_uuid` | 100 |
| `src/features/pages/models/identity.rs` | `PageType` (+impls), `is_page_type`, `NoteIcon` (+impl), `is_note_icon`, `NoteColor` (+impl), `is_note_color` | 260 |
| `src/features/pages/models/recovery.rs` | `OperationKind` (+impl), `OperationStatus` (+impl), `RecoveryActor` (+impl), `RevisionCaptureKind` (+impl) | 170 |
| `src/features/pages/models/records.rs` | `Page`, `ChildSnapshot`, `RevisionSnapshot`, `OperationRecord`, `PruneResult`, `SiblingRef`, `MovePageResult`, `BacklinkRef`, `PageListResult`, `ListPagesOptions` (+Default) | 160 |
| `src/features/pages/models/inputs.rs` | `validate_title`, `validate_optional_uuid`, `validate_version`, `CreatePageInput`, `UpdatePageInput`, `ConvertPageInput`, `PageMoveInput`, `BatchCreatePagesInput`, `BatchDeletePagesInput`, `BatchRestorePagesInput`, `validate_id_list`, `BatchMovePageInput`, `BatchMovePagesInput` (+impls) | 270 |
| `src/features/pages/models/stored_json.rs` | `parse_stored_json`, `JsonFrame`, `json_skip_ws`, `json_parse_hex4`, `json_parse_string`, `json_parse_number`, `json_attach`, `parse_json_iterative`, `release_stored_json` (moved verbatim, one block) | 370 |
| `src/features/pages/models/links.rs` | `RTWIKI_LINK_PREFIX`, `parse_internal_link_href`, `build_internal_link_href`, `extract_page_links`, `find_link_context` | 180 |
| `src/features/pages/models/tests.rs` | current `mod tests` (1719 to end) | 315 |

Layering: `error` -> `text` -> `identity`/`recovery` -> `records` ->
`inputs` -> `stored_json` -> `links`. `tests` depends on all.
**Invariant:** `stored_json.rs` is a pure move of bytes 1199–1570; the
parser is not touched (the audit's parser findings are separate work).

#### `src/features/pages/repo.rs` (2,043) -> 11 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/pages/repo/mod.rs` | docs; `mod common; mod revisions; mod links; mod structure; mod pages_crud; mod trash; mod restore; mod search; mod hierarchy;` re-exports matching every current `pub`/`pub(crate)` item; `#[cfg(test)] mod tests;` | 80 |
| `src/features/pages/repo/common.rs` | `PAGE_COLUMNS`, `REVISION_COLUMNS`, `OPERATION_COLUMNS`, `now_iso`, `run`, `with_immediate_tx`, `row_to_page`, `revision_row_to_snapshot`, `operation_row_to_record` | 90 |
| `src/features/pages/repo/revisions.rs` | `insert_revision_core`, `insert_operation_core`, `get_revision_core`, `get_revision`, `list_revisions_core`, `list_revisions`, `find_latest_pre_delete_revision_core`, `find_latest_pre_delete_revision`, `list_operations_core`, `list_operations` | 200 |
| `src/features/pages/repo/links.rs` | `list_outgoing_link_targets_core`, `list_outgoing_link_targets`, `replace_outgoing_links_core`, `copy_outgoing_links_core`, `list_backlinks_core`, `list_backlinks`, `list_outgoing_links_core`, `list_outgoing_links`, `count_backlinks_by_target_core`, `count_backlinks_by_target` | 180 |
| `src/features/pages/repo/structure.rs` | `get_structure_version_core`, `get_structure_version`, `prune_recovery_data_core`, `prune_recovery_data` | 120 |
| `src/features/pages/repo/pages_crud.rs` | `CreatePageCoreArgs`, `create_page_core`, `create_page`, `next_child_position_core`, `next_child_position`, `get_page_core`, `get_page`, `get_page_including_trashed`, `get_page_or_throw_core`, `get_page_or_throw`, `UpdatePageCoreFields`, `update_page_core`, `update_page`, `reindex_page_search_core`, `reindex_page_search`, `duplicate_page_core`, `duplicate_page` | 380 |
| `src/features/pages/repo/trash.rs` | `soft_delete_page_core`, `soft_delete_page`, `list_trashed_pages_core`, `list_trashed_pages` | 140 |
| `src/features/pages/repo/restore.rs` | `RestorePageCoreOptions`, `restore_page_core`, `restore_page`, `RestoreLivingPageCoreOptions`, `restore_living_page_core`, `permanently_delete_page_core`, `permanently_delete_page` | 390 |
| `src/features/pages/repo/search.rs` | `escape_like_term`, `list_pages_core`, `list_pages` | 90 |
| `src/features/pages/repo/hierarchy.rs` | `get_parent_id_core`, `get_parent_id`, `list_child_refs_core`, `list_child_refs`, `reindex_siblings`, `RestoreOverride`, `write_sibling_order`, `hierarchy_error`, `move_page_core`, `move_page` | 300 |
| `src/features/pages/repo/tests.rs` | current `mod tests` (1982 to end) | 60 |

#### `src/features/pages/service.rs` (2,067) -> 12 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/pages/service/mod.rs` | docs; `mod common; mod revision_log; mod attachments; mod content; mod validation; mod pages_crud; mod conversion; mod hierarchy; mod restore; mod queries; mod diagrams;` re-exports matching the current `pages/mod.rs` list; no tests module (the file has none) | 70 |
| `src/features/pages/service/common.rs` | `MS_PER_DAY`, `CONVERSION_LOSSY_WARNING`, `MAX_HTML_BYTES`, `resolve_actor`, `is_expired`, `page_validation` | 60 |
| `src/features/pages/service/revision_log.rs` | `capture_revision_core`, `log_operation_core` | 80 |
| `src/features/pages/service/attachments.rs` | `attachment_ids_in_content`, `attachment_text_for_content_core`, `page_ids_referencing_attachment_core`, `search_content_for_page_core`, `reindex_pages_referencing_attachment_core`, `reindex_pages_referencing_attachment` | 110 |
| `src/features/pages/service/content.rs` | `HtmlContent`, `parse_html_content`, `EMPTY_HTML_DOCUMENT`, `create_empty_html_content`, `serialize_html_content`, `CodeContent`, `parse_code_content`, `create_empty_code_content`, `serialize_code_content`, `FileContent`, `attachment_id_from_url`, `parse_file_content`, `RenderContent`, `parse_render_content`, `parse_render_value`, `create_empty_render_content`, `serialize_render_content`, `MARKDOWN_STARTER_SOURCE`, `serialize_markdown_content`, `create_starter_markdown_content`, `parse_markdown_page_content` | 320 |
| `src/features/pages/service/validation.rs` | `zod_received`, `expected_string`, `expected_bool`, `reject_unknown_keys`, `expected_object`, `expected_literal`, `resolve_created_content`, `validate_replacement_content`, `is_visual_page_type` | 150 |
| `src/features/pages/service/pages_crud.rs` | `create_page_core`, `create_page`, `create_pages_batch`, `get_page`, `get_page_or_throw`, `page_exists_including_trashed`, `update_page` | 230 |
| `src/features/pages/service/conversion.rs` | `can_convert_page`, `escape_html_text`, `BuiltConversion`, `living_attachment_original_name`, `build_converted_content`, `validate_converted_content`, `ConversionInfo`, `ConvertPageResult`, `convert_page` | 280 |
| `src/features/pages/service/hierarchy.rs` | `duplicate_page`, `move_page`, `move_pages`, `soft_delete_page`, `living_depth`, `soft_delete_pages` | 240 |
| `src/features/pages/service/restore.rs` | `RestorePageInput`, `restore_trashed_page_core`, `restore_page`, `stored_parent_and_deleted`, `restore_pages` | 330 |
| `src/features/pages/service/queries.rs` | `BacklinkEntry`, `list_backlinks`, `list_outgoing_links`, `list_pages`, `list_trashed_pages`, `permanently_delete_page`, `list_page_revisions`, `latest_pre_delete_revision_id`, `list_recovery_operations`, `prune_recovery_data` | 150 |
| `src/features/pages/service/diagrams.rs` | `edit_diagram_source` | 40 |

#### `src/features/pages/routes.rs` (1,745) -> 10 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/pages/routes/mod.rs` | docs; `mod schemas; mod query; mod validation; mod handlers_pages; mod handlers_batch; mod handlers_diagrams; mod handlers_recovery; mod router;` `pub use router::{pages_router, recovery_router};` `#[cfg(test)] mod tests;` | 40 |
| `src/features/pages/routes/schemas.rs` | `MAX_SEARCH_QUERY_LENGTH`, `DEFAULT_PAGE_LIMIT`, `MIN_PAGE_LIMIT`, `MAX_PAGE_LIMIT`, `MIN_PAGE_OFFSET`, `MAX_OPERATIONS_RETURNED`, `VERSION_REQUIRED_MESSAGE`, `UUID_PATTERN`, `MAX_SAFE_INTEGER`, `schema_from`, `uuid_schema`, `nullable_uuid_schema`, `icon_schema`, `color_schema`, `page_type_schema`, `create_page_schema`, `int_schema`, `CreatePageBody`, `BatchCreateBody`, `id_list_body`, `BatchDeleteBody`, `BatchRestoreBody`, `BatchMoveBody`, `UpdatePageBody`, `ConvertPageBody`, `PageMoveBody`, `UpdateDiagramSourceBody` (+utoipa impls) | 230 |
| `src/features/pages/routes/query.rs` | `percent_decode`, `query_first`, `js_number`, `is_integer` (private copies; consolidation into `http/query.rs` is an audit item, not this plan) | 90 |
| `src/features/pages/routes/validation.rs` | `received`, `expected_string`, `body_object`, `check_title`, `enum_error`, `page_type_value`, `icon_value`, `color_value`, `uuid_string`, `opt_nullable_uuid`, `opt_uuid`, `opt_bool`, `json_int`, `int_field`, `array_field`, `parse_create_page`, `parse_update_page`, `parse_convert_page`, `parse_move_fields`, `parse_id_list`, `parse_update_diagram_source`, `validation_error`, `read_page_body` | 250 |
| `src/features/pages/routes/handlers_pages.rs` | `list_pages`, `create_page`, `get_page`, `update_page`, `delete_page`, `convert_page`, `move_page`, `duplicate_page`, `restore_page`, `list_trash` | 290 |
| `src/features/pages/routes/handlers_batch.rs` | `create_pages_batch`, `batch_delete`, `batch_move`, `batch_restore` | 140 |
| `src/features/pages/routes/handlers_diagrams.rs` | `diagram_entry_json`, `list_diagrams`, `get_diagram`, `update_diagram` | 180 |
| `src/features/pages/routes/handlers_recovery.rs` | `backlink_entries`, `list_backlinks`, `list_links`, `list_revisions`, `restore_revision`, `permanent_delete`, `list_operations` | 180 |
| `src/features/pages/routes/router.rs` | `method_not_found`, `pages_router`, `recovery_router` | 70 |
| `src/features/pages/routes/tests.rs` | current `mod tests` (1604 to end) | 140 |

#### `src/features/pages/search.rs` (1,038) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/pages/search/mod.rs` | docs; `mod html; mod rich; mod compose;` re-exports matching `pages/mod.rs` (`extract_searchable_html`, `extract_searchable_rich`, `extract_searchable_content`, `compose_searchable_content`, `SEARCH_EXTRACTION_MAX_CHARS`, `SEARCH_INDEX_MAX_CHARS`, `SEARCH_MAX_BLOCK_DEPTH`); `#[cfg(test)] mod tests;` | 50 |
| `src/features/pages/search/html.rs` | `SEARCH_EXTRACTION_MAX_CHARS`, `SEARCH_INDEX_MAX_CHARS`, `SEARCH_MAX_BLOCK_DEPTH`, `SOURCE_SEPARATOR`, `slice_utf16_units`, `collapse_js_whitespace`, `read_string_field`, `is_ascii_punctuation`, `find_inline_comment_spans`, `strip_markdown_inline_comments`, `EXCLUDED_ELEMENTS`, `collect_html_text`, `extract_searchable_html` | 250 |
| `src/features/pages/search/rich.rs` | `beyond_depth_cap`, `collect_inline`, `PROSE_PROP_NAMES`, `collect_own_block_text`, `collect_child_blocks`, `collect_block_text`, `extract_searchable_rich`, `extract_searchable_content` | 290 |
| `src/features/pages/search/compose.rs` | `compose_searchable_content` | 40 |
| `src/features/pages/search/tests.rs` | current `mod tests` (648 to end) | 390 |

#### `src/features/pages/diagrams.rs` (860) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/pages/diagrams/mod.rs` | docs; `mod visual_page; mod validation; mod extraction; mod edit;` re-exports matching `pages/mod.rs` (`extract_diagrams`, `parse_diagram_index`, `update_diagram_source`, `DiagramEntry`, `VisualPageDiagramLanguage`, `MAX_RICH_BLOCK_DEPTH`, `MAX_SAFE_INTEGER`, `MAX_VISUAL_PAGE_BLOCKS`, `DIAGRAM_STARTER_SOURCE`); `#[cfg(test)] mod tests;` | 60 |
| `src/features/pages/diagrams/visual_page.rs` | `MAX_VISUAL_PAGE_BLOCKS`, `MAX_SAFE_INTEGER`, `DIAGRAM_STARTER_SOURCE`, `LEGACY_SINGLE_BLOCK_ID`, `VisualPageDiagramLanguage` (+impl), `normalize_language`, `VisualPageBlock`, `NormalisedVisualPage`, `json_number_eq`, `visual_string_len_ok`, `parse_visual_block`, `is_stored_visual_type`, `parse_visual_page_content`, `parse_visual_page_value`, `serialize_visual_page_blocks`, `create_starter_visual_content`, `first_utf16_units` | 300 |
| `src/features/pages/diagrams/validation.rs` | `MAX_RICH_BLOCK_DEPTH`, `depth_fail`, `validate_inline_content`, `validate_table_content`, `validate_block`, `validate_rich_document`, `parse_rich_content` | 200 |
| `src/features/pages/diagrams/extraction.rs` | `DiagramEntry`, `DIAGRAM_BLOCK_TYPES`, `plain_content_to_string`, `to_entry`, `walk_diagram_blocks`, `extract_diagrams` | 250 |
| `src/features/pages/diagrams/edit.rs` | `parse_diagram_index`, `update_diagram_source` | 100 |

Phase 3 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --lib                        # 206 passed
cargo test --locked --test pages_api             # 18 passed
cargo test --locked --test pages_repo            # 18 passed
cargo test --locked --test pages_service         # 31 passed
cargo test --locked --test diagram_api           # 17 passed
cargo test --locked --test contract_sweep        # 6 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint (one commit per file is acceptable): `refactor(rust):
split pages slice source`.

### Phase 4 — Pages slice tests (4 files, 36 final files)

All four become `tests/<name>/main.rs` folders; suite names and counts do
not change. Generic HTTP/multipart helpers move to `tests/common/` as
described in §3.0.

#### `tests/pages_repo.rs` (1,280) -> 9 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~135) | `mod` decls; `#[path = "../common/mod.rs"] mod common;`; shared helpers `pid`, `rich_doc`, `start_worker`, `shutdown`, `submit_page`, `create`, `search_row`, `exec_sql`, `count_sql`, `titles` |
| `crud.rs` (~200) | `create_get_list_round_trip_exact_fields`, `living_only_filtering_after_soft_delete`, `ordering_updated_at_and_child_position`, `next_child_position_living_only` |
| `versioning.rs` (~210) | `version_cas_succeeds_conflicts_and_noops`, `structure_version_only_on_parent_or_position_change`, `transaction_rollback_leaves_no_partial_rows` |
| `search.rs` (~210) | `search_index_sync_upsert_delete_reindex`, `like_search_literals_case_limits_and_flags`, `search_extraction_end_to_end` |
| `links.rs` (~140) | `links_backlinks_counts_and_duplicate_rules`, `template_snippet_flags_and_identity` |
| `hierarchy.rs` (~50) | `hierarchy_move_rules_and_clamping` |
| `trash.rs` (~300) | `soft_delete_promotion_and_revision_restore`, `permanent_delete_purges_and_logs`, `restore_living_page_core_undo` |
| `recovery.rs` (~85) | `prune_retention_pass` |
| `validation.rs` (~20) | `dto_validation_gates` |

#### `tests/pages_service.rs` (2,550) -> 13 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~160) | `mod` decls; `#[path]` common; `MIGRATION_LOCK`; `pid`, `rich_doc`, `rich_link_doc`, `create_input`, `update_input`, `start_worker`, `shutdown`, `search_row`, `exec_sql`, `count_sql`, `seed_attachment`, `titles` |
| `crud.rs` (~185) | `create_update_revision_and_operation_chain`, `cas_conflict_update_and_diagram_edit_leave_no_writes` |
| `hierarchy.rs` (~60) | `hierarchy_rejections` |
| `batch.rs` (~260) | `batch_create_order_positions_and_rollback`, `batch_move_semantics`, `batch_trash_deepest_first`, `batch_restore_shallowest_first_and_skips`, `batch_restore_410_rolls_back` |
| `restore.rs` (~330) | `single_restore_expired_and_living_undo`, `template_create_copies_and_refuses`, `soft_delete_promotion_and_restore_service`, `legacy_trash_restore_service`, `restore_identity_overwrite_rule` |
| `restore_edges.rs` (~150) | `batch_restore_child_whose_parent_stays_trashed_restores_to_root`, `batch_restore_aged_snapshot_falls_back_to_legacy_not_410` |
| `conversion.rs` (~210) | `conversion_pairs_and_transforms`, `per_type_validation_and_starters` |
| `queries.rs` (~150) | `list_backlink_counts_and_snippets`, `search_composition_with_attachment_text`, `prune_retention_service_pass`, `count_backlinks_by_target_over_500_ids_chunks_correctly` |
| `diagrams.rs` (~340) | `diagram_extraction_pure_cases`, `diagram_index_parsing`, `diagram_edit_service_composition` |
| `diagram_update.rs` (~145) | `diagram_update_pure_cases` |
| `attachments.rs` (~200) | `rich_attachment_doc`, `trash_attachment`, `search_total`, `trashed_attachment_text_not_resurrected_on_restore_or_undo`, `depth65_diagram_read_omits_edit_is_malformed` |
| `identity.rs` (~60) | `update_icon_color_null_clears_omitted_leaves_value_sets` |
| `golden.rs` (~180) | `duplicate_service_end_to_end`, `move_to_current_position_is_idempotent`, `golden_bun_page_responses_match` |

#### `tests/pages_api.rs` (1,510) -> 7 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~170) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `VERSION_REQUIRED`, `CONFLICT_MESSAGE`, `PAGINATION_MESSAGE`; `Fixture`, `make_fixture`, `Response`, `send`, `url`, `get`, `post_json`, `patch_json`, `delete`, `json_body`, `header_str`, `rich_doc`, `create_ok`, `seed_setting` |
| `crud.rs` (~350) | `create_get_list_search_and_filters`, `list_query_validation`, `create_validation_messages`, `update_cas_and_validation` |
| `batch.rs` (~360) | `duplicate_and_single_delete`, `move_single_and_batch`, `max_uuid_parent_is_not_a_validation_error`, `batch_create_atomic` |
| `trash.rs` (~260) | `make_chain`, `batch_trash_deepest_first_and_restore`, `single_restore_and_permanent_delete`, `single_trash_restore_corrupt_snapshot_is_generic_500` |
| `recovery.rs` (~310) | `revisions_list_undo_and_expiry`, `conversion_pairs_and_refusals`, `backlinks_links_and_recovery_operations` |
| `errors.rs` (~115) | `unknown_subpaths_and_methods_are_json_not_found`, `body_reader_refusals_at_the_route` |
| `openapi.rs` (~160) | `PAGES_OPENAPI_FIXTURE`, `PAGES_TOOLS_FIXTURE`, `DEFERRED_TOOL_NAMES`, `openapi_pages_paths_match_phase0_capture`, `ai_manifest_pages_group_matches_phase0_capture` |

#### `tests/diagram_api.rs` (1,182) -> 7 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~265) | `mod` decls; `#[path]` common; constants; `Fixture`, `make_fixture`, `Response`, `send`, `url`, `get`, `post_json`, `patch_json`, `delete`, `json_body`, `header_str`, `create_ok`, `get_page_ok`, `set_content`, `seed_setting`, `rich`, `rich_diagram_blocks`, `rich_page_with_diagrams`, `nested_diagram`, `patch_diagram_path` |
| `read.rs` (~250) | `list_and_read_rich_diagrams`, `list_diagram_page_blocks`, `empty_and_non_diagram_pages`, `malformed_stored_content_answers_422` |
| `index.rs` (~90) | `missing_and_trashed_page_answer_404_before_index`, `index_parsing_and_out_of_range` |
| `patch.rs` (~250) | `patch_rich_diagram_preserves_form_and_props`, `patch_diagram_page_v2_and_v1_rewrite`, `patch_stale_version_answers_409_and_changes_nothing` |
| `patch_errors.rs (~190)` | `patch_body_validation_messages`, `patch_precedence_body_guard_and_validator_before_handler`, `patch_not_found_cases` |
| `caps.rs` (~180) | `count_and_depth_caps_on_read_and_edit`, `oversized_stored_source_reads_truncated`, `title_length_counts_code_points_end_to_end` |
| `manifest.rs` (~90) | `PAGES_TOOLS_FIXTURE`, `manifest_includes_diagram_tools_and_excludes_attachments`, `attachments_route_mounted_since_phase_5` |

Phase 4 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --test pages_repo            # 18 passed
cargo test --locked --test pages_service         # 31 passed
cargo test --locked --test pages_api             # 18 passed
cargo test --locked --test diagram_api           # 17 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split pages integration tests`.

### Phase 5 — Documents, import and attachments source (12 files, 72 final files)

#### `src/documents/detect.rs` (1,208) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/documents/detect/mod.rs` | docs; `mod magic; mod zip; mod zip_detect; mod cfb;` `pub use` (`DetectedDocument`, `detect_document`, `looks_like_text`, `decode_text`, `scan_zip_central_directory`, `ZipEntryInfo`, `read_cfb_stream_names`); `detect_document` | 100 |
| `src/documents/detect/magic.rs` | `looks_like_zip`, `looks_like_pdf`, `looks_like_rtf`, `CFB_SIGNATURE`, `is_cfb`, `looks_like_text`, `decode_text`, `decode_utf16` + their tests | 200 |
| `src/documents/detect/zip.rs` | `EOCD_SIGNATURE`, `ZIP64_EOCD_SIGNATURE`, `ZIP64_LOCATOR_SIGNATURE`, `CENTRAL_DIRECTORY_SIGNATURE`, `LOCAL_HEADER_SIGNATURE`, `MIMETYPE_READ_CAP`, `CONTENT_TYPES_READ_CAP`, `u16le`, `u32le`, `u64le`, `scan_zip_central_directory`, `read_zip_entry_bounded` + zip-entry tests | 380 |
| `src/documents/detect/zip_detect.rs` | `detect_zip`, `ooxml_format_from_content_types` + tests | 300 |
| `src/documents/detect/cfb.rs` | `CFB_ENDOFCHAIN`, `CFB_FREESECT`, `CFB_HEADER_BYTES`, `CFB_DIRECTORY_ENTRY_BYTES`, `CFB_MAX_DIRECTORY_ENTRIES`, `CFB_NAME_FIELD_BYTES`, `CFB_ENTRY_TYPE_STREAM`, `CFB_ENTRY_TYPE_EMPTY`, `read_cfb_stream_names`, `classify_cfb` + tests | 350 |

#### `src/documents/trait_api.rs` (719) -> 8 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/documents/trait_api/mod.rs` | docs; `mod format; mod limits; mod types; mod error; mod parser; mod text;` `pub use` (all current names); `#[cfg(test)] mod tests;` | 40 |
| `src/documents/trait_api/format.rs` | `DocumentFormat` (+impl), `normalise_mime_type` | 230 |
| `src/documents/trait_api/limits.rs` | `ParseLimits` (+Default) | 40 |
| `src/documents/trait_api/types.rs` | `DocumentMetadata`, `serialize_bytes_base64`, `deserialize_bytes_base64`, `ExtractedImage`, `ExtractionWarning` (+impl), `ExtractedDocument`, `RefusalDetail` (+impl) | 200 |
| `src/documents/trait_api/error.rs` | `DocumentParseError` (+impl) | 80 |
| `src/documents/trait_api/parser.rs` | `DocumentParser`, `parse_document` | 70 |
| `src/documents/trait_api/text.rs` | `utf16_len`, `is_js_whitespace`, `flatten_search_text` | 75 |
| `src/documents/trait_api/tests.rs` | current `mod tests` (647 to end) | 75 |

#### `src/documents/worker.rs` (536) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/documents/worker/mod.rs` | docs; `WORKER_FLAG`, `DEFAULT_PARSER_WORKER_CONCURRENCY`, `SLOW_TEST_PARSER_ID`, `SLOW_TEST_ENV`; `mod wire; mod process; mod pool;` `pub use` (`run_worker`, `WorkerReport`, `ParserWorkerPool`); `#[cfg(test)] mod tests;` | 60 |
| `src/documents/worker/wire.rs` | `MAX_HEADER_BYTES`, `MAX_RESPONSE_BYTES`, `WorkerRequest`, `WorkerResponse`, `WireError`, `error_to_wire`, `error_from_wire` | 120 |
| `src/documents/worker/process.rs` | `EXIT_GRACE`, `run_worker`, `run_worker_inner`, `dispatch`, `write_response` | 130 |
| `src/documents/worker/pool.rs` | `WorkerReport`, `CountingSemaphore`, `Permit`, `InFlight`, `ParserWorkerPool` (+impl), `reap` | 300 |
| `src/documents/worker/tests.rs` | current `mod tests` (507 to end) | 30 |

#### `src/documents/anydoc.rs` (609) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/documents/anydoc/mod.rs` | docs; `ACCEPTED_IMAGE_MIMES`; `mod parser; mod facts; mod markdown;` `pub use parser::AnydocParser;` `#[cfg(test)] mod tests;` | 50 |
| `src/documents/anydoc/parser.rs` | `AnydocParser`, `anydoc_format`, `map_error`, `impl DocumentParser for AnydocParser` | 200 |
| `src/documents/anydoc/facts.rs` | `WalkFacts`, `collect_inline_facts`, `alt_text_for`, `collect_block_facts` | 100 |
| `src/documents/anydoc/markdown.rs` | `is_uri_scheme`, `sanitize_markdown_target`, `sanitize_markdown_links`, `closes_image_label`, `plain_text_blocks` | 190 |
| `src/documents/anydoc/tests.rs` | current `mod tests` (458 to end) | 150 |

#### `src/documents/pdf.rs` (525) -> 2 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/documents/pdf/mod.rs` | docs; `PdfParser`, `is_content_loss`, `pdf_warnings`, `all_pages_failed`, `map_error`, `impl DocumentParser for PdfParser`; `#[cfg(test)] mod tests;` | 265 |
| `src/documents/pdf/tests.rs` | current `mod tests` (267 to end) | 260 |

`documents/mod.rs` (`all_parsers`) keeps `pdf::PdfParser`.

#### `src/documents/text_csv.rs` (531) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/documents/text_csv/mod.rs` | docs; `mod text; mod latex; mod csv;` `pub use text::{TextCsvParser, TexParser};` `pub use csv::csv_to_markdown;` `#[cfg(test)] mod tests;` | 40 |
| `src/documents/text_csv/text.rs` | `TextCsvParser` (+impl), `TexParser` (+impl) | 120 |
| `src/documents/text_csv/latex.rs` | `document_body`, `TEX_DROP_ARG_COMMANDS`, `TEX_MAX_DEPTH`, `latex_to_text`, `latex_process`, `capture_group` | 140 |
| `src/documents/text_csv/csv.rs` | `csv_to_markdown`, `parse_csv`, `escape_cell` | 140 |
| `src/documents/text_csv/tests.rs` | current `mod tests` (398 to end) | 135 |

#### `src/features/import/pipeline.rs` (2,008) -> 11 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/import/pipeline/mod.rs` | docs; `mod formats; mod csv; mod bytes; mod images; mod detect; mod content; mod prepare; mod commit; mod file_notes;` re-exports matching every current consumer path in `routes.rs`/`attachments`; `#[cfg(test)] mod tests;` | 70 |
| `src/features/import/pipeline/formats.rs` | `extension_of`, `extension_alias`, `accepted_format_for_extension`, `SOURCE_CODE_LANGUAGES`, `source_code_language_for`, `TEXT_HINT_EXTENSIONS`, `hinted_text_type_for`, `has_extension_mismatch`, `ImportRoute`, `route_import` | 130 |
| `src/features/import/pipeline/csv.rs` | `parse_csv`, `escape_cell`, `csv_to_markdown` | 140 |
| `src/features/import/pipeline/bytes.rs` | `slice_utf16_units`, `checksum_of`, `sha256` | 120 |
| `src/features/import/pipeline/images.rs` | `SVG_SNIFF_BYTES`, `looks_like_svg`, `u16be`, `u16le`, `u32be`, `u32le`, `PNG_SIGNATURE`, `png_valid`, `png_dimensions`, `gif_valid`, `gif_dimensions`, `jpeg_valid`, `jpeg_dimensions`, `webp_valid`, `webp_dimensions`, `avif_valid`, `iso_bmff_dimensions`, `bmp_valid`, `bmp_dimensions`, `detect_image_format`, `read_dimensions`, `pixel_count`, `iso_ftyp_mime`, `detect_media_format` | 360 |
| `src/features/import/pipeline/detect.rs` | `parser_id_for`, `extract_through_worker`, `from_detect_failure`, `extract_failure`, `detect_upload` | 180 |
| `src/features/import/pipeline/content.rs` | `CONVERSION_FAILED_MESSAGE`, `conversion_failed`, `document_to_markdown`, `effective_reported_type`, `imported_note_title`, `json_object`, `serialize_markdown_content`, `serialize_file_content`, `serialize_code_content`, `serialize_html_content_import` | 130 |
| `src/features/import/pipeline/prepare.rs` | `prepare_import`, `format_thousands`, `normalise_original_name` | 300 |
| `src/features/import/pipeline/commit.rs` | `CommitError`, `map_commit_page_error`, `append_attachment_reference`, `commit_prepared_import_core`, `page_error_from_attachment`, `with_commit_tx`, `commit_prepared_import`, `commit_prepared_imports` | 260 |
| `src/features/import/pipeline/file_notes.rs` | `FileNoteRevisionInput`, `replace_file_note_attachment`, `ingest_file` | 120 |
| `src/features/import/pipeline/tests.rs` | current `mod tests` (1893 to end) | 120 |

Layering: `formats`/`csv`/`bytes`/`images` are leaves; `detect` -> `images`,
`csv`, `formats`; `content` -> `bytes`; `prepare` -> all of the above;
`commit` -> `prepare`; `file_notes` -> `commit`.

#### `src/features/import/routes.rs` (1,495) -> 7 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/import/routes/mod.rs` | docs; `mod multipart; mod fields; mod response; mod handlers_import; mod handlers_revision; mod router;` `pub use multipart::read_multipart_with_limit; pub use router::import_router;` | 40 |
| `src/features/import/routes/multipart.rs` | `MultipartFile`, `MultipartValue`, `MultipartForm` (+impl), `MultipartReadError`, `MultipartPolicy`, `parse_int_js`, `read_multipart_with_limit` | 250 |
| `src/features/import/routes/fields.rs` | `ImportFields`, `icon_enum_error`, `color_enum_error`, `page_type_enum_error`, `FieldValuePolicy`, `field_text`, `validate_import_fields`, `ImportItemFields`, `parse_items`, `expected_json_string`, `expected_json_int`, `ResolvedImportOptions`, `resolve_options`, `DEFAULT_SOURCE_TEXT`, `parse_source` | 260 |
| `src/features/import/routes/response.rs` | `attachment_json`, `provenance_json`, `page_json`, `warnings_json`, `failure_response`, `deps_for`, `ingest_input`, `ImportMultipartForm` (+utoipa impls) | 140 |
| `src/features/import/routes/handlers_import.rs` | `import_file`, `preview_page_json`, `preview_import`, `discard_preview`, `confirm_import`, `parse_confirm_item` | 330 |
| `src/features/import/routes/handlers_revision.rs` | `FileNoteRevisionFields`, `validate_revision_fields`, `file_note_revision` | 200 |
| `src/features/import/routes/router.rs` | `method_not_found`, `import_router` | 60 |

#### `src/features/import/models.rs` (491) -> 6 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/import/models/mod.rs` | docs; `mod intent; mod formats; mod upload; mod prepared;` re-exports matching current consumers; `#[cfg(test)] mod tests;` | 60 |
| `src/features/import/models/intent.rs` | `ImportIntent` (+impl), `IngestRejectionReason` (+impl), `IngestFailure` (+impl), `IngestWarning` (+impl) | 130 |
| `src/features/import/models/formats.rs` | `AcceptedImageFormat`, `ACCEPTED_IMAGE_FORMATS`, `accepted_image_format_for`, `AcceptedMediaFormat`, `ACCEPTED_MEDIA_FORMATS`, `accepted_media_format_for` | 80 |
| `src/features/import/models/upload.rs` | `UploadKind`, `DetectedUpload` (+impl) | 90 |
| `src/features/import/models/prepared.rs` | `IngestFileInput` (+impl), `AttachToPage`, `PreparedAttachment`, `PreparedImage`, `PreparedPage`, `PreparedProvenance`, `PreparedImport`, `PrepareResult`, `CommittedImport`, `IngestDependencies` (+impl), `DEFAULT_IMPORTED_PAGE_TITLE`, `IMPORT_SOURCE_FILE` | 180 |
| `src/features/import/models/tests.rs` | current `mod tests` (473 to end) | 30 |

#### `src/features/attachments/routes.rs` (845) -> 7 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/attachments/routes/mod.rs` | docs; `mod helpers; mod read; mod upload; mod markdown; mod trash; mod router;` `pub use router::attachments_router;` | 40 |
| `src/features/attachments/routes/helpers.rs` | `DEFAULT_ATTACHMENT_LIMIT`, `MIN_ATTACHMENT_LIMIT`, `MAX_ATTACHMENT_LIMIT`, `MIN_ATTACHMENT_OFFSET`, `method_not_found`, `not_found`, `percent_decode`, `query_first`, `js_number`, `is_integer` | 130 |
| `src/features/attachments/routes/read.rs` | `list_attachments`, `serve_bytes`, `download_attachment`, `get_attachment_text` | 160 |
| `src/features/attachments/routes/upload.rs` | `AttachmentMultipartForm` (+utoipa impls), `reject_ingest`, `upload_attachment` | 180 |
| `src/features/attachments/routes/markdown.rs` | `get_attachment_markdown` | 190 |
| `src/features/attachments/routes/trash.rs` | `list_page_attachments`, `list_trash`, `view_attachment`, `soft_delete_attachment`, `restore_attachment`, `permanent_delete_attachment` | 130 |
| `src/features/attachments/routes/router.rs` | `attachments_router` | 40 |

#### `src/features/attachments/service.rs` (664) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/attachments/service/mod.rs` | docs; `mod common; mod reads; mod trash; mod retention;` re-exports matching `attachments/mod.rs`; | 60 |
| `src/features/attachments/service/common.rs` | `LOCAL_CLIENT_ACTOR`, `SYSTEM_ACTOR`, `impl From<PageError>`, `log_attachment_operation_core`, `to_response_value` | 70 |
| `src/features/attachments/service/reads.rs` | `list_living_page`, `list_trashed`, `get_living`, `get_byte_size`, `AttachmentDownload`, `get_download`, `list_page_attachments`, `reindex_after_trash_change` | 130 |
| `src/features/attachments/service/trash.rs` | `soft_delete_attachment`, `restore_attachment`, `permanent_delete_attachment`, `get_import_source`, `get_import_source_by_page` | 120 |
| `src/features/attachments/service/retention.rs` | `UnreferencedAttachment`, `RetentionResult`, `FailedReclaim`, `TrashedRetentionReason` (+impl), `TrashedPurgeResult`, `RetainedTrashed`, `parse_epoch_ms`, `attachment_ids_in_retained_revisions_core`, `referenced_ids_core`, `find_unreferenced_attachments_core`, `reclaim_unreferenced_attachments_core`, `revision_ids_referencing_attachment_core`, `purge_expired_trashed_attachments_core`, `find_unreferenced_attachments`, `reclaim_unreferenced_attachments`, `purge_expired_trashed_attachments` | 300 |

#### `src/features/attachments/models.rs` (574) -> 6 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/attachments/models/mod.rs` | docs; `mod error; mod record; mod formats; mod disposition;` re-exports matching `attachments/mod.rs`; `#[cfg(test)] mod tests;` | 60 |
| `src/features/attachments/models/error.rs` | `AttachmentError`, `impl From<rusqlite::Error>`, `AttachmentResult` | 60 |
| `src/features/attachments/models/record.rs` | `TRASHED_ATTACHMENT_RETENTION_DAYS`, `DEFAULT_UNREFERENCED_MIN_AGE_MS`, `MS_PER_DAY`, `AttachmentKind` (+impl), `AttachmentRecord`, `AttachmentVisibility` (+impl), `AiAttachmentSummary`, `has_extracted_text`, `to_ai_attachment_summary` | 120 |
| `src/features/attachments/models/formats.rs` | `MAX_STORED_NAME_CHARS`, `AcceptedDocumentFormat`, `ACCEPTED_DOCUMENT_FORMATS`, `LEGACY_OFFICE_MIME_TYPES`, `normalise_mime_type`, `accepted_document_format_for`, `is_legacy_office_mime_type`, `is_servable_document`, `ImportSourceRecord` | 160 |
| `src/features/attachments/models/disposition.rs` | `DOCUMENT_CONTENT_SECURITY_POLICY`, `DOCUMENT_VIEW_CONTENT_SECURITY_POLICY`, `MAX_DISPLAY_NAME_CHARS`, `content_disposition`, `ascii_fallback_name`, `has_usable_extension`, `encode_rfc5987`, `base_name` | 130 |
| `src/features/attachments/models/tests.rs` | current `mod tests` (499 to end) | 75 |

Phase 5 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --lib                        # 206 passed
cargo test --locked --test parser_adapter        # 13 passed
cargo test --locked --test parser_worker         # 6 passed
cargo test --locked --test import_api            # 29 passed
cargo test --locked --test import_contract       # 18 passed
cargo test --locked --test attachments_api       # 19 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint (per area): `refactor(rust): split documents parsers`,
`refactor(rust): split import pipeline and routes`,
`refactor(rust): split attachments slice`.

### Phase 6 — Import/attachment/parser tests (4 files, 28 final files)

Generic helpers (multipart builders, `Response`, request wrappers) are
moved/extracted into `tests/common/` (a cross-file move, behaviour-preserving);
suite fixtures stay in each `main.rs`.

#### `tests/import_api.rs` (1,603) -> 7 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~300) | `mod` decls; `#[path]` common; `TIMEOUT`, `HOST`, `ORIGIN`, `MISSING_UUID`, `REAL_PNG`, `corpus`, `Fixture`, `make_fixture`, `Part`/`file_part`/`text_part`/`BOUNDARY`/`multipart_body` (or these from common), `Response`, `send`, `post_multipart`, `post_json`, `get`, `delete`, `scalar`, `attachment_snapshot`, `page_row`, `last_preview_id` |
| `upload.rs` (~330) | `upload_docx_stores_bytes_text_and_metadata`, `upload_pdf_stores_bytes_and_text`, `upload_signatureless_formats_store_text_and_mark_document`, `signatureless_bytes_stay_downloadable_as_forced_download`, `upload_image_stores_detected_type`, `upload_oversized_image_is_refused_from_the_header`, `upload_over_long_text_is_accepted_with_capped_search_text`, `upload_over_limit_is_413_before_buffering`, `upload_unsupported_and_encrypted_refusals`, `upload_legacy_office_is_accepted_view_only`, `upload_empty_file_is_400_empty`, `upload_traversal_filename_is_cleaned_data` |
| `import_routes.rs` (~350) | `import_single_markdown_creates_page_attachment_provenance_and_search`, `import_multi_file_preview_then_confirm`, `discard_preview_releases_it_and_confirm_then_fails`, `confirm_with_unknown_preview_is_400`, `multi_file_confirm_rolls_back_everything_on_one_failure`, `paste_and_api_sources_are_refused`, `rtwiki_zip_is_not_a_package_import`, `import_docx_conversion_stores_extracted_images`, `preview_with_more_than_fifty_files_is_refused` |
| `intent.rs` (~280) | `import_intent_matrix`, `attach_to_existing_page_uses_versioned_save` |
| `file_notes.rs` (~140) | `file_note_revision_is_atomic`, `import_text_too_long_and_parent_missing` |
| `refusals_markdown.rs` (~165) | `import_envelope_refusals`, `markdown_route_converts_documents_and_refuses_legacy_and_unknown`, `long_file_name_title_is_clamped_consistently` |
| `manifest.rs` (~45) | `IMPORT_OPENAPI_FIXTURE`, `IMPORT_TOOLS_FIXTURE`, `import_openapi_and_manifest_match_phase0_capture` |

#### `tests/import_contract.rs` (1,991) -> 8 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~230) | `mod` decls; `#[path]` common; `TIMEOUT`, `HOST`, `ORIGIN`, `MISSING_UUID`, `REAL_PNG`, `corpus`, `png_with_dimensions`, `Fixture`, `make_fixture`, `Counts`, `counts`, `scalar`, `page_row`, `enable_ai_tools`, `upload`, `preview_id_of`, `confirm`; `Part`/multipart helpers from common |
| `envelopes.rs` (~305) | `import_success_envelope_and_markdown_fidelity`, `import_refusal_matrix_leaves_no_orphans` |
| `preview_confirm.rs` (~300) | `failed_provenance_write_rolls_back_and_leaves_no_open_transaction`, `preview_confirm_commit_and_parent_semantics`, `preview_confirm_rolls_back_when_parent_disappears`, `confirm_consumes_the_preview_and_refuses_bad_overrides`, `confirm_rejects_an_injected_bad_descriptor` |
| `routing.rs` (~345) | `preview_echoes_intent_and_confirm_creates_the_matching_page`, `routing_edges_match_bun`, `re_preview_returns_a_new_id_and_echoes_item_overrides`, `csv_warnings_and_full_bytes_are_kept`, `preview_uses_first_repeated_field_while_import_uses_last` |
| `ai_reads.rs` (~150) | `ai_document_reads_are_json_text_never_markup`, `ai_attachment_discovery_is_metadata_only_and_living` |
| `markdown.rs` (~95) | `markdown_route_envelope_and_refusals` |
| `manifest.rs` (~220) | `zip_with_entries`, `ai_manifest_is_generated_from_tags_full_capture`, `import_error_codes_cover_the_shared_tuple` |
| `file_notes.rs` (~85) | `file_note_revision_protects_the_old_bytes_through_its_revision` |

#### `tests/attachments_api.rs` (1,133) -> 7 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~275) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `PAGINATION_MESSAGE`, `DOCUMENT_CSP`, `NOW_ISO`, `Fixture`, `make_fixture`, `Response`, `send`, `get`, `json_body`, `header_str`, `now_ms`, `iso_ms`, `seed_attachment`, `seed_page`, `seed_revision`, `seed_setting`, `attachment_row`, `page_content_referencing` |
| `bytes.rs` (~200) | `download_image_serves_bytes_inline_without_disposition`, `download_document_is_forced_with_blocking_csp`, `view_document_is_inline_with_same_csp`, `view_refuses_images_signatureless_and_legacy_office`, `legacy_null_data_rows_404_on_bytes_but_text_survives`, `missing_and_trashed_ids_404_everywhere`, `text_endpoint_contract` |
| `lists.rs` (~150) | `living_list_paginates_newest_first_and_refuses_bad_windows`, `trash_list_contains_only_trashed_with_response_shape`, `page_attachments_list_in_reference_order` |
| `trash.rs` (~200) | `soft_delete_hides_but_preserves_bytes_then_restore`, `count_ops`, `permanent_delete_requires_confirm_and_purges`, `permanent_delete_percent_decoded_confirm` |
| `retention.rs` (~130) | `retention_reclaim_only_old_unreferenced_living`, `retention_purge_expired_trashed_respects_references_and_boundary` |
| `provenance.rs` (~60) | `provenance_reads_by_id_and_page` |
| `manifest.rs` (~90) | `upload_markdown_and_import_routes_are_mounted`, `ATTACHMENTS_OPENAPI_FIXTURE`, `ATTACHMENTS_TOOLS_FIXTURE`, `openapi_attachment_paths_match_phase0_capture`, `ai_manifest_attachments_group_matches_phase0_capture` |

#### `tests/parser_adapter.rs` (617) -> 6 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~125) | `mod` decls (no `mod common` today; add `#[path]` only if helpers are shared); `corpus_dir`, `reference`, `manifest_mime`, `corpus_bytes`, `parse`, `normalise_tokens`, `dice`, `warning_codes` |
| `formats.rs` (~120) | `signatureless_formats_match_bun_exactly`, `container_formats_match_bun_within_similarity_and_exact_images`, `encrypted_and_legacy_classification_matches_bun` |
| `refusals.rs` (~95) | `adversarial_and_truncated_inputs_refuse_as_bun_does`, `pdf_tex_odg_match_bun_dispositions` |
| `images_links.rs` (~80) | `embedded_image_parity_matches_bun_counts_bytes_and_mimes`, `hostile_links_and_empty_alt_text_match_bun` |
| `warnings.rs` (~110) | `warning_parity_matches_bun_on_every_corpus_file`, `broken_page_pdf_known_difference_rust_warns_bun_does_not`, `epub_missing_chapter_known_difference_no_parts_warning`, `container_search_text_difference_is_recorded` |
| `corpus.rs` (~135) | `round_c_coverage_fixtures_match_bun_dispositions`, `zip_limits_refuse_pre_parse_under_small_overrides` |

Phase 6 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --test import_api            # 29 passed
cargo test --locked --test import_contract       # 18 passed
cargo test --locked --test attachments_api       # 19 passed
cargo test --locked --test parser_adapter        # 13 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split import and attachment test suites`.

### Phase 7 — Schedule, settings and system source (5 files, 37 final files)

#### `src/features/schedule/routes.rs` (1,227) -> 8 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/schedule/routes/mod.rs` | docs; `mod validation; mod parse; mod query; mod handlers_entries; mod handlers_presets; mod router;` `pub use router::{presets_router, schedule_router};` `#[cfg(test)] mod tests;` | 40 |
| `src/features/schedule/routes/validation.rs` | `method_not_found`, `validation_error`, `schedule_error_response`, `is_time_string`, `is_date_string`, `is_datetime_string`, `check_string_length`, `required_string`, `length_checked_string`, `opt_nullable_string`, `opt_nullable_uuid`, `int_item`, `weekdays_field`, `date_field`, `time_field`, `recurrence_kind_field`, `color_field`, `bool_field`, `custom_offsets_field`, `period_notifications_field`, `reminder_notifications_field` | 260 |
| `src/features/schedule/routes/parse.rs` | `parse_schedule_entry`, `parse_reminder`, `parse_period_template`, `parse_reminder_template`, `parse_preset_data`, `parse_create_preset`, `parse_update_preset`, `parse_apply_preset` | 260 |
| `src/features/schedule/routes/query.rs` | `percent_decode`, `query_confirm` | 80 |
| `src/features/schedule/routes/handlers_entries.rs` | `list_entries`, `create_entry`, `get_entry`, `update_entry`, `delete_entry`, `list_reminders`, `create_reminder`, `get_reminder`, `update_reminder`, `delete_reminder` | 180 |
| `src/features/schedule/routes/handlers_presets.rs` | `list_presets`, `create_preset`, `update_preset`, `delete_preset`, `apply_preset` | 120 |
| `src/features/schedule/routes/router.rs` | `presets_router`, `schedule_router` | 60 |
| `src/features/schedule/routes/tests.rs` | current `mod tests` (1003 to end) | 225 |

#### `src/features/schedule/repo.rs` (475) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/schedule/repo/mod.rs` | docs; `mod common; mod entries; mod reminders; mod presets;` re-exports all current `pub` items | 50 |
| `src/features/schedule/repo/common.rs` | `run`, `with_immediate_tx`, `parse_notifications`, `empty_as_none`, `row_to_entry`, `row_to_reminder`, `row_to_preset` | 90 |
| `src/features/schedule/repo/entries.rs` | `ENTRY_COLUMNS`, `list_schedule_entries`, `get_schedule_entry`, `entry_params`, `insert_schedule_entry`, `update_schedule_entry`, `delete_schedule_entry`, `delete_all_schedule_entries`, `bulk_insert_schedule_entries` | 150 |
| `src/features/schedule/repo/reminders.rs` | `REMINDER_COLUMNS`, `list_reminders`, `get_reminder`, `reminder_notifications`, `insert_reminder`, `update_reminder`, `delete_reminder`, `delete_all_reminders`, `bulk_insert_reminders` | 115 |
| `src/features/schedule/repo/presets.rs` | `PRESET_COLUMNS`, `list_custom_presets`, `get_custom_preset`, `insert_custom_preset`, `update_custom_preset`, `delete_custom_preset` | 70 |

#### `src/features/settings/repo.rs` (1,074) -> 9 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/settings/repo/mod.rs` | docs; `mod models; mod validation; mod raw; mod desktop; mod appearance_ai; mod backup; mod reads;` re-exports matching `settings/mod.rs`; `#[cfg(test)] mod tests;` | 70 |
| `src/features/settings/repo/models.rs` | `SettingsError`, `impl From<rusqlite::Error>`, `SettingsResult`, `AiToolsSettings` (+impl), `AppearanceSettings` (+Default), `DesktopSettings` (+Default), `BackupSlotSettings`, `BackupSettings` (+impl), `SettingsReadResult` | 130 |
| `src/features/settings/repo/validation.rs` | `is_record`, `is_valid_theme_id`, `is_valid_color_scheme`, `is_valid_user_port`, `json_integer`, `is_close_behavior`, `is_valid_backup_interval`, `is_valid_ai_tools_settings` | 90 |
| `src/features/settings/repo/raw.rs` | `run`, `read_raw_core`, `parse_json`, `write_raw_core`, `read_server_port_core`, `write_server_port_core` | 80 |
| `src/features/settings/repo/desktop.rs` | `default_desktop_settings`, `read_desktop_settings_core`, `write_desktop_settings_core` | 60 |
| `src/features/settings/repo/appearance_ai.rs` | `write_appearance_settings_core`, `write_ai_tools_settings_core` | 70 |
| `src/features/settings/repo/backup.rs` | `default_backup_settings`, `read_slot`, `is_parseable_timestamp`, `read_backup_settings_core`, `write_backup_settings_core`, `record_backup_run_core` | 140 |
| `src/features/settings/repo/reads.rs` | `read_all_settings_core`, `default_ai_tools_settings`, `read_ai_tools_settings_core`, `read_appearance_settings_core`, `read_appearance_settings_with_available_core`, `read_setting_raw`, `read_ai_tools_settings`, `read_appearance_settings` | 150 |
| `src/features/settings/repo/tests.rs` | current `mod tests` (766 to end) | 310 |

#### `src/features/settings/routes.rs` (500) -> 6 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/settings/routes/mod.rs` | docs; `MAX_SETTINGS_BODY_BYTES`; `mod body; mod themes; mod handlers; mod router;` `pub use router::settings_router;` `#[cfg(test)] mod tests;` | 50 |
| `src/features/settings/routes/body.rs` | `method_not_found`, `validation_error`, `read_settings_body`, `body_object` | 70 |
| `src/features/settings/routes/themes.rs` | `list_themes`, `filename_display_name` | 90 |
| `src/features/settings/routes/handlers.rs` | `get_server_settings`, `get_desktop_settings`, `get_appearance_settings`, `get_ai_tools_settings`, `put_server_settings`, `put_desktop_settings`, `put_appearance_settings`, `put_ai_tools_settings` | 250 |
| `src/features/settings/routes/router.rs` | `settings_router` | 40 |
| `src/features/settings/routes/tests.rs` | current `mod tests` (467 to end) | 35 |

#### `src/features/system/diagnostics.rs` (877) -> 9 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/system/diagnostics/mod.rs` | docs; `mod rate_limit; mod sink; mod scrub; mod body; mod client_errors; mod debug_events; mod router;` re-exports matching `system/mod.rs`; `#[cfg(test)] mod tests;` | 60 |
| `src/features/system/diagnostics/rate_limit.rs` | `RateLimiter` (+impl) | 40 |
| `src/features/system/diagnostics/sink.rs` | `DebugEventSink`, `SharedDebugEventSink`, `RotatingDebugEventSink` (+impls) | 40 |
| `src/features/system/diagnostics/scrub.rs` | `scrub_secrets`, `scrub_field`, `scrub_token` | 45 |
| `src/features/system/diagnostics/body.rs` | `read_diagnostics_body`, `method_not_allowed` | 70 |
| `src/features/system/diagnostics/client_errors.rs` | `CLIENT_ERROR_EVENTS`, `CLIENT_ERROR_PAGE_TYPES`, `ClientErrorReport`, `codepoint_len`, `optional_bounded_string`, `is_correlation_id`, `is_valid_zod_datetime`, `parse_client_error`, `post_client_error` | 200 |
| `src/features/system/diagnostics/debug_events.rs` | `DEBUG_EVENT_CATEGORIES`, `DEBUG_SOURCE_FIELDS`, `DEBUG_EVENT_NAMES`, `DEBUG_EVENT_FIELDS`, `SCRUBBED_FIELDS`, `debug_event_category`, `is_id_token`, `is_safe_hash`, `is_code_token`, `safe_int`, `optional_id_token`, `optional_safe_int`, `validate_debug_event`, `parse_debug_batch`, `post_client_debug_events` | 300 |
| `src/features/system/diagnostics/router.rs` | `client_errors_router`, `client_debug_events_router` | 30 |
| `src/features/system/diagnostics/tests.rs` | current `mod tests` (758 to end) | 120 |

Phase 7 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --lib                        # 206 passed
cargo test --locked --test schedule_api          # 11 passed
cargo test --locked --test settings_api          # 10 passed
cargo test --locked --test diagnostics_api       # 19 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split schedule, settings and system slices`.

### Phase 8 — Backup and shell source (6 files, 31 final files)

#### `src/features/backup/models.rs` (406) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/backup/models/mod.rs` | docs; `mod slot; mod outcome; mod validation;` re-exports matching `backup/mod.rs`; `#[cfg(test)] mod tests;` | 40 |
| `src/features/backup/models/slot.rs` | `BackupSlot` (+impls), `BackupSlotFile` (+impl) | 140 |
| `src/features/backup/models/outcome.rs` | `BackupFailure` (+impl), `BackupOutcome` (+impl), `ValidationOutcome` (+impl), `InspectOutcome` (+impl) | 150 |
| `src/features/backup/models/validation.rs` | `BackupValidationReason` (+impls), `BackupCandidate` (+impl), `path_for_json` | 90 |
| `src/features/backup/models/tests.rs` | current `mod tests` (276 to end) | 40 |

#### `src/features/backup/backup_service.rs` (458) -> 5 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/backup/backup_service/mod.rs` | docs; `FREE_SPACE_SLACK_BYTES`; `mod paths; mod space; mod create;` `pub use` matching `backup/mod.rs`; `#[cfg(test)] mod tests;` | 60 |
| `src/features/backup/backup_service/paths.rs` | `backups_dir_for`, `slot_filename`, `slot_path`, `partial_path_for`, `ensure_backups_dir`, `iso_string`, `sweep_partial_backups`, `list_backups` | 150 |
| `src/features/backup/backup_service/space.rs` | `expected_output_bytes`, `free_space_bytes` (both cfg variants), `has_room_for`, `error_detail`, `error_code`, `is_disk_full`, `remove_if_present` | 110 |
| `src/features/backup/backup_service/create.rs` | `backup_gate`, `create_backup` | 150 |
| `src/features/backup/backup_service/tests.rs` | current `mod tests` (426 to end) | 35 |

#### `src/features/backup/restore_service.rs` (578) -> 6 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/backup/restore_service/mod.rs` | docs; `PRE_RESTORE_SIDECARS`; `mod types; mod candidate; mod file_ops; mod perform;` `pub use` matching `backup/mod.rs`; `#[cfg(test)] mod tests;` | 60 |
| `src/features/backup/restore_service/types.rs` | `RestoreFailure` (+impl), `RestoreOutcome` (+impl), `pre_restore_stamp`, `pre_restore_path`, `with_suffix`, `default_restore_deadline` | 150 |
| `src/features/backup/restore_service/candidate.rs` | `resolve_backup_candidate`, `inspect_backup` | 60 |
| `src/features/backup/restore_service/file_ops.rs` | `RestoreFileOps`, `restore_gate`, `RealRestoreFileOps` (+impl) | 60 |
| `src/features/backup/restore_service/perform.rs` | `perform_restore`, `perform_restore_with` | 260 |
| `src/features/backup/restore_service/tests.rs` | current `mod tests` (463 to end) | 115 |

#### `src/features/backup/schedule.rs` (410) -> 4 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/features/backup/schedule/mod.rs` | docs; `mod due; mod runner;` `pub use` matching `backup/mod.rs`; `#[cfg(test)] mod tests;` | 30 |
| `src/features/backup/schedule/due.rs` | `due_slots_from_settings`, `due_slots`, `parse_stored_timestamp` | 100 |
| `src/features/backup/schedule/runner.rs` | `ScheduleInner` (+impl), `BackupSchedule`, `BackupScheduleOptions` (+impl), `impl BackupSchedule`, `impl Drop for BackupSchedule`, `start_backup_schedule` | 180 |
| `src/features/backup/schedule/tests.rs` | current `mod tests` (315 to end) | 100 |

#### `src/shell/backend.rs` (667) -> 7 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/shell/backend/mod.rs` | docs; `mod mode; mod options; mod listener; mod embedded; mod start;` `pub use` matching `shell/mod.rs`; `#[cfg(test)] mod tests;` | 70 |
| `src/shell/backend/mode.rs` | `BACKEND_MODE_ENV`, `BACKEND_MODE_SIDECAR`, `BackendMode` (+impl), `LISTENER_DRAIN_TIMEOUT` | 60 |
| `src/shell/backend/options.rs` | `BackendOptions` (+Default), `BackendError`, `BackendStart` (+Debug) | 110 |
| `src/shell/backend/listener.rs` | `ListenerSlot`, `ListenerControl` (+impl), `resolve_bind_addr` | 120 |
| `src/shell/backend/embedded.rs` | `EmbeddedBackend` (+impl), `BindOutcome` | 130 |
| `src/shell/backend/start.rs` | `start_backend`, `ensure_writable_dir` | 190 |
| `src/shell/backend/tests.rs` | current `mod tests` (604 to end) | 65 |

#### `src/shell/lifecycle.rs` (552) -> 4 files

| New file | Symbols | ~Lines |
|---|---|---:|
| `src/shell/lifecycle/mod.rs` | docs; `mod types; mod start; mod shutdown;` `pub use` (`StopAccepting`, `LifecycleOptions`, `StartupReport`, `StartupOutcome`, `ShutdownStage`, `ShutdownOutcome`, `Lifecycle`) | 40 |
| `src/shell/lifecycle/types.rs` | `StopAccepting`, `LifecycleOptions` (+impl), `StartupReport`, `StartupOutcome`, `ShutdownStage`, `ShutdownOutcome`, `Lifecycle` struct, `impl Debug for Lifecycle` | 110 |
| `src/shell/lifecycle/start.rs` | `impl Lifecycle { start }`, `step` | 230 |
| `src/shell/lifecycle/shutdown.rs` | `impl Lifecycle { mark_listener_ready, schedule_is_running, default_shutdown_deadline, request_shutdown }` | 120 |

Note: the two `impl Lifecycle` blocks may live in different files of the same
module without any change to the type; this is a pure file split.

Phase 8 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --lib                        # 206 passed
cargo test --locked --test backup_api            # 33 passed
cargo test --locked --test backup_restore        # 9 passed
cargo test --locked --test backup_interop        # 2 passed
cargo test --locked --test lifecycle             # 13 passed
cargo test --locked --test shell_backend         # 7 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split backup and shell modules`.

### Phase 9 — Remaining test suites (10 files, 54 final files)

#### `tests/backup_api.rs` (1,350) -> 6 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~355) | `mod` decls; `#[path]` common; `TIMEOUT`, `HOST`, `ORIGIN`, `test_guard`, `LogLine`, `RecordingLogger` (+impls), `shared_logger`, `Fixture`, `make_fixture_with`, `make_fixture`, `impl Fixture`, `slot_settings`, `settings_with`, `write_settings`, `read_settings`, `only_daily_due`, `set_marker`, `backup_of`, `take_backup`, `corrupt_into`, `migration_names`, `HttpResponse` (+impl), `send`, `url`, `get`, `post_json`, `put_json` |
| `slots.rs` (~270) | `backup_slot_is_a_bare_sqlite_file_with_the_committed_rows`, `backup_captures_rows_still_living_in_the_wal`, `taking_a_slot_leaves_the_other_slots_untouched`, `a_failed_write_preserves_the_previous_good_backup`, `a_stale_partial_for_the_slot_is_replaced`, `concurrent_backups_of_the_same_slot_do_not_destroy_each_other`, `backup_refuses_while_the_attachment_migration_is_incomplete`, `a_fully_migrated_database_is_not_mistaken_for_a_mid_migration_one` |
| `sweep.rs` (~130) | `sweep_removes_every_partial_and_leaves_real_backups_alone`, `listing_reports_every_slot_including_absent_ones`, `the_backup_is_the_database_only_and_never_contains_logs` |
| `schedule.rs` (~180) | `due_slots_treat_never_taken_as_due_and_disabled_as_not`, `a_missed_run_is_caught_up_exactly_once`, `start_schedule`, `the_overlap_guard_runs_one_backup_for_many_triggers`, `the_overlap_guard_is_released_after_success_and_can_run_again`, `a_failed_backup_stays_due_and_does_not_wedge_the_schedule`, `the_kickoff_timer_runs_due_slots_and_stamps_them`, `stop_cancels_the_timers`, `no_schedule_without_a_data_directory` |
| `validation.rs` (~220) | `ValidationFixture`, `validation_fixture`, `a_valid_backup_is_accepted_with_the_size_and_date_the_dialog_needs`, `a_freshly_migrated_backup_records_every_required_migration`, `not_a_file_and_not_a_database_are_refused`, `corrupt_files_are_refused_where_integrity_check_throws_or_disagrees`, `an_orphaned_foreign_key_is_refused_even_when_integrity_is_ok`, `the_schema_must_match_the_build_in_both_directions` |
| `routes.rs` (~250) | `get_overview_returns_slots_settings_due_and_filenames`, `every_backup_route_reports_unavailable_without_a_data_directory`, `settings_round_trip_and_scheduler_enable_disable`, `settings_refusals_match_bun`, `run_takes_a_backup_and_follows_bun_by_not_stamping_last_run`, `inspect_route_reports_verdicts_and_path_refusals`, `wrong_methods_fall_through_to_buns_not_found`, `restore_request_preflight_matches_bun` |

#### `tests/backup_restore.rs` (803) -> 5 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~240) | `mod` decls; `#[path]` common; `TIMEOUT`, `HOST`, `ORIGIN`, `DEADLINE`, `test_guard`, `LogLine`, `RecordingLogger` (+impls), `shared_logger`, `Fixture`, `make_fixture_with`, `make_fixture`, `impl Fixture`, `exec`, `insert_page`, `take_backup`, `page_titles`, `setting_value`, `HttpResponse` (+impl), `send`, `url`, `post_restore` |
| `route.rs` (~130) | `restore_route_swaps_the_database_keeps_the_backup_and_requests_shutdown`, `restore_route_refusals_match_bun`, `restore_brings_settings_back_from_the_backup` |
| `swap.rs` (~130) | `restore_moves_the_database_and_its_wal_sidecars_aside`, `a_second_restore_of_the_same_slot_is_possible` |
| `rollback.rs` (~120) | `CopyFailure`, `FaultyOps` (+impls), `RecordingOps` (+impls), `a_partial_copy_rolls_back_keeps_the_backup_and_reopens_the_database`, `a_copy_that_never_creates_the_destination_also_rolls_back`, `a_failed_rollback_leaves_the_database_closed_and_says_so` |
| `reopen.rs` (~90) | `a_reopen_failure_after_a_successful_rollback_is_surfaced` |

#### `tests/backup_interop.rs` (465) -> 3 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~110) | `mod` decls; `#[path]` common; `Fixture`, `make_fixture`, `impl Fixture`, `TABLES`, `test_guard`, `SilentLogger`, `logger` |
| `helpers.rs` (~280) | `exec`, `seed_workspace`, `fingerprint`, `repo_root`, `run_bun`, `assert_migrations_recognised` |
| `interop.rs` (~75) | `bun_backup_is_validated_and_restored_by_rust`, `rust_backup_is_validated_and_restored_by_bun` |

#### `tests/contract_sweep.rs` (681) -> 5 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~235) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `MISSING`, `Fixture`, `make_fixture`, `Response`, `send`, `url`, `get`, `post_json`, `patch_json`, `delete`, `json_body`, `header_str`, `assert_envelope`, `assert_error`, `assert_ok`, `create_ok`, `seed_setting` |
| `pages.rs` (~230) | `sweep_pages_crud_batch_trash_restore`, `sweep_hierarchy_conversion_revisions_recovery` |
| `diagram.rs` (~55) | `sweep_diagram_routes_envelope` |
| `infra.rs` (~115) | `sweep_health_openapi_ai_tools`, `sweep_diagnostics_shutdown_envelope` |
| `deferred.rs` (~40) | `sweep_deferred_routes_answer_bun_not_found` |

#### `tests/db_phase2.rs` (980) -> 4 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~105) | `mod` decls; `#[path]` common; `EXPECTED_MIGRATIONS`, `MIGRATION_LOCK`, `db_and_attachments`, `start_worker`, `migration_names`, `table_columns`, `insert_page`, `normalize_sql` |
| `migrations.rs` (~305) | `fresh_db_applies_exactly_17_migrations_with_exact_defaults_and_pragmas`, `fresh_db_matches_bun_golden_snapshot`, `reopen_recognises_migrations_and_preserves_rows`, `final_schema_shape_matches_bun_end_state`, `blob_round_trip_and_signatureless_null_row` |
| `attachment_migration.rs` (~275) | `build_pre007_db`, `pre007_backfill_copies_bytes_drops_stored_name_and_records`, `pre007_incomplete_backfill_stands_down_without_throwing`, `pre014_vacuum_branch_enables_auto_vacuum_and_backfills` |
| `worker.rs` (~285) | `concurrent_submits_all_succeed_with_exact_count`, `shutdown_checkpoints_rows_into_main_file`, `checkpoint_busy_is_reported_within_deadline`, `checkpoint_truncate_empties_wal_while_connection_open`, `submit_after_shutdown_is_rejected_not_panic`, `integrity_garbage_and_truncated_report_failure_without_panic` |

#### `tests/diagnostics_api.rs` (911) -> 3 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~290) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `TOKEN`, `MemoryLogger` (+impls), `MemorySink` (+impls), `Fixture`, `make_fixture`, `make_fixture_with_host`, `Response`, `send`, `url`, `post_raw`, `post_json`, `json_body`, `valid_report`, `valid_batch`, `padded_to`, `context_value` |
| `client_errors.rs` (~335) | `client_error_accepts_valid_report_and_logs_it`, `client_error_refusals_match_bun_bodies`, `client_error_body_cap_boundary`, `client_error_strips_unknown_fields_and_scrubs`, `client_error_cross_origin_refused`, `client_error_same_origin_on_non_loopback_host`, `client_error_rate_limit`, `client_error_method_and_path_refusals`, `client_error_validation_edges`, `client_error_written_to_log_file_shape` |
| `debug_events.rs` (~315) | `debug_events_accept_valid_batch_with_session_merged`, `debug_events_refusals_match_bun_bodies`, `debug_events_body_cap_boundary`, `debug_events_validation_edges`, `debug_events_scrub_token_fields_only`, `debug_events_rate_limit`, `debug_events_method_refusals`, `debug_events_file_shape_and_rotation`, `debug_events_rotation_is_bounded` |

#### `tests/http_infra.rs` (898) -> 8 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~160) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `INDEX_HTML`, `DEFAULT_THEME`, `Fixture`, `make_fixture`, `seed_setting`, `Response`, `send`, `get`, `json_body`, `header_str`, `extract_meta_nonce` |
| `host_origin.rs` (~215) | `host_allowlist_unit_matrix`, `host_refusal_body_headers_and_cache`, `origin_matrix` |
| `json_reader.rs` (~130) | `json_request`, `reader_status`, `json_reader_media_type_and_errors`, `json_reader_byte_ceiling` |
| `headers.rs` (~45) | `security_headers_and_cache_control` |
| `health.rs` (~45) | `health_exact_shape` |
| `static_assets.rs` (~150) | `static_index_nonce_bootstrap_and_freshness`, `static_assets_fallback_and_404`, `static_wasm_and_fallback_content_types`, `static_traversal_malformed_and_missing_dist`, `compiler_worker_csp` |
| `openapi.rs` (~155) | `openapi_info_exact_and_byte_stable`, `ai_tools_settings_envelope`, `derive_ai_tools_synthetic_spec` |
| `errors.rs` (~15) | `core_error_mapping_never_leaks` |

#### `tests/lifecycle.rs` (647) -> 6 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~205) | `mod` decls; `#[path]` common; `TEST_TIMEOUT`, `RecordingLogger` (+impls), `shared_logger`, `Fixture`, `make_fixture`, `impl Fixture`, `insert_page`, `page_count`, `free_port`, `serve_once` |
| `startup.rs` (~155) | `a_second_instance_detects_the_first_through_health_and_starts_nothing`, `a_port_held_by_another_application_warns_and_continues`, `a_free_port_continues_to_start`, `a_failed_startup_directory_check_aborts_before_the_marker_can_be_created`, `empty_data_dir_writes_no_marker_and_starts_no_schedule` |
| `maintenance.rs` (~125) | `seed_expired_data`, `startup_runs_sweep_recovery_reclaim_schedule_in_order_and_creates_no_marker`, `an_unclean_previous_run_is_reported_once_then_cleared` |
| `shutdown.rs` (~250) | `shutdown_stops_the_schedule_checkpoints_removes_the_marker_and_closes`, `a_failing_listener_stop_is_the_server_stage_and_skips_the_save`, `repeated_shutdown_returns_the_same_outcome_and_does_no_work_twice`, `a_shutdown_that_cannot_close_in_time_is_reported_and_keeps_the_marker` |
| `crash.rs` (~30) | `crash_recovery_replays_the_leftover_wal_and_sweeps_a_partial_backup` |
| `paths.rs` (~15) | `runtime_paths_come_from_the_executable_location_not_the_cwd` |

#### `tests/schedule_api.rs` (951) -> 6 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~175) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `DEFAULT_PERIOD_NOTIFICATIONS`, `Fixture`, `make_fixture`, `Response`, `send`, `url`, `get`, `post_json`, `patch_json`, `delete`, `json_body`, `weekly_entry`, `create_entry_ok`, `create_reminder_ok`, `entry_count`, `reminder_count` |
| `entries.rs` (~190) | `entries_crud_round_trip_with_defaults`, `entry_validation_messages` |
| `reminders.rs` (~90) | `reminders_crud_and_validation` |
| `presets.rs` (~330) | `custom_preset_body`, `presets_list_create_update_delete`, `preset_apply_add_and_replace`, `preset_apply_replace_percent_decoded_confirm`, `preset_apply_validation_and_resolution` |
| `limits.rs` (~110) | `schedule_body_ceiling_at_exact_boundary`, `unknown_schedule_paths_and_methods_are_json_not_found` |
| `manifest.rs` (~75) | `SCHEDULE_OPENAPI_FIXTURE`, `SCHEDULE_TOOLS_FIXTURE`, `openapi_schedule_paths_match_phase0_capture`, `ai_manifest_schedule_group_matches_phase0_capture` |

#### `tests/settings_api.rs` (718) -> 8 files

| New file | Tests / helpers |
|---|---|
| `main.rs` (~185) | `mod` decls; `#[path]` common; `TIMEOUT`, `ORIGIN`, `HOST`, `PORT_MESSAGE`, `Fixture`, `make_fixture`, `Response`, `send`, `url`, `get`, `put_json`, `json_body`, `seed_setting`, `stored_setting` |
| `server.rs` (~130) | `server_port_defaults_round_trip_and_restart_flag`, `server_port_validation_and_body_reader` |
| `desktop.rs` (~100) | `desktop_defaults_merge_and_validation`, `corrupt_stored_values_reset_on_read_only` |
| `appearance.rs` (~80) | `appearance_listing_merge_and_validation` |
| `ai_tools.rs` (~65) | `ai_tools_merge_validation_and_manifest_effect` |
| `backup.rs` (~60) | `backup_slot_settings_shape_and_writes` |
| `errors.rs` (~35) | `unknown_settings_paths_and_methods_are_json_not_found` |
| `manifest.rs` (~80) | `SETTINGS_OPENAPI_FIXTURE`, `SETTINGS_TOOLS_FIXTURE`, `openapi_settings_paths_match_phase0_capture`, `ai_manifest_settings_group_matches_phase0_capture` |

Phase 9 verification:

```
cd src-tauri
cargo check --locked
cargo test --locked                              # 534 passed, 1 ignored, 0 failed
cargo test --locked --test backup_api            # 33 passed
cargo test --locked --test backup_restore        # 9 passed
cargo test --locked --test backup_interop        # 2 passed
cargo test --locked --test contract_sweep        # 6 passed
cargo test --locked --test db_phase2             # 14 passed
cargo test --locked --test diagnostics_api       # 19 passed
cargo test --locked --test http_infra            # 16 passed
cargo test --locked --test lifecycle             # 13 passed
cargo test --locked --test schedule_api          # 11 passed
cargo test --locked --test settings_api          # 10 passed
cd ..
bun test                                         # 3165 pass, 0 fail
```

Commit checkpoint: `refactor(rust): split remaining integration test suites`.

## 4. Phase order at a glance

Each phase is independently verifiable: it ends with `cargo check`, the full
`cargo test` (534/1/0), `bun test` (3165/0), the per-suite runs listed in
its section, and a checkpoint commit.

| Phase | Theme | Source files | Final files |
|---|---|---:|---:|
| 0 | Baseline measurement (no code) | 0 | 0 |
| 1 | Shell root and core infrastructure | 7 | 36 |
| 2 | HTTP layer | 2 (+1 optional) | 15 |
| 3 | Pages slice source | 6 | 53 |
| 4 | Pages slice tests | 4 | 36 |
| 5 | Documents, import, attachments source | 12 | 72 |
| 6 | Import/attachment/parser tests | 4 | 28 |
| 7 | Schedule, settings, system source | 5 | 37 |
| 8 | Backup and shell source | 6 | 31 |
| 9 | Remaining test suites | 10 | 54 |

Phases 1–2 may run before or after each other; Phases 3–4 (pages) and
Phases 5–6 (documents/import) are ordered source-before-tests; Phase 7–9
depend only on earlier shared modules. Every phase leaves `main`-quality
code on the branch: no partial file moves across a phase boundary.

## 5. Execution rules for each split

1. `git status` first; preserve the user's uncommitted files.
2. One file (or one tightly coupled group) per commit. Move code with a
   filesystem move plus `mod`/`pub use` edits; never retype moved code.
3. Diff the moved content: `git diff -M --stat` must show renames with
   near-zero content change; any non-`mod`/`use` hunk is a mistake.
4. Never reorder items unless a `mod` declaration requires it; never
   reformat moved code (`cargo fmt` runs only on newly added lines and
   should produce no diff in moved bodies).
5. Run `cargo check --locked` after each move, and the phase's test set
   before the checkpoint commit.
6. `cargo fmt --check` passes; `cargo clippy --all-targets -- -D warnings`
   must introduce no new warnings (the two pre-existing Round A test
   dead-field warnings in `schedule_api`/`settings_api` are the known
   baseline and are not this plan's scope).
7. Update this document's phase checkboxes only if the plan is explicitly
   revised; do not silently change a split.

## 6. Risks and mitigations

| Risk | Mitigation |
|---|---|
| A re-export is missed and a caller path stops resolving | `cargo check` after every move; `mod.rs` re-exports exactly the old names; integration tests exercise the public `rtwiki_lib` surface |
| `include_str!` fixture path breaks in moved test files | change to `../fixtures/...` in the same commit; `cargo test` compiles every target |
| `mod common;` path breaks in `tests/<suite>/main.rs` | `#[path = "../common/mod.rs"] mod common;` |
| Dead-code warnings when shared test helpers are compiled per binary | `#[allow(dead_code)]` on generic helpers in `tests/common` (already the pattern for `test_logger`) |
| `use super::*` in a moved unit-test module no longer sees an item | `mod.rs` re-exports the full old surface; test module is a child of `mod.rs` |
| Windows long-path limit with deeper folders | max depth is 3 (`features/pages/repo/`), paths stay well under 260 characters |
| Module cycle sneaks in | each design lists its layering; runtime-check with `cargo modules`-style review or a manual dependency pass in review |
| Test count silently changes | per-suite baseline table (§1.3) checked in every phase |
| A split mixes in a logic edit | `git diff -M` review: only `mod`/`use`/path lines may differ from a pure rename |
