# Plan — Modularity, Test Separation, and Automated File-Size Governance

| Field | Value |
|---|---|
| Status | Commits 1–4 complete (`53d7322..ca82023`); independent audit corrections F1–F7 applied, pending final Gate 5 verification |
| Repository / branch | `Rajendertyagi/RTWiki`, `feature/rust-backend-migration` |
| Baseline commit | `4d5f628` (2026-12-25, Package 1 + Package 2 Groups A & B complete) |
| Scope | Permanent modularity/test-separation governance + zero-behaviour-change refactor of Package 1 and Package 2 (Groups A & B) |
| Behaviour change | **None.** Pure structural modularization, test extraction, and governance enforcement |
| Related documents | [DEVELOPMENT_STANDARDS.md](DEVELOPMENT_STANDARDS.md) §10, [AGENTS.md](../AGENTS.md) §8, [MODULARIZATION_PLAN.md](MODULARIZATION_PLAN.md) (historical 2026-12-17 pass), [RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md](RESTORE_REMEDIATION_CONSOLIDATED_PLAN.md) |

---

## 1. Purpose and Audit Corrections Incorporated

Following completion of Package 1 (`86c1d09`), Package 2 Group A (`47bf15b`), and Package 2 Group B (`4d5f628`), several core Rust files in `restore_service/`, `backup_service/`, `core/db/worker/`, and `desktop/recovery.rs` grew to 770–4,596 lines, mixing production logic with hundreds or thousands of lines of inline `#[cfg(test)]` tests.

Before starting Group C (persistent shutdown coordinator closing F1 + B6), we pause feature work to establish permanent modularity governance and refactor Package 1 and Package 2 (Groups A & B) cleanly without changing behaviour.

All six mandatory corrections from the independent plan audit are built into this plan:

1. **Test inventory verification (not count-only):** Capture the exact baseline test list with `cargo test --locked -- --list` before Commit 2 and diff it before/after every commit. Verify every test name, assertion, fault-injection hook, and synchronization boundary is preserved verbatim.
2. **Explicit restricted visibility:** Converting `foo.rs` into `foo/` changes what `super` resolves to. Every existing `pub(super)` item is explicitly mapped to its original parent scope (for example, `settle_cancelled_spawn` at `core/db/worker/handle.rs:1167`, called by `worker/mod.rs:518,553`, uses `pub(in crate::core::db::worker)`). Re-exports in `mod.rs` remain minimal and identical to the existing public surface; zero private APIs are widened for tests.
3. **Strict, deterministic file-size checker:** Enforce the 500-code-line ceiling across **all** production `.rs`, `.ts`, and `.tsx` files, distinguish test-only files from production files, disallow new exemptions, fail on stale exemptions once resolved, and cover the checker with its own regression tests.
4. **Split large test suites by behaviour:** Any extracted unit test suite larger than ~500 lines is split into behaviour-focused modules under `tests/` (with shared `#[cfg(test)]` helpers) rather than creating new giant `tests.rs` monoliths.
5. **Include `core/db/worker/mod.rs`:** Extract its existing inline `#[cfg(test)] mod tests` (lines 181–630, 450 lines) into `core/db/worker/tests.rs`.
6. **Reconcile live documentation & run `verify-docs`:** Update any live documentation source paths affected by folder conversions, run `bun scripts/verify-docs.ts` on every commit, and leave historical ADR decision text untouched.

---

## 2. Verified Baseline (`HEAD 4d5f628`)

| File | Total Lines | Prod Lines | Inline Test Lines | Action |
|---|---:|---:|---:|---|
| `src-tauri/src/features/backup/restore_service/native.rs` | 4,596 | 1,632 | 2,964 | Split (Commit 4) |
| `src-tauri/src/features/backup/restore_service/ledger.rs` | 2,806 | 1,512 | 1,294 | Split (Commit 3) |
| `src-tauri/src/core/db/worker/handle.rs` | 1,857 | 1,194 | 663 | Split (Commit 2) |
| `src-tauri/src/features/backup/restore_service/reconciliation.rs` | 1,484 | 504 | 980 | Split (Commit 4) |
| `src-tauri/src/features/backup/restore_service/recovery.rs` | 1,241 | 554 | 687 | Split (Commit 4) |
| `src-tauri/src/features/backup/restore_service/gate.rs` | 1,236 | 988 | 248 | Split (Commit 3) |
| `src-tauri/src/features/backup/restore_service/operation.rs` | 1,234 | 1,183 | 51 | Split (Commit 3) |
| `src-tauri/src/features/backup/restore_service/perform.rs` | 1,230 | 1,029 | 201 | **Skip** — legacy path scheduled for deletion in Activation Cleanup |
| `src-tauri/src/features/backup/backup_service/create.rs` | 949 | 574 | 375 | Split (Commit 2) |
| `src-tauri/src/desktop/recovery.rs` | 937 | 340 | 597 | Split (Commit 2) |
| `src-tauri/src/features/backup/backup_service/gate.rs` | 772 | 517 | 255 | Split (Commit 2) |
| `src-tauri/src/core/db/worker/mod.rs` | 630 | 180 | 450 | Extract tests (Commit 2) |
| `src-tauri/src/shell/lifecycle/shutdown.rs` | 335 | 335 | 0 | Cohesive; Group C will extend cleanly |
| `src-tauri/src/shell/lifecycle/start.rs` | 274 | 274 | 0 | Within target |

---

## 3. Permanent Coding & Testing Standards

These rules will be formalized in `docs/DEVELOPMENT_STANDARDS.md` §10 and `AGENTS.md` §8 in Commit 1:

| Rule | Permanent Standard |
|---|---|
| Preferred production module size | 100–300 non-comment, non-blank code lines |
| Cohesion review threshold | > 300 code lines — review cohesion and split by responsibility where appropriate |
| Maximum production file size | 500 code lines, subject only to explicitly grandfathered legacy debt (strictly shrinking) |
| Split criterion | Split by responsibility, never arbitrarily by line count; zero circular dependencies or needless abstraction layers |
| Rust unit tests | Separate feature-local `tests.rs` or `tests/` registered via `#[cfg(test)] mod tests;` (following `backup/schedule/`). Keep only minimal `#[cfg(test)]` fault-injection hooks in production modules |
| Large unit test suites | Split by tested behaviour inside `tests/` (with shared `#[cfg(test)]` helpers) |
| Integration & E2E tests | Keep in `src-tauri/tests/`, frontend `tests/`, and Playwright directories |
| Public interfaces | Minimal and explicit re-exports; never widen private visibility solely for tests |
| Dependencies & architecture | Zero new dependencies; zero SQLite / `DbWorker` / restore architecture changes |

---

## 4. Automated File-Size Regression Checker (`scripts/ci/check-file-sizes.ts`)

- **Scope:** Scans all production `.rs` files under `src-tauri/src/` and `.ts`/`.tsx` files under `src/`.
- **Deterministic code-line counting rule:** Strips blank lines, line comments (`//`, `///`, `//!`), and block comments (`/* ... */`, handling nested Rust block comments safely) while preserving string literals.
- **Test-only classification:** Excludes dedicated test files (`tests.rs`, `**/tests/**/*.rs`, `*.test.ts`, `*.test.tsx`, `*.spec.ts`, `*.spec.tsx`) from the production file ceiling.
- **Inline Rust test detection:** Flags any production `.rs` file containing an inline `#[cfg(test)] mod ... {` block (only `#[cfg(test)] mod tests;` external module declarations and small `#[cfg(test)]` fault-injection helpers are allowed).
- **Ratchet / baseline allowlist:**
  - Records only pre-existing oversized legacy files (and pre-existing inline test modules) with their exact current ceiling.
  - **No new exemptions:** Any unlisted production file > 500 code lines or with an inline test block fails CI immediately.
  - **No growth:** Any grandfathered file exceeding its recorded ceiling fails CI.
  - **Permanent removal:** Any grandfathered entry whose file is now ≤ 500 code lines (and free of inline test modules) fails CI until its exemption is permanently deleted from the allowlist.
- **Self-tests:** `tests/check-file-sizes.test.ts` (run via `bun test`) verifies comment/blank stripping, nested Rust block comments, string-literal safety, inline test block detection, new-file rejection, baseline ceiling enforcement, and stale-exemption failure.
- **CI integration:** Invoked in `.github/workflows/build.yml` (`verify` job) via `bun scripts/ci/check-file-sizes.ts`.

---

## 5. Commit-by-Commit Execution Plan

### Commit 1 — Governance and Automated Enforcement
- Update `docs/DEVELOPMENT_STANDARDS.md` §10 and `AGENTS.md` §8 with the permanent standards in §3.
- Add `scripts/ci/check-file-sizes.ts` (plus its baseline debt map).
- Add `tests/check-file-sizes.test.ts`.
- Wire `bun scripts/ci/check-file-sizes.ts` into `.github/workflows/build.yml`.
- **No Rust production code modified in Commit 1.**

### Commit 2 — `backup_service`, `desktop/recovery`, and `core/db/worker`
- Capture baseline test inventory (`cargo test --locked -- --list`) before editing.
- **`src-tauri/src/features/backup/backup_service/create/`** (replaces `create.rs`, 949 lines):
  - `mod.rs` (~230): `run_backup`, `run_backup_on`, `run_backup_with_bookkeeping`, `create_backup`.
  - `io.rs` (~200): `rename_with_retry` (`pub(in crate::features::backup::backup_service)`), `open_vacuum_connection`, `vacuum_into_slot`, `quick_check_failure`, failure logging helpers.
  - `stage_hooks.rs` (~75, `#[cfg(test)]`): `BackupStageHook`, `StageBarrier`, `install_stage_barrier`, `maybe_pause_at_stage`.
  - `tests.rs` (375): all existing unit tests verbatim.
- **`src-tauri/src/features/backup/backup_service/gate/`** (replaces `gate.rs`, 772 lines):
  - `mod.rs` (~320): `BackupGate` admission, interrupt, shutdown barrier acquisition, waits, `backup_gate()`.
  - `guards.rs` (~180): `BackupGuard`, `BackupShutdownBarrier`, `AdmittedBackupGuard`, `VacuumActivity`, `InterruptGuard` + `Drop` impls.
  - `tests.rs` (255): all existing unit tests verbatim.
- **`src-tauri/src/desktop/recovery/`** (replaces `recovery.rs`, 937 lines):
  - `mod.rs` (~200): `RecoveryChoice`, `RecoveryPrompts`, `RecoveryActions`, `resolve_restore_recovery_loop`, `resolve_restore_recovery`.
  - `prompts.rs` (~140): `NativePrompts`, `ShellActions`, dialog prompt & message helpers.
  - `tests/` (597 split by behaviour): `mod.rs`, `prompts.rs`, `loop_flow.rs`.
- **`src-tauri/src/core/db/worker/mod.rs`** (630 lines):
  - Extract inline `#[cfg(test)] mod tests` (lines 181–630) to `src-tauri/src/core/db/worker/tests.rs` via `#[cfg(test)] mod tests;`.
- **`src-tauri/src/core/db/worker/handle/`** (replaces `handle.rs`, 1,857 lines):
  - `mod.rs` (~260): `DbWorker` public handle API.
  - `lifecycle.rs` (~320): `Transition`, `JoinSettlement`, `StartupSettlement`, startup/shutdown state transitions, `settle_cancelled_spawn` with explicit `pub(in crate::core::db::worker)` visibility.
  - `dispatch.rs` (~310): `WorkerCore` command submission, timeout, interrupt, and busy handling.
  - `maintenance.rs` (~300): `WorkerCore` maintenance/reopen/checkpoint coordination.
  - `tests/` (663 split by behaviour): `mod.rs`, `lifecycle.rs`, `maintenance.rs`.
- Permanently remove all 5 refactored files from the file-size baseline allowlist.

### Commit 3 — Restore Core (`ledger`, `gate`, `operation`)
- **`src-tauri/src/features/backup/restore_service/ledger/`** (replaces `ledger.rs`, 2,806 lines):
  - `mod.rs` (~80): explicit minimal re-exports + `control_ledger_path`.
  - `types.rs` (~250 code): `LedgerStage`, `ExecutionPhase`, `ManifestEntry`, `RestoreOperationRecord`, `ControlLedgerSnapshot`, `ControlLedgerRead`, `LedgerWriteError`.
  - `connection.rs` (~180 code): `open_control_connection`, write-failure latch, SQLite header check, row decoding.
  - `validation.rs` (~260 code): `validate_manifest`, `validate_operation`, `validate_history`, `verify_ledger`, `inspect_control_ledger`.
  - `store.rs` (~280 code): `ControlLedger` struct, `open_existing`, `init_new`, `open`, `write`, `record_accepted`, `update_stage`, `record_preservation`, `record_quarantine`, `find`, `newest_unresolved`, `path`.
  - `settlement.rs` (~220 code): `record_recovery`, `record_terminal`, `record_or_adopt_terminal`, `resolve_terminal`, `record_terminal_where`.
  - `tests/` (1,294 split by behaviour): `mod.rs`, `helpers.rs`, `validation.rs`, `transitions.rs`, `settlement.rs`, `corruption.rs`.
- **`src-tauri/src/features/backup/restore_service/gate/`** (replaces `gate.rs`, 1,236 lines):
  - `mod.rs` (~100): explicit re-exports, `RestoreGate`, `restore_gate()`.
  - `types.rs` (~220 code): `RestoreAdmission`, `RestoreRefused`, `RestoreStillRunning`, `GatePhase`, `GateState`, `GateInner`, RAII guards + `Drop` impls.
  - `admission.rs` (~340 code): restore admission, pre-acceptance release, swap/blocking guards, `#[cfg(test)]` post-slot-release barrier.
  - `shutdown.rs` (~310 code): shutdown admission closure, `ShutdownBarrier`, drain/reconcile helpers.
  - `tests.rs` (248): all existing unit tests verbatim.
- **`src-tauri/src/features/backup/restore_service/operation/`** (replaces `operation.rs`, 1,234 lines):
  - `mod.rs` (~90): explicit re-exports.
  - `state.rs` (~350 code): `RestoreStage`, `JournalWorkerState`, `RestoreSettlement`, `RestoreOperation`, `RestoreOperationStatus`, `BeginRestoreError`.
  - `registry.rs` (~160 code): global `Registry`, `disable_restores`, `live_restore_status`, `ledger_restore_status`.
  - `lifecycle.rs` (~350 code): `begin_restore_operation*`, `accept_restore_operation*`, `finish_restore_operation*`, `settlement_from_terminal_record`.
  - `recovery.rs` (~210 code): `reconcile_interrupted_restore`, `close_worker_for_recovery`.
  - `tests.rs` (51): all existing unit tests verbatim.
- Permanently remove all 3 refactored files from the file-size baseline allowlist.

### Commit 4 — Restore Pipeline & Recovery (`native`, `reconciliation`, `recovery`)
- **`src-tauri/src/features/backup/restore_service/native/`** (replaces `native.rs`, 4,596 lines):
  - `mod.rs` (~210 code): `NativeRestoreOutcome`, `perform_native_restore_with`, `start_native_restore_operation`, `live_generation`.
  - `pipeline.rs` (~310 code): `perform_native_restore_pipeline`, `leased_step`, `verify_page_size_compatibility`, `stage_candidate`, `validate_staged`, `#[cfg(test)]` before-close barrier.
  - `backup_io.rs` (~230 code): `BackupStepOutcome` (`pub(in crate::features::backup::restore_service)`), `BusyTimeoutRestore`, `run_backup`, `backup_to_fresh_file`, SQLite error classifiers, `prove_original`.
  - `maintenance.rs` (~310 code): `MaintenanceInputs`, `MaintenanceOutcome`, `run_maintenance`, `prepare_failed_reopen`, `resolve_maintenance_outcome`.
  - `settlement.rs` (~310 code): `settle_native_outcome`, `spawn_native_restore_for_operation`, `native_restore_task`, `reconcile_lost_lease_settlement`, `refuse_pre_acceptance`.
  - `tests/` (2,964 split by behaviour): `mod.rs`, `helpers.rs`, `pipeline.rs`, `maintenance.rs`, `settlement.rs`, `contention.rs`.
- **`src-tauri/src/features/backup/restore_service/reconciliation/`** (replaces `reconciliation.rs`, 1,484 lines):
  - `mod.rs` (~230 code): `StartupDecision`, `reconcile_startup`, `apply_startup_decision`, evidence helpers.
  - `decision.rs` (~250 code): `decide_startup`, `decide_newest_operation`, `decide_unfinished_recovery`, `decide_unreadable_ledger_with_evidence`.
  - `tests/` (980 split by behaviour): `mod.rs`, `helpers.rs`, `startup.rs`, `recovery_decisions.rs`.
- **`src-tauri/src/features/backup/restore_service/recovery/`** (replaces `recovery.rs`, 1,241 lines):
  - `mod.rs` (~270 code): `RecordedRecovery`, `select_recovery_operation`, `recorded_recovery*`, `recover_recorded_database`.
  - `manifest.rs` (~260 code): `current_live_manifest`, `file_manifest`, `preserve_live_path_files`, `verify_preserved_files`, `quarantine_files`, `verify_manifest`, `restore_snapshot_into`.
  - `tests/` (687 split by behaviour): `mod.rs`, `helpers.rs`, `selection.rs`, `execution.rs`.
- Permanently remove all 3 refactored files from the file-size baseline allowlist and reconcile any live documentation path references (`verify-docs`).

### Gate 5 — Independent Behavioural-Equivalence Audit (Mandatory Before Group C)
- Complete independent audit of Commits 1–4 verifying behavioural equivalence, visibility preservation, and 100% test inventory preservation.
- Run release build and Playwright verification gates after Commit 4.
- Only after audit approval: proceed to **Group C** (persistent shutdown coordinator closing **F1** + **B6**), followed by **Activation Cleanup** (port legacy `backup_restore` tests to `native`, delete `perform.rs` & `RestoreOperation::new`).

---

## 6. Verification Gates (Every Commit)

```text
cargo fmt --all -- --check
cargo check --locked
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
bun scripts/ci/check-file-sizes.ts
bun test tests/check-file-sizes.test.ts
bun scripts/verify-docs.ts
```

Additional mandatory checks on Commits 2–4:
- Exact `cargo test --locked -- --list` inventory diff against the pre-Commit-2 baseline (zero missing tests, zero weakened assertions).
- Empty `git diff -- Cargo.toml Cargo.lock src-tauri/Cargo.toml src-tauri/Cargo.lock`.
- Zero changes to historical ADR decision text.
