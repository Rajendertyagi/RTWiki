# SQLite-native transactional restore for RTWiki — feasibility spike

Date: 2026-12-21 · Host: Windows 11 (NT 10.0.26300), Intel i3-12100, NTFS ·
rustc 1.100.1 · bundled SQLite 3.54.1 (rusqlite 0.43.0 / libsqlite3-sys 0.40.0)
· gate: `cargo test --locked -j 4` in the scratch project → **PASS**
(97 repository unit tests compiled in, 4 crash tests, 13 experiment tests,
1 measurements test).

Question: can RTWiki restore its live database through SQLite's Online Backup
API instead of the current close → move files aside → copy → rollback swap, and
is it safe?

Answer: **yes for the restore itself.** The destination write is one SQLite
transaction: a kill mid-copy or before commit is rolled back by the next open,
a kill after commit is recovered from the WAL, and a fatal step error (disk
full stand-in, page-size mismatch) leaves the original database untouched.
The spike never produced a partially-restored database that could be served.
A committed restore is never reported as a failed one: a checkpoint that
cannot truncate is a separate, non-fatal outcome that startup settles (E13).

---

## 1. How the database was obtained

The three options were evaluated in order:

| Option | Result |
|---|---|
| (a) path-depend on the repo `rtwiki_lib` and start a `DbWorker` | **Rejected.** The lib embeds the Tauri context (`tauri::generate_context!`), which needs the frontend `dist/` directory. `D:\Temp\RTWiki\dist` does not exist, so the lib cannot even compile without first building the frontend *inside the read-only repository*. A full Tauri dependency build was also disproportionate. |
| (b) copy a fresh DB from repo tools/tests | **Rejected.** The only checked-in SQLite file is `src-tauri/tests/fixtures/legacy-bun-backup.sqlite`, a legacy Bun fixture, not the current schema. Tests create databases in temp dirs and delete them; running the repo suite is explicitly forbidden by the task gate. |
| (c) reconstruct the final schema from the migrations | **Chosen.** Instead of re-typing SQL, the repository's migration source is compiled *unmodified* into the scratch crate and run on a fresh file. |

Option (c) is implemented by a directory junction
`rtwiki-restore-spike\repo_src → D:\Temp\RTWiki\src-tauri\src` plus Rust
`#[path = "../../../repo_src/..."]` module declarations. The repository is only
ever read. `run_migrations()` is the repository's own code, so the produced
database has the real 001–017 schema, the real page size (8192), the real
`auto_vacuum = INCREMENTAL`, and WAL mode. `git status` at the end showed one
pre-existing modified docs file; no spike command writes inside the repository.

Dependencies mirror `src-tauri/Cargo.lock`: rusqlite 0.43.0 (`bundled`,
`backup`), tokio 1.53.1, serde_json 1.0.154 (`preserve_order`, as the repo uses
it), chrono 0.4.45, uuid 1.26.1, sha2 0.11.1, thiserror 2.0.21, log 0.4.35,
tokio-util 0.7.19. One deviation: the repo lock pins serde 1.0.229, which is
**yanked** on crates.io, so a fresh lockfile cannot select it; serde 1.0.228 was
used instead.

## 2. Fidelity: what is repository code and what is shimmed

Compiled directly from the repository (unmodified, via `#[path]`):

- `core/db/{pragmas, checkpoint, tx, migrations/*, worker/*}`
- `features/backup/{models/*, validation.rs, backup_service/*, restore_service/*}`

The repository's own unit tests for those modules were compiled too: **97
passed, 0 failed** in the harness.

Shimmed, because they pull the HTTP/Tauri surface: `core::config` (constants
copied verbatim), `core::error` (same variants the compiled code uses),
`core::logging` (same `Logger`/`LogContext`/`SharedLogger` contract, console
sink), `core::remaining_until`, `core::panic_payload_message`,
`core::set_panic_contained`. `features/backup/mod.rs` is a small local file that
declares only the headless modules (no routes, no schedule) and provides the
`backup_gate` re-export the restore service expects.

## 3. Method

The restore under test (the spike's proposal, not production code):

1. Verify the live database **before writing**: it must exist, pass
   `integrity_check`, carry a generation marker and have `_migrations`. The
   destination is opened with `SQLITE_OPEN_READ_WRITE` **without CREATE**, so a
   missing file can never become an empty database.
2. Read the candidate's generation; write a durable journal (atomic temp file +
   fsync + rename) naming the expected and original generations.
3. `sqlite3_backup_init(destination = live connection, source = candidate)`,
   step in bounded chunks, retrying `BUSY`/`LOCKED` only until a deadline.
4. On `SQLITE_DONE` the destination transaction is committed. **The commit is
   recorded durably in the journal first**; only then is
   `wal_checkpoint(TRUNCATE)` run, and its result is reported as a
   `CheckpointOutcome` (`Truncated` / `Busy` / `Failed`) - never as a restore
   error. A restore that committed cannot be reported as failed.

The same pipeline runs with two different destination connections:

- **Path-based (maintenance mode)**: `backup_into_live` opens its own
  connection to the live file. This is the variant measured in §5 and used by
  E1/E7/E8/E9 when no worker is open.
- **Worker job**: `backup_into_live_worker_job` runs the identical
  `restore_into` core inside one `worker.submit`, on the worker's own
  connection: no close, no reopen, no file movement. E1b, E2-E4, E7-E9, E11f
  and E13 run in this mode as well as the path mode.

A *generation* is a marker in the real `settings` table
(`spike.restore.generation`). It stands in for any identity a restored database
could carry: the candidate's generation is compared with the live one after a
crash. The spike's startup classifier then decides: expected generation →
success recorded; original generation → unsuccessful; anything else (missing,
corrupt, unexpected, unreadable) → refuse to serve.

Dataset: 24 pages with revisions and links, 6 attachments of 8 MiB real BLOBs
plus a 2 MiB candidate-only attachment, settings. Live database 50,905,088
bytes; candidate 53,002,240 bytes; 6,470 source pages.

## 4. Experiment results

All rows below are from `cargo test --locked --test crash` and
`cargo test --locked --test experiments` (single-threaded, `--nocapture`).

| # | Experiment | Result | Evidence |
|---|---|---|---|
| E1 | Normal Backup into the live DB | **PASS** | `E1 PASS: pages=6470 rows=174 live_generation=gen-candidate-0002` — after the restore the live logical fingerprint (every user table, every value including BLOBs) equals the candidate's; WAL truncated to 0 bytes; a real `DbWorker` reopened and served the candidate-only page; startup recorded `restored`. |
| E1b | Same pipeline as one worker job (no close/reopen) | **PASS** | `E1b PASS: worker job restored pages=6470 rows=174` — same core, destination = the worker's own connection; checkpoint `Truncated`, WAL 0 bytes, no journal warning, the same worker served the restored generation and the candidate-only page, startup recorded `restored` with no warning. |
| E2 | Kill during the copy | **PASS (both modes)** | `E2 PASS [path]: rolled back; tables=12 rows=172` and `E2 PASS [worker-job]: rolled back; tables=12 rows=172` — child killed by the parent (`TerminateProcess`) at half the pages; the next open recovered the WAL, every table and every attachment BLOB matched the pre-restore digest, startup classified `unsuccessful` with the original generation. |
| E2-cmp | Same kill on the current implementation | **PASS (expected refusal)** | `E2-COMPARE PASS: startup refuses, preserved copy intact; journal=valid stage=copying_candidate worker=Closed pre_restore=Some("rtwiki.pre-restore-2026-12-21T16-38-06-570Zrtwiki.sqlite")` — no live database, half-written `rtwiki.restore-partial`, preserved copy intact with the original BLOBs. |
| E3 | Kill immediately after commit | **PASS (both modes)** | `E3 PASS [path]: generation identified, success recorded` / `E3 PASS [worker-job]: ...` — killed before the checkpoint (WAL non-empty); startup found the candidate generation, recorded `restored`, and the live fingerprint equals the candidate. |
| E4 | Kill before commit, generation already written | **PASS (both modes)** | `E4 PASS [path]: uncommitted WAL (295808 bytes) discarded; original generation kept` and `E4 PASS [worker-job]: uncommitted WAL (328672 bytes) discarded; original generation kept` — the child signals only after finding the candidate generation bytes in the destination WAL; after the kill those bytes were still in the WAL, and the next open discarded them: original fingerprint and generation, classified `unsuccessful`. |
| E5 | Live DB has committed WAL data | **PASS** | `E5 PASS: WAL-only row captured in the snapshot` — the row was absent from the main file bytes and present in the `-wal` bytes; a Backup-API snapshot of the live DB contained it. |
| E6 | Two preserved snapshots | **PASS** | `E6 PASS: journal selects ...\rtwiki.pre-restore-a.sqlite; newer file ignored` — with `a` and `b` both present, the journal-recorded `a` is chosen; a journal naming a missing file returns none (no fallback). |
| E7 | Disk constrained during copy | **PASS (both modes; abandonment path; see caveat)** | `E7 PASS [path] / [worker-job] (SQLITE_FULL simulated with max_page_count=6222): SQLite error SQLITE_FULL: database or disk is full` — after the fatal step the backup handle was finished, the destination transaction rolled back, the live fingerprint was unchanged, startup classified `unsuccessful`, and the database still served. |
| E8 | Busy/locked destination | **PASS (both modes)** | `E8 PASS [path]: the destination stayed busy for 307ms after 332.4707ms` and `E8 PASS [worker-job]: ... 303ms after 322.3559ms` — another connection held `BEGIN IMMEDIATE`; bounded retry, typed `RestoreError::Busy`, no panic; after release the live fingerprint was unchanged. |
| E9 | Page-size mismatch | **PASS (both modes)** | `E9 PASS [path] / [worker-job]: SQLite error SQLITE_READONLY: attempt to write a readonly database` — candidate rebuilt at 4096-byte pages against the 8192-byte WAL destination; exactly the `SQLITE_READONLY` case documented for WAL destinations; live database unchanged. |
| E10 | DbWorker close → restore → reopen | **PASS** | `E10 PASS: close -> restore -> reopen serves the restored data` — real `DbWorker` closed (bounded), restore ran with no connection owning the file, the same handle reopened and served the restored generation and the candidate-only page. |
| E10b | Bare `Connection::restore` as one worker job (extra) | **PASS, narrow** | `E10b PASS (extra): restore as one worker job, no close/reopen` — a single `Connection::restore` inside one `worker.submit`: no close, no file move, the worker served the restored generation afterwards. **It does not exercise the safety pipeline**: no durable journal, no live pre-verification, no generation capture, no bounded busy retry, no post-commit checkpoint handling and no startup classification. It is not evidence for removing close/reopen; E1b, E2-E4, E7-E9, E11f and E13 are. |
| E11 | Generation missing/corrupt | **PASS** | `E11 PASS: (a)-(e) all fail closed` — (a) candidate without generation refused before any journal, (b) live without generation refused before writing, (c) journal + corrupt live generation → `NeedsRecovery`, (d) missing live file → `LiveMissing` and **no empty file created**, (e) empty live file + journal → `NeedsRecovery`, never served. |
| E11f | Worker-job variant refuses an unidentified live database | **PASS** | `E11f PASS: the worker job refuses an unidentified live database` — same refusal as E11b through the worker's connection (`LiveUnverified`), no journal written, the live file kept. E11d's missing-file case cannot run through the worker: starting a worker on a missing database is not a restore question. |
| E12 | `VACUUM INTO` backups remain valid | **PASS** | `E12 PASS: VACUUM INTO backup valid and restorable` — the repository's real `create_backup` wrote the daily slot, `validate_backup_file` accepted it, and it restored through the Backup API into a scratch database with its generation and pages. |
| E13 | Busy checkpoint after the commit | **PASS (both modes)** | `E13 PASS [path] / [worker-job]: busy checkpoint reported after the commit` — a reader held an open read transaction, so `wal_checkpoint(TRUNCATE)` could not truncate. The restore returned `Ok` with `CheckpointOutcome::Busy`, the live generation was still the candidate's, the journal was `committed`, and startup classified `Restored { warning: Some(...) }` - restored with a warning, never failed. Run three times (both modes each time), stable. |

Caveat on E7: a true `ENOSPC` was not exercised (no admin-controlled volume).
`PRAGMA max_page_count` is SQLite's deterministic way to make the pager report
`SQLITE_FULL`. It proves the *abandonment* path (finish → rollback → no
unverified open), not that a real full disk surfaces as `SQLITE_FULL` rather
than an `SQLITE_IOERR` variant.

## 5. Measurements

Same dataset and same starting directory for both modes; candidate in
`data/backups/`. `full` includes candidate validation for the backup mode and
is the whole `perform_restore` for the current mode. Peaks sampled every 2 ms.
Five runs each, each in a fresh process. Run-to-run noise on this desktop is
large, so both captured runs are shown.

Run B (`target/measurements.log`):

| mode | full ms (median) | validation ms | swap ms | peak data-dir bytes | peak working set | peak private bytes |
|---|---:|---:|---:|---:|---:|---:|
| Backup API | 327.3 | 29.5 | 297.9 | 159,227,866 | 12,079,104 | 6,356,992 |
| current implementation | 1,124.5 | — | — | 209,928,505 | 12,247,040 | 6,295,552 |

Run A (earlier, same code and dataset): Backup API median `full` 224.4 ms
(validation 19.3, swap 205.0), peak disk 159,227,866 B, working set
12,058,624 B; current median `full` 813.7 ms, peak disk 209,928,505 B, working
set 12,177,408 B. Baseline directory: database 50,905,088 B + candidate
53,002,240 B.

Raw per-run values (Run B):

- Backup: full 296.9 / 327.3 / 339.1 / 290.9 / 372.4 ms; disk 159,227,866 on
  every run; working set 12,079,104 / 12,075,008 / 12,124,160 / 12,062,720 /
  12,128,256; private 6,578,176 / 6,115,328 / 6,356,992 / 5,992,448 / 6,365,184.
- Current: full 1,124.5 / 1,097.7 / 1,085.0 / 2,106.2 / 1,543.3 ms; disk
  209,928,505 on every run; working set 12,247,040 / 12,328,960 / 12,247,040 /
  12,218,368 / 12,230,656; private 6,295,552 / 6,373,376 / 6,303,744 /
  6,266,880 / 6,295,552.

No performance conclusions are drawn: these are single-machine, debug-build,
five-sample numbers from a noisy desktop.

## 6. What was proven, and what was not

Proven:

- A Backup-API restore into the live file is one SQLite transaction: rollback
  after a mid-copy kill (E2), recovery after a post-commit kill (E3), and
  rollback of a written-but-uncommitted generation (E4) - in both destination
  modes.
- A WAL snapshot taken with the Backup API includes committed WAL-only data
  (E5), and a journal can select exactly one preserved snapshot (E6).
- Fatal step errors abandon cleanly (E7, E9) and lock contention is bounded and
  typed (E8) - in both destination modes.
- The real `DbWorker` can close, restore, reopen (E10), and the full safety
  pipeline can run as one job on the worker's own connection with no close or
  reopen (E1b, and E2-E4/E7-E9/E11f/E13 in worker-job mode).
- Missing/corrupt identity always fails closed; a missing live file is never
  created (E11), and the worker-job variant refuses an unidentified live
  database too (E11f). `VACUUM INTO` backups stay valid and restorable (E12).
- A committed restore whose checkpoint is held busy is not a failure: the
  journal records the commit first, the outcome carries the busy checkpoint,
  and startup reports `Restored` with a warning (E13).

### 6.1 Proven before this revision vs now

| Claim | Before | Now |
|---|---|---|
| Restore as one worker job, no close/reopen | E10b only: a bare `Connection::restore` inside one job - no durable journal, live pre-verification, generation capture, bounded busy retry, post-commit checkpoint handling or startup classification | The same `restore_into` core as the path-based variant runs in worker mode and passes E1b (normal), E2-E4 (kills at half-copy, generation-written and after-commit), E7-E9 (disk-full stand-in, busy destination, page-size mismatch), E11f (unidentified live database) and E13 (busy checkpoint) |
| Busy checkpoint after the commit | Reported as `Err(RestoreError::CheckpointBusy)` although the database was already committed, and the journal still said `copying` | The committed journal record is written first; the checkpoint is a `CheckpointOutcome` (`Truncated`/`Busy`/`Failed`) on a successful outcome, never an error; startup classifies it `Restored { warning }` (E13, both modes) |

Not proven, or out of scope:

- True `ENOSPC` (E7 used `max_page_count`); power-loss/fsync failure (process
  kills, not a machine crash, were exercised); concurrent HTTP traffic during a
  restore; the Tauri restore route, UI, shutdown token and the production
  `perform_restore` inside the full app. The restore service was driven
  headlessly through its public API, and the full repository test suite was
  **not** run (owner gate).
- In worker-job mode only one job was submitted at a time. The worker's queue
  serializes other submits behind the restore by construction, but concurrent
  submits during a restore were not driven.
- The committed-journal write failure branch (`journal_warning`) is reasoned,
  not forced in a test: no experiment makes the atomic journal replace fail
  exactly between the commit and the checkpoint.
- The generation/journal classifier is a spike mechanism: production has no
  generation marker. A `settings` key needs no schema migration, but that is a
  product decision.
- E2-cmp is a behavioural difference, not a defect: the current design
  deliberately refuses to guess and asks a human to recover.

Platform caveats: Windows 11 / NTFS only; process kills used
`TerminateProcess` (no destructors); `GetProcessMemoryInfo` is Windows-only;
timings are debug-build and machine-specific.

## 7. Mechanisms that could be removed from production if adopted

Confirmed against the code in `src-tauri/src/features/backup/restore_service/`
(and the `core/db/worker` it drives):

| Mechanism | Code | Why it exists | If adopted |
|---|---|---|---|
| Moving the live DB and its `-wal`/`-shm` aside | `mod.rs:50` (`PRE_RESTORE_SIDECARS`), `perform.rs:703-712` | SQLite treats a foreign WAL beside a new DB as a hot journal | **Remove** — no file is moved |
| Partial-file copy + fsync + rename | `file_ops.rs:7,45-62,71-73` (`RESTORE_PARTIAL_FILENAME`, `durable_copy`) | Makes the live path old-or-complete, never truncated | **Remove** |
| Rollback renames and reopen-after-rollback | `perform.rs:755-835` | Undoes a half-swap | **Remove** (SQLite rolls back) |
| Pre-restore name/stamp as a crash requirement | `types.rs:119-134` | Name the preserved copy for recovery | **Replace** with an optional Backup-API snapshot (E5) kept as a product feature |
| Startup leftover classification and refusal | `leftovers.rs:35-99,128-283`; `perform.rs:509-564` (`inspect_restore_disk`, `live_database_is_usable`); `perform.rs:326-486` (`settle_finished`, `recover_task_failure`) | A crash can leave no live DB; startup must not migrate an empty one | **Remove** the file-driven part; keep a small generation/journal verdict (E3/E4/E11) |
| Manual recovery paths | `recovery.rs:42-56` (`retry_restore_recovery`), `66-243` (`restore_previous_database`, `ensure_fail_closed_journal`, `unique_pre_restore_path`) | Puts a preserved copy back by hand | **Remove** for crash recovery; a "restore a snapshot" feature can stay |
| Journal file-recovery stages / worker state / settlement | `operation.rs:37-80` (`RestoreStage`, `may_have_changed_files`), `92-115` (`JournalWorkerState`); `perform.rs:200-312`; `gate.rs:169-180,305-309` (swap window) | Records and classifies a multi-step file swap | **Collapse** to operation id + expected generation + verdict |
| Close/reopen the DB worker around the swap | `perform.rs:659-672,809-835` | Windows will not rename an open database | **Remove** only if the restore runs as a fully-pipelined worker job: E1b, E2-E4, E7-E9, E11f and E13 pass in worker-job mode with no close and no reopen. **Keep** for the path-based maintenance variant (E10): those runs have no worker open, so running the path-based restore beside an open worker is unproven. E10b alone is **not** the basis for removal - it proved only that a bare `Connection::restore` runs inside one job, without the journal, live pre-verification, generation capture, bounded retry, post-commit checkpoint handling or startup classification. |

Still needed after adoption: candidate validation (`validation.rs`; E11a), the
backup lease (`backup_gate`), the staging copy (`staging.rs`) unless the
validate-then-copy race gets another answer (the Backup API restarts on
external source writes, so restored bytes could be a newer, unvalidated
version), `VACUUM INTO` backup creation (`backup_service/create.rs`; E12), the
shutdown checkpoint (`core/db/checkpoint.rs`), and the completed-operation
record (`operation.rs:197-273,731-796`) for API idempotency.

For a worker-job design specifically, the pipeline must also write the
committed journal record before the checkpoint and treat a busy or failed
checkpoint as a warning that startup settles (demonstrated by E13), and it
still needs the production generation marker and a startup classifier (the
spike mechanism from E3/E4/E11/E13). The generation marker is a product
decision (§6).

## 8. Reproduce

```powershell
# one-time: read-only junction so the scratch crate can compile the repo source
cd D:\Coding\OpenCode\user\tmp\opencode\rtwiki-restore-spike
cmd /c mklink /J repo_src D:\Temp\RTWiki\src-tauri\src

# the gate (all tests)
cargo test --locked -j 4

# per-group evidence
cargo test --locked --test crash -- --test-threads=1 --nocapture
cargo test --locked --test experiments -- --test-threads=1 --nocapture
cargo test --locked --test measurements -- --nocapture

# keep run directories / enable shim logging
$env:SPIKE_KEEP = "1"; $env:SPIKE_LOG = "1"
```

The dataset is rebuilt deterministically (xorshift bytes, no RNG) under
`target/spike-tmp`; each run directory is deleted unless `SPIKE_KEEP` is set.
