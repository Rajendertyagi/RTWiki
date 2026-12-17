# Hardening Pass Plan (Phase 1)

Tight, strictly scoped hardening pass on `feature/rust-backend-migration`, derived from the post-migration audit (`docs/POST_MIGRATION_AUDIT_AND_OPTIMIZATION.md`) and the owner's verified issue list.

## Invariants

- No changes under `src/web` or `src/server`.
- No `cargo-deny`, no license tooling, no enterprise compliance work.
- `mimalloc` stays off.
- All existing public contracts and tests are preserved; `serde_json` `preserve_order` and the hand-written iterative page JSON parser are untouched.
- Pinned crate APIs only (`rusqlite 0.43.0`, `axum 0.8.9`, `tokio 1`, `Tauri 2.12.7`, `utoipa 6.0.0`).
- One phase: fix, verify, audit; no further work until the audit is APPROVED.

## Verified findings (checked against the tree at `0bfb38d`)

| # | Location | Verified issue |
|---|---|---|
| 1 | `src-tauri/src/core/db/pragmas.rs::apply_pragmas` (`:63-75`) | WAL result checked only by `debug_assert_eq!` (`:69`), so release builds accept a non-WAL mode; `foreign_keys`, `busy_timeout` and `synchronous` are set with no readback. |
| 2 | `src-tauri/src/core/db/pragmas.rs::check_integrity` (`:83-97`) | Collects every `PRAGMA integrity_check` row into a `Vec<String>` before judging. |
| 3 | `src-tauri/src/core/db/checkpoint.rs::full_save_to_main_file` (`:41-83`), `core/db/worker/thread.rs` (`:119-133`) | Overwrites the connection's `busy_timeout` with the caller's deadline and restores the hardcoded `BUSY_TIMEOUT_MS`, not the actual prior value. |
| 4 | `src-tauri/src/http/openapi/spec.rs::generate_spec` (`:72`, `:141`) | Silent `unwrap_or_else` fallbacks serve an empty `{}` contract on serialization failure. |
| 5 | `src-tauri/src/lib.rs::run` (`:125-128`) | Production shell depends on the disposable `spike::Cli`; `std::env::args().any(...)` re-checks flags `cli` already parsed (`:126-127`). (The raw-args check in the single-instance callback at `:155` is a different process's argv and stays.) |
| 6 | `src-tauri/src/lib.rs` `CloseRequested` (`:288-381`) | The readiness retry polls with `std::thread::sleep(50ms)` for up to 1500 ms (`:351-372`) instead of waiting on the `close_dialog_ready` signal. Fresh-read `sidecar::close_behavior` semantics must be kept. |
| 7 | `src-tauri/tests/db_spike.rs` (`:89-95`) | Copies only `data/rtwiki.sqlite` with `std::fs::copy`; a live WAL database can be copied inconsistently. |
| 8 | Repo root | Untracked `.tmp_phase2.txt` (5,461 B) and `.tmp_phase3.txt` (5,932 B) remain. |
| 9 | `core/db/checkpoint.rs` (`:41-83`) | `wal_checkpoint(TRUNCATE)` result judged only from `busy`: `(0, -1, -1)` (non-WAL) reads as success, and `log`/`checkpointed` are ignored although a successful TRUNCATE must end at `(0, 0, 0)`. The doc comment claiming `busy_timeout` is ignored is wrong (see below). |
| 10 | `src-tauri/src/lib.rs::install_shell_runtime` (`:111`) | `tauri::async_runtime::set(...)` runs outside `OnceLock::get_or_init`, so a second call panics (Tauri panics when the runtime is set twice); the function is not idempotent as documented. |
| 11 | `src-tauri/Cargo.toml` (`:105-107`), `spike/mod.rs:41-42` | `tracing`, `tracing-subscriber` and `tracing-appender` are declared but unused except the dead `SpikeFileAppender` type alias. |
| 12 | `.github/workflows/{build,windows-build,windows-desktop,windows-smoke}.yml` | `Swatinem/rust-cache@v2` is the only action referenced by a floating tag; every other action is SHA-pinned. Resolved v2 SHA: `e9d7b9f1e587218970671bac74e5511ed9506e6a`. |

**SQLite busy-handler correction (verified against the official `sqlite3_wal_checkpoint_v2` docs).** For FULL/RESTART/TRUNCATE, if the writer lock is not immediately available and a busy-handler is configured, it **is** invoked and retried, and it is also invoked while waiting for readers. It is skipped only when another process holds the checkpoint lock (that case returns `SQLITE_BUSY` without invoking the handler). The earlier statement that `wal_checkpoint(TRUNCATE)` ignores `busy_timeout` is therefore wrong for writer/reader contention, and the doc comments must say so. On successful TRUNCATE, `pnLog` and `pnCkpt` are both zero; a non-WAL database returns `SQLITE_OK` with `pnLog = pnCkpt = -1`.

## Fix plan

### 1. Release-safe WAL check and pragma readback (`core/db/pragmas.rs`)

- Keep the exact order: storage pragmas before WAL, then `foreign_keys`, `busy_timeout`, `synchronous`.
- Concrete rule (single behaviour, no ambiguity):
  - `journal_mode`: after setting WAL, read it back. If it is not `wal` (case-insensitive), return `Err(CoreError::Config("SQLite could not enable WAL journal mode ..."))` in every build profile. WAL is a hard error.
  - `busy_timeout`: set with rusqlite's typed `conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))` instead of formatted SQL.
  - `foreign_keys` (expect 1), `busy_timeout` (expect 5000), `synchronous` (expect `SYNCHRONOUS_FULL`): read back through a small private helper `readback_mismatches(conn) -> Vec<String>`. A mismatch is reported with `log::warn!` naming the pragma and expected/actual values (no user content); it is NOT fatal, matching Bun's silent tolerance while making the failure visible in the log. `apply_pragmas` keeps its `Result<Vec<String>>` signature and the returned vector keeps its existing meaning (stale storage labels only).
- Tests:
  - Forcing a non-WAL mode on an in-memory connection (`Connection::open_in_memory()`; WAL cannot be enabled there) yields `Err`, asserted in a normal (not debug-only) run.
  - `readback_mismatches` returns empty on a correctly applied connection and names `busy_timeout` after tampering (`PRAGMA busy_timeout = 1`).

### 2. Streaming integrity check (`core/db/pragmas.rs::check_integrity`)

- Run `PRAGMA integrity_check(1)` (SQLite stops after N errors) and use `stmt.query_map` to iterate: return `false` immediately on the first non-`ok` row, on a second row, or when there are zero rows; any query error is `false` (unchanged contract).
- Unit tests: healthy database returns `true`; a truncated/garbage file returns `false`; a tampered row stream (multi-row output) returns `false` fail-fast.

### 3. Honest busy-timeout handling (`core/db/checkpoint.rs`, `core/db/worker/thread.rs`)

- `core/db/checkpoint.rs`:
  - Read the current `PRAGMA busy_timeout` before changing it and restore that exact value afterwards (never the hardcoded `BUSY_TIMEOUT_MS`); set it with `conn.busy_timeout(Duration::from_millis(...))`.
  - Judge all three returned integers: failure when `busy != 0`, OR `log < 0 || checkpointed < 0` (non-WAL returns `(0, -1, -1)`), OR `log != 0 || checkpointed != 0` after TRUNCATE (a successful TRUNCATE ends at `(0, 0, 0)` per the SQLite docs).
  - Correct the doc comment: TRUNCATE invokes the busy handler for writer/reader locks; only a concurrent checkpoint lock skips it (SQLite docs, verified).
- `core/db/worker/thread.rs:119-133` already reads and restores the actual prior timeout around `PRAGMA optimize`; keep the comments accurate (verify, no code change expected).
- Keep `FullSaveResult` and the non-fatal shutdown behaviour unchanged.
- Tests: prior timeout is preserved across the call (set 1234, call, read 1234); non-WAL connection returns `ok: false` (covering `(0, -1, -1)`); busy checkpoint still reported as failure; existing shutdown tests green.

### 4. Loud OpenAPI generation (`http/openapi/spec.rs`)

- `generate_spec() -> Result<(Value, String), CoreError>`; no `unwrap_or_else`.
- Full ripple is part of the fix:
  - `http/router.rs::build_router` becomes `Result<axum::Router, CoreError>` (it builds the spec once).
  - `shell/backend/start.rs` propagates it as `BackendError` so a spec failure is a startup failure with a clear message.
  - Every `rtwiki_lib::http::build_router(...)` test call site unwraps (the suites: pages_api, attachments_api, backup_api, backup_restore, contract_sweep, diagram_api, diagnostics_api, import_api, import_contract, http_infra and any others found by grep), and `http/openapi/tests.rs` unwraps the tuple.
- Tests: the success path stays byte-identical to the current output (existing parity tests); no artificial failure test is added for static utoipa data that cannot fail to serialize (the signature is compiler-enforced) — instead the plan states that a failure aborts startup loudly.

### 5. Decouple the shell from the spike CLI (`shell/cli.rs`)

- Current state (Round 1, already done): `Cli` lives in `src-tauri/src/shell/cli.rs`, `shell/mod.rs` exposes `pub mod cli`, `spike/mod.rs` re-exports it, `lib.rs::run` uses it, and `shell/cli.rs` already has 4 CLI tests. This item now changes only the **parsing behaviour** in `shell/cli.rs` and the `lib.rs` call site.
- **Owner decision (supersedes the earlier keep-the-raw-checks resolution):** make parsing itself tolerant so an unknown argument can never wipe a recognised flag, then **remove** the raw `std::env::args().any(...)` re-checks at `lib.rs:126-127`. The single-instance callback keeps its own raw-args check (different process argv).
- The clap `try_parse` path is replaced by the tolerant scan (clap derive/`#[arg]` surface removed or reduced to nothing for this struct); update the stale comments in `lib.rs:121-125` and `shell/cli.rs:1,3-11,34-35` accordingly.
- Token-scan rules (concrete):
  - `--browser` / `--no-open`: set on exact match.
  - Space form `--port <n>` / `--spike-port <n>`: consume the next token only when it exists, is not a known flag, and parses as a `u16` in `1..=65535` (preserving the current `range(1..)`, so `0` is rejected); otherwise do not consume it and leave that option unset.
  - Equals form `--port=<n>` / `--spike-port=<n>`: parse the suffix as a `u16` in `1..=65535`; on success set the option, on failure leave it unset. The value is inside the same token and never consumes the next one.
  - Unknown `--token` (with or without `=`): skip it; for the space form, if the following token is not a known flag and does not start with `-`, skip it too as a possible value.
  - Never discard an already-recognised flag because of a later unknown token.
- Tests (update/replace the existing 4): `--port 8081 --unknown-flag` yields port 8081; `--browser`; `--no-open`; `--browser --unknown-flag` keeps browser mode; `--no-open --unknown-flag` keeps no-open; combined flags; `--port=8081`; `--port 0` rejected (defaults); unknown-only argv yields defaults; and the regression case `--spike-port --port 8081` keeps `--port 8081` (the flag token is never eaten as a value).

### 6. Close-dialog readiness without polling (`lib.rs` `CloseRequested`)

- Add a `std::sync::Condvar` + mutex readiness signal to the shell state (the handler and the retry thread are plain std threads; no Tokio runtime is involved); `close_dialog_ready` sets ready, notifies, and keeps clearing `close_prompt_open` exactly as today.
- Replace the 50 ms sleep loop with a bounded `wait_timeout(1500 ms)` on the same thread; on timeout keep the current safe fallback (log, save geometry, hide to tray).
- Keep the fresh `sidecar::close_behavior` read at the top of the handler.
- Tests: a unit test of the wait/notify helper (ready before wait returns immediately; ready during wait wakes; timeout path bounded). The Tauri event glue stays GUI-only.

### 7. Consistent database copy in the spike (`tests/db_spike.rs`)

- When the source exists, open it read-only (`SQLITE_OPEN_READ_ONLY`) and run `VACUUM INTO` the temp path; keep the synthetic path unchanged for a missing source.
- Test: the spike still passes; additionally assert the copied file opens and its page count is non-zero.

### 8. Repo hygiene

- Delete `.tmp_phase2.txt` and `.tmp_phase3.txt` (untracked scratch files, owner-authorized in this prompt).

### 9. Runtime idempotency, dead dependencies and workflow pin

- `src-tauri/src/lib.rs::install_shell_runtime`: move `tauri::async_runtime::set(runtime.handle().clone())` inside `RUNTIME.get_or_init(...)` so a second call is a no-op instead of a Tauri panic ("runtime already set"). Add a unit test calling it twice.
- `src-tauri/Cargo.toml` (`:105-107`) and `spike/mod.rs:41-42`: remove the unused `tracing`, `tracing-subscriber` and `tracing-appender` dependencies and the dead `SpikeFileAppender` alias (verified: no `tracing::` usage anywhere in `src-tauri/src`). Keep `utoipa-axum` and tower-http's `trace` feature while `tests/spike_server.rs` exercises `spike::build_router`. Update `Cargo.lock` only for the removed crates; `cargo metadata --locked` must pass afterwards.
- `.github/workflows/{build,windows-build,windows-desktop,windows-smoke}.yml`: pin `Swatinem/rust-cache` to `e9d7b9f1e587218970671bac74e5511ed9506e6a # v2` (resolved from `refs/tags/v2`) to match the SHA-pinning of every other action.

## Verification

- `cd src-tauri; cargo test --locked` — all suites green (current baseline after Round 1: 625 passed / 1 ignored; the merged deltas only add).
- `cd src-tauri; cargo metadata --locked --format-version 1` must succeed after the dependency removal.
- `git check-ignore`/grep proof that all four workflows carry the pinned `rust-cache` SHA.
- `bun test` only if a shared contract changed (none expected).
- `bun scripts/verify-docs.ts` if Markdown changed.
- Report the exact diff summary, test counts and the commit hash. No merge into `develop`/`main`.

## Audit gate

SubQ Savant / Iceman loop per the current role assignment: this plan is audited read-only before any coding starts; findings are fixed and re-audited; code follows only after an APPROVED verdict.
