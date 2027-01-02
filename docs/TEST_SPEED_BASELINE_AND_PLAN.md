# Test Speed Baseline and Improvement Plan

Recorded: 2026-12-26 (local Windows workspace, no code changes made for this benchmark).

## Purpose

Capture a reproducible baseline for Rust and Bun tests, identify the slowest areas, and list practical end-to-end speed improvements based on current code patterns and current Rust/Tokio/nextest guidance.

## Baseline

### Rust

Command:

```powershell
Set-Location D:\Temp\RTWiki\src-tauri
cargo test --locked -j 4
```

Result: **54.78s wall**, all visible test binaries `ok`, **0 failed**.

Per-binary timings (from `test result: ... finished in ...`, in run order):

| Time | Passed | Note |
|---:|---:|---|
| 18.73s | 655 | `rtwiki` lib/unit test binary (largest) |
| 0.00s | 0 | empty/filtered binary |
| 0.83s | 24 | integration binary |
| 3.32s | 45 | integration binary |
| 4.99s | 32 | `tests/backup_restore/*` (by count/pattern) |
| 0.11s | 6 | integration binary |
| 4.29s | 16 | `tests/parser_worker.rs` (by count/pattern) |
| 0.33s | 20 | integration binary |
| 0.29s | 17 | integration binary |
| 0.13s | 1 | integration binary |
| 0.13s | 1 | integration binary |
| 0.17s | 1 | integration binary |
| 0.27s | 19 | integration binary |
| 0.83s | 41 | integration binary |
| 0.58s | 19 | integration binary |
| 9.46s | 25 | `tests/lifecycle/*` (by count/pattern) |
| 0.05s | 1 | integration binary |
| 0.17s | 4 | integration binary |
| 0.32s | 19 | integration binary |
| 0.92s | 20 | integration binary |
| 1.69s | 34 | integration binary |
| 0.48s | 13 | integration binary |
| 1.05s | 15 | integration binary |
| 0.07s | 1 | integration binary |
| 0.42s | 23 | integration binary |
| 0.32s | 20 | integration binary |
| 2.16s | 13 | integration binary |
| 0.14s | 7 | integration binary |

### Bun / TypeScript

Command:

```powershell
Set-Location D:\Temp\RTWiki
bun test
```

Result: **51.28s wall**, **2010 pass / 0 fail / 121 files / 8645 expect() calls**.

## Environment note

During a later rerun attempt, the working tree had unrelated uncommitted changes and did not compile (`src-tauri/tests/shell_backend.rs` borrow-after-partial-move around `failure.to_string()` after `failure.ownership` move). The benchmark above is the last clean run.

## Observed hotspots

- **Lifecycle tests (9.46s / 25):** real `Lifecycle::start()` + real `DbWorker` + temp filesystem/runtime setup; real timer waits/timeouts. Some tests intentionally set long schedule intervals to avoid real schedule runs, but still pay startup/shutdown cost.
- **backup_restore (4.99s / 32):** real `DbWorker` startup, temp dirs, backup/restore gate coordination, polling loops (`5-10ms`) and fixed waits (`50ms`/`700ms`/budget cases).
- **parser_worker (4.29s / 16):** real child-process worker (`Command`), idle-timeout sleeps (`~600ms`), repeated `shutdown(Duration::from_secs(5))`, polling loops.
- **Rust lib (18.73s / 655):** many tests incur real SQLite/migration/worker setup cost. This is the largest aggregate bucket.
- **Bun (51.28s / 2010):** many DOM/React tests; React `act(...)` warnings observed in output (noise and potential hidden async timing).

## Improvement plan (prioritized)

### 1) Test runner and scheduling

- Evaluate `cargo nextest` for workspace runs: `cargo nextest run --locked --workspace --all-targets`.
- Why: nextest schedules tests across binaries as separate processes and can reduce long-pole idle time; docs claim up to ~3x in favorable cases (actual gain is workload-dependent).
- Windows caveat: nextest process-per-test can be slower on Windows due to process creation/Defender; benchmark before making it default locally. Keep `cargo test` fallback.
- Add `.config/nextest.toml` profiles (`default`, `ci`) with slow-timeout/terminate-after and JUnit output.
- Use nextest `test-groups` only for tests that truly share external resources (fixed ports, named pipes, global console/state). Do not serialize the whole suite on Windows by default.
- CI: use nextest partition/archive for sharding and machine-readable reports.

### 2) Replace real waits with deterministic synchronization

- Replace fixed sleeps/polls with event-driven primitives (`Notify`, channels, watch/condvar, state wait helpers).
- For async timing tests use `#[tokio::test(start_paused = true)]` and `tokio::time::advance(...)`, then await the task under test before asserting.
- Keep upper-bound timeouts as safety guards, not normal-path delays.
- Keep `#[tokio::test]` default current-thread runtime unless real multi-thread behavior is required.

### 3) Reduce DB setup cost

- Use in-memory SQLite for logic tests that do not require WAL/file/restore behavior.
- For file/WAL/restore tests, copy a pre-migrated template DB per test (or per binary) instead of running full migrations repeatedly.
- Keep isolation via unique temp dirs/DB paths; avoid global mutable DB state.
- Profile top slow lib tests and dedupe expensive fixture setup.

### 4) Suite-specific targets

- **parser_worker:** make idle timeout injectable/configurable in tests; assert retirement by event/state instead of fixed 600ms sleeps; keep a small number of real child-process integration tests.
- **backup_restore:** remove fixed delay padding where gate/watch events already exist; use deterministic barriers over sleeps.
- **lifecycle:** keep a few real startup/shutdown smoke tests; move decision-matrix coverage to pure/state-level tests (`should_prevent_exit`, intent/state transitions) without full lifecycle startup.
- **Bun:** add per-file timing/JUnit to rank slow tests; run safe tests concurrently where Bun supports it; fix `act(...)` warnings to reduce async noise.

## Benchmark matrix (no code edits)

Run on the same machine/state (clean working tree, warm `target/`, no release/Playwright/packaged desktop builds). Record wall time + pass/fail counts.

| ID | What to measure | Command (PowerShell) | Metric to record |
|---|---|---|---|
| R0 | Baseline full Rust tests (already captured) | `cd D:\Temp\RTWiki\src-tauri; Measure-Command { cargo test --locked -j 4 }` | total wall time; per-binary `finished in ...` lines; any slow/hanging test |
| R1 | Compile-only cost | `cd D:\Temp\RTWiki\src-tauri; Measure-Command { cargo test --locked -j 4 --no-run }` | compile/link wall time (isolates build from execution) |
| R2 | Lib tests only | `cd D:\Temp\RTWiki\src-tauri; Measure-Command { cargo test --locked -j 4 --lib }` | wall time; confirms lib is main bucket |
| R3 | Hot integration targets | `cd D:\Temp\RTWiki\src-tauri; Measure-Command { cargo test --locked -j 4 --test lifecycle --test backup_restore --test parser_worker }` | wall time per target |
| R4 | nextest comparison (if installed) | `cd D:\Temp\RTWiki\src-tauri; Measure-Command { cargo nextest run --locked --workspace --all-targets }` | wall time vs R0; slow tests; Windows process overhead |
| R5 | nextest slow-test report (CI-style) | `cd D:\Temp\RTWiki\src-tauri; cargo nextest run --locked --workspace --all-targets --profile ci` | slow tests/timeouts/JUnit (after adding `.config/nextest.toml`) |
| R6 | Single-test repro for hangs | `cd D:\Temp\RTWiki\src-tauri; Measure-Command { cargo test --locked --lib <name> -- --nocapture }` | confirms fix; no >60s stall |
| B0 | Bun baseline (already captured) | `cd D:\Temp\RTWiki; Measure-Command { bun test }` | wall time, pass/fail/files/expect() |
| B1 | Bun hotspot ranking | `cd D:\Temp\RTWiki; bun test --reporter=junit --reporter-outfile=./.tmp/bun-junit.xml` | slowest files/tests from JUnit (or console timing) |

## Local constraints / notes

- Do **not** run Playwright, release builds (`cargo test --release`), or packaged desktop builds locally on the user's PC; heavy verification belongs on GitHub Actions.
- On Windows, nextest process-per-test can be slower due to process creation/Defender; keep `cargo test` as fallback and benchmark before adopting.
- Exclude `src-tauri\target\` from Windows Defender/indexing when measuring locally (reduces compile/link/file-scan noise).
- Prefer targeted runs while iterating; run full matrix only when needed.

## Suggested next measurements

1. Capture R1/R2/R3 on the same warm machine to split compile vs execution cost.
2. Compare R0 vs R4 (nextest) on Windows before choosing default runner.
3. Add `.config/nextest.toml` with `slow-timeout`/`terminate-after` and capture R5 in CI.
4. Capture B1 to rank Bun slow files.
5. Record before/after per target after each optimization (lib, lifecycle, backup_restore, parser_worker, Bun).

## References

- cargo-nextest benchmarks: https://nexte.st/docs/benchmarks
- cargo-nextest how it works: https://nexte.st/docs/design/how-it-works/
- cargo-nextest Windows notes: https://nexte.st/docs/installation/windows/
- cargo-nextest partitioning: https://nexte.st/docs/ci-features/partitioning/
- cargo-nextest JUnit: https://nexte.st/docs/machine-readable/junit/
- cargo-nextest running/options: https://nexte.st/docs/running/
- Tokio `#[tokio::test]` (current-thread default, `start_paused`, flavors): https://docs.rs/tokio/latest/tokio/attr.test.html
- Rust Book - controlling tests / parallelism: https://doc.rust-lang.org/book/ch11-02-running-tests.html
- Rust testing best practices: https://rust.codeguides.io/testing/best-practices/
- SQLite in-memory test isolation pattern: https://mattrighetti.com/2025/02/17/rust-testing-sqlx-lazy-people.html

## 2026-12-26 Package 3 close-out (local-safe audit)

### Local-safe check results

| Check | Result | Wall time / notes |
|---|---|---:|
| unx biome check --error-on-warnings (scoped split files + restore tests) | PASS (0 errors, 0 warnings) | 38ms (Checked 18 files) |
| un scripts/ci/check-file-sizes.ts | PASS | 568 production files, 70 gated Rust test files, 81 legacy entries |
| un run typecheck | PASS | exit 0 |
| un test tests/backup-restore-transport.test.ts tests/restore-operation.test.ts tests/restore-status-banner.test.ts | PASS (81 pass / 0 fail) | ~2.1-2.3s |
| un run format:check | PASS after formatting src/web/features/settings/backup-panel.tsx (P3-adjacent formatting drift from split context) | 0.64s failing run, then pass |
| un run lint | FAIL (pre-existing, not P3) | 0.68s; 14 errors in untouched files (src-tauri/frontend-dist/index.html, page-history-panel.tsx unused import, mermaid/tab-strip/customization CSS rules) |
| un test --reporter=junit --reporter-outfile=.tmp/bun-junit.xml (full) | FAIL (3 fails / 2062 pass / 2065 tests / 123 files / 8888 expect()) | 19.46s wall |
| cd src-tauri && cargo test --locked -j 4 | FAIL initially (1 P3 regression), fixed and re-verified | 87.2s wall (includes compile); contract_sweep target 0.12s |

### Failure Matrix

| Suite | Test / Spec / File | Exact Failure / Error | Category (P3 Regression / Pre-Existing / Flake-Timeout) | Root Cause | Concrete Fix |
|---|---|---|---|---|---|
| Rust contract sweep (cargo test --locked -j 4) | contract_sweep::deferred::sweep_deferred_routes_answer_bun_not_found / src-tauri/tests/contract_sweep/deferred.rs | POST /api/backup/restore (Phase 8): error body must carry a string error: {"ok":false,"reason":{"kind":"invalid-shutdown-token","message":"Invalid shutdown token"}} | P3 Regression | Package 3 restore preflight refusals returned structured {ok,reason} but dropped the top-level string error expected by the generic contract-sweep envelope/assertion and older restore callers. | Added top-level error: message to estore_preflight_refusal() in src-tauri/src/features/backup/routes.rs and updated the restore contract-sweep assertion to the full structured refusal. Re-verified with cargo fmt --check and cargo test --locked -j 4 --test contract_sweep (6 pass). Committed as 628958f. |
| Bun full test | 	ests/restart-design.test.ts > "validates the port is a user port" | expect(received).toContain(expected); expected (1024..=65535).contains(&port) not found in src-tauri/src/desktop/backend.rs | Pre-Existing (test/design drift, not caused by split) | Design-string test expects an inline port-range guard string that is no longer present in ackend.rs; not touched by Package 3 split commits. | Update the test or reintroduce/relocate the explicit guard in a dedicated Rust-side validation path; confirm intended ownership before changing code/test contract. |
| Bun full test | 	ests/restart-design.test.ts > "refuses to restart a borrowed server" | Same assertion style (expected borrowed-server refusal string/guard absent in current ackend.rs text) | Pre-Existing (test/design drift, not caused by split) | Design-string test no longer matches current backend module structure; not touched by Package 3 split commits. | Align test with current restart guard implementation/location or restore explicit guard with a unit/integration assertion. |
| Bun full test | 	ests/theme-consumers.test.ts > "Phase 3 — unauthorized blue > finds no blue outside the Phase 3 allowlist" | src/web/features/backup/restore-status-banner.tsx: color="blue" | Pre-Existing P3-era debt (present before split; not introduced by split) | Restore status banner uses Mantine color="blue" outside the Phase 3 allowlist; line existed before the split refactor. | Replace with an allowed/theme-tokenized status color or add an explicit owner-approved allowlist entry; verify visual intent. |
| Bun lint | src-tauri/frontend-dist/index.html, src/web/features/page-history/page-history-panel.tsx, src/web/features/rich-editor/blocks/mermaid-block.module.css, src/web/features/tabs/tab-strip.module.css, src/web/theme/customization.css | 14 Biome lint errors (useTemplate, 
oImportantStyles, 
oUnusedImports, 
oDescendingSpecificity) | Pre-Existing (unrelated) | Untouched files / generated frontend-dist / existing CSS debt. | Handle in a separate cleanup; do not mix with Package 3 restore split. |
| CI (latest) | Build and Package run 52002660179 (ix(restore): format backup panel after restore split) | In progress at audit time | Pending | CI still running when audited. | Check final result; if red, classify log-failed lines into this matrix. |

### Speed & Lean-CI Optimization Matrix

| Suite / Target | Current Time | Bottleneck | Optimization | Expected Gain | Risk / Effort |
|---|---:|---|---|---:|---|
| Playwright (.github/workflows/build.yml, rowser-tests) | CI-time dominant (105 .pwspec.ts, workers: 1, serial; in-job desktop build/setup) | Serial execution + repeated build/setup cost; single long feedback loop | Split desktop build into uild-desktop artifact job; run Playwright with 4-6 shards (--shard=n/total) on cached Chromium; keep PR fast smoke subset and run full visual matrix on push/nightly/manual. | Large (roughly near-linear with shard count for test execution; lower queue-to-signal time) | Medium risk (shard balancing/flakes) / Medium effort |
| Playwright local-safe policy | N/A locally (forbidden) | Running Playwright locally is heavy/unstable on this PC | Keep Playwright only in GitHub Actions; use targeted Bun/Rust tests locally. | Avoids local machine stalls | Low / Low |
| Rust cargo test --locked -j 4 (whole workspace) | 87.2s wall observed (includes compile/link; contract_sweep itself 0.12s) | Compile/link dominates small suites; integration tests may pay DB/migration/setup repeatedly | Use cargo test --no-run/--lib split for diagnosis; add cargo-nextest profile in CI after Windows benchmark; cache/partition by test binary; reuse in-memory SQLite or template DB copy for DB-heavy tests. | Medium (better CI parallelism/reporting; lower rerun cost) | Medium / Medium |
| Rust twiki lib / lifecycle / ackup_restore / parser_worker | Not fully isolated in this run; ackup_restore-adjacent contract sweep 0.12s; full suite compile-dominated | Real SQLite/migrations, timer waits, worker idle timeouts, notify/watch coordination | In-memory SQLite / template DB copy for isolated DB tests; 	okio::time::pause/advance for timer paths; Notify/watch barriers instead of sleeps; injectable worker idle timeouts; measure  01_initial migration baseline and reuse pre-migrated fixtures where safe. | Medium-High for hot integration targets | Medium (timing sensitivity) / Medium |
| Bun full suite (un test) | 19.46s wall, 2065 tests, 123 files | Slowest files are render/markdown/DOM-heavy; warnings/noise hide real regressions | Prioritize top slow files: 	ests/diagram-render.test.ts (4.84s), code-note-workspace.test.ts (1.68s), markdown-render.test.ts (1.38s), sidebar-filter-expansion.test.ts (1.36s), markdown-frontmatter.test.ts (1.03s). Reduce DOM mounts, reuse fixtures, split pure parse/render logic from React-mount tests, clean ct(...) warnings. | Medium (5-8s plausible with hotspot work) | Low-Medium / Medium |
| Bun targeted restore suite | ~2.1-2.3s for 81 tests | Focused but still mounts/hook orchestration | Keep as PR/local confidence gate; avoid full Bun run when only restore split changed. | Fast feedback (already good) | Low / Low |

### Bun slowest files (JUnit, 2026-12-26 run)

| File | Time (s) | Tests |
|---|---:|---:|
| 	ests/diagram-render.test.ts | 4.837 | 56 |
| 	ests/code-note-workspace.test.ts | 1.679 | 5 |
| 	ests/markdown-render.test.ts | 1.378 | 249 |
| 	ests/sidebar-filter-expansion.test.ts | 1.364 | 10 |
| 	ests/markdown-frontmatter.test.ts | 1.030 | 49 |
| 	ests/markdown-columns-styles.test.ts | 0.795 | 16 |
| 	ests/code-editor-seams.test.ts | 0.736 | 4 |
| 	ests/inline-comments.test.ts | 0.661 | 63 |
| 	ests/markdown-columns-children.test.ts | 0.596 | 42 |
| 	ests/settings-workspace-load-errors.test.ts | 0.525 | 9 |
