# Restore-operation ledger spike

**Question:** for RTWiki's restore operation ledger, is a hardened unified JSON
ledger (one file replacing `restore-journal.json` + `restore-operations.json`)
or a minimal SQLite control database (one operation table, short-lived
connections, no extra worker) the better final design?

**Verdict: SQLite control database.** The owner's preference and the evidence
agree, but the reasons below are what decide it, not the preference.

This spike lives entirely outside the repository, at
`D:\Coding\OpenCode\user\tmp\opencode\rtwiki-ledger-spike`. The repository was
read-only throughout.

---

## 1. What exists today (read before designing)

From `src-tauri/src/features/backup/restore_service/operation.rs`:

- The journal and the completed-id history are **two** files
  (`restore-journal.json`, `restore-operations.json`), each written by the same
  helper `replace_file_atomically` (`:170-176`): write the temp file,
  `sync_all`, `rename` over the destination.
- `std::fs::rename` on Windows is `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`
  **without** `MOVEFILE_WRITE_THROUGH`. The code comments claim a crash leaves
  "either the previous complete record or the new one, never a torn file"; that
  is a claim about NTFS metadata behaviour, not something the code enforces.
- Duplicate IDs are refused by scanning the bounded completed list under the
  registry mutex (`:641-683`), and a history that cannot be read refuses all
  further restores (`:668-671`).
- The journal is removed once the completed id is durable (`:500-509`), so the
  two records alternate as the authority.

The plan (`docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md`, P1.4 and
P2.1, `:337-398`, `:639-642`) requires: durable acceptance before the 202, a
versioned journal outside the SQLite file, duplicate-ID rejection, a status
endpoint that works while SQLite is closed, and fail-closed startup when the
files may have changed. It does not choose between JSON and SQLite.

## 2. Method

Two ledgers implement one semantic contract (`src/model.rs`: stage machine,
payload invariants, `Ledger` trait):

| Option | Implementation |
| --- | --- |
| JSON | `src/json_ledger.rs`: envelope with schema version, monotonic sequence and FNV-1a checksum; three write protocols - `RenameOnly` (today's primitive), `RenameWithBackup` (previous file copied to `.bak`, flushed, then rename), `DualSlot` (two fixed slots, write the inactive one in place, flush, pick the highest valid sequence on open). External exclusive lock file via `std::fs::File::lock` (LockFileEx). |
| SQLite | `src/sqlite_ledger.rs`: one table `operations` (id PRIMARY KEY, stage, generations, timestamps, history JSON), `journal_mode` DELETE or WAL, `synchronous=FULL`, 5 s busy timeout, **one short-lived connection per call**, one `BEGIN IMMEDIATE` transaction per mutation. No worker, no second long-running connection. |

Evidence types, kept separate because they prove different things:

1. **Process-kill tests** (`tests/process_kill.rs`): a child process writes
   forever, the parent kills it at a pseudo-random moment, then reopens and
   verifies. A killed process keeps the OS page cache, so this proves
   process-crash behaviour only.
2. **Simulated power loss for the JSON protocols** (`src/sim.rs`,
   `tests/power_loss.rs`): the ledger's durable I/O is recorded as an ordered
   log (write/flush/rename) on a simulated inode-based disk. For every crash
   point, every allowed on-disk state is replayed: each unsynced 512-byte
   sector write may be present or absent independently, each length update may
   be present or absent, each directory operation may be present or absent
   (applied only when its paths exist), and a flush makes earlier writes to that
   file durable and nothing else. Recovery runs on each state and must return a
   complete recorded state or fail closed - never a state that never existed.
   This is a **superset** of NTFS's journaled metadata ordering, so a pass is
   strong evidence and a failure is "not provable from user mode", not proof
   of corruption.
3. **SQLite crash recovery** (`tests/sqlite_recovery.rs`): the same child
   commits a 4 MiB blob in a loop; the parent kills it and checks that a real
   hot journal/WAL was left, then reopens and asserts `integrity_check` and the
   atomicity invariant (`a = b`, full blob length). SQLite's internal I/O
   cannot be routed through the JSON replay harness without a custom VFS, so
   this plus SQLite's documented protocol is the SQLite evidence.

A durable baseline is assumed for the replay: the ledger and main database
files already exist (created at first run, long before a restore), so the
replayed window is the restore's own I/O. The first-ever creation of the files
is outside the window and is discussed in §9.

## 3. Durability matrix

| Property | JSON rename-only | JSON rename + backup | JSON dual-slot | SQLite control DB |
| --- | --- | --- | --- | --- |
| Durable acceptance before 202 | temp flushed, then rename | temp flushed, backup flushed, then rename | slot flushed in place | `COMMIT` with `synchronous=FULL` |
| Atomic commit primitive | `MoveFileExW(REPLACE_EXISTING)` | rename, with old copy fallback | sequence + checksum, inactive slot | SQLite rollback journal / WAL |
| Duplicate operation ID | scan under external lock | same | same | `PRIMARY KEY` |
| Recovery after crash | custom: main or temp | custom: main, backup or temp | custom: highest valid slot | engine, automatic |
| Directory-entry dependency after baseline | every persist (rename) | every persist (rename) | none (in-place writes) | journal create/delete |
| Explicit syncs per persist | 1 | 2 | 1 | 2 (+ journal unlink) |
| Multi-process safety | external lock file | external lock file | external lock file | built in |
| Extra code we own for durability | envelope + recovery + lock | more of it | envelope + recovery + lock | SQL only |

## 4. Simulated power-loss results (JSON)

`cargo test --locked --test power_loss -- --nocapture`. The ledger scenario is
one restore: accept, validate, fail. The generation scenario walks the full
stage path to `committing`, commits the main database generation, then records
the terminal stage.

| Protocol | Ledger scenario: crash points / states | Recovered a complete state | Fail closed | **Wrong** |
| --- | --- | --- | --- | --- |
| rename-only | 16 / 96 | 96 | 0 | **0** |
| rename + backup | 25 / 208 | 208 | 0 | **0** |
| dual-slot | 10 / 22 | 22 | 0 | **0** |

| Protocol | Generation scenario: crash points / states | Main DB restored -> success | Main DB original -> unsuccessful | Fail closed | **Unsafe decision** |
| --- | --- | --- | --- | --- | --- |
| rename-only | 49 / 1241 | 389 | 754 | 98 | **0** |
| rename + backup | 77 / 3261 | 1055 | 2134 | 72 | **0** |
| dual-slot | 33 / 94 | 18 | 70 | 6 | **0** |

Reading:

- No protocol ever recovered a state that was never recorded. Under the
  adversarial metadata model, every recovered record was exactly the in-memory
  record with that sequence number.
- The rename protocols have 10-35x more possible crash states than dual-slot,
  because every rename is an unsynced directory operation while dual-slot's
  writes are all in place. Dual-slot has the smallest crash surface and no
  directory dependency at all.
- The fail-closed decisions in the generation scenario are contradictions the
  decision layer must not guess through, e.g. the main database at generation
  11 while the recovered ledger is still the *previous* operation's failed
  record. That is the mandated fail-closed outcome, not a data loss.

## 5. The three generation-reconciliation cases

`src/reconcile.rs::decide(main_generation, record)`:

| Main DB generation | Ledger record | Decision |
| --- | --- | --- |
| `generation_after` (restored) | in progress (`accepted` ... `committing`, `rolling_back`) | `RecordSuccess` |
| `generation_before` (original) | in progress | `UnsuccessfulRestore` |
| neither | any | `FailClosedRequireRecovery` |
| `generation_after` | `failed` / `needs_recovery` | `FailClosedRequireRecovery` (contradiction) |
| `generation_before` | `succeeded` | `FailClosedRequireRecovery` (contradiction) |

Verified two ways:

1. Exhaustively over all 11 stages x {before, after, unknown}
   (`cargo test --locked --lib reconcile`).
2. With real killed processes for **both** ledgers
   (`cargo test --locked --test reconcile_crash -- --nocapture`): the child
   accepts an operation, reaches `committing`, then pauses before or after
   writing the main database generation; the parent kills it and reconciles:
   - JSON and SQLite, pause after main commit: generation 11, ledger
     `committing` -> `RecordSuccess`;
   - JSON and SQLite, pause before main commit: generation 10, ledger
     `committing` -> `UnsuccessfulRestore`;
   - generation forced to 99 -> `FailClosedRequireRecovery` for both.
3. The same cases occur across every replayed crash state in §4 with **zero
   unsafe decisions**.

## 6. Process-kill results

`cargo test --locked --test process_kill -- --nocapture`: 25 kills (5 per
backend), each followed by recovery, invariant validation, duplicate-ID
refusal and a fresh accepted operation that survives a reopen.

| Backend | Kills that landed inside a durable write |
| --- | --- |
| JSON rename-only | 2 / 5 |
| JSON rename + backup | 5 / 5 |
| JSON dual-slot | 0 / 5 detected externally (torn slot not detectable without decoding both slots) |
| SQLite DELETE | 4 / 5 |
| SQLite WAL | 4 / 5 |

Every kill recovered, `integrity_check` was `ok` for SQLite, and no ledger
violated its invariants. As expected, this test does not separate the designs:
a process kill leaves the page cache intact.

## 7. SQLite hot-journal / WAL recovery

`cargo test --locked --test sqlite_recovery -- --nocapture`:

- DELETE: 6 / 6 kills left a hot journal.
- WAL: 6 / 6 kills left a WAL.
- Every reopened database: `integrity_check` = `ok`, no half-applied
  transaction (`a = b`, blob length intact), and a new write succeeded.
- No equivalent test exists for JSON: its crash states are replayed in §4
  instead.

## 8. Cost at the retention bound (64 terminal operations)

Measured on this machine, debug build, 40 durable persists per backend
(`cargo test --locked --test bench -- --nocapture`). These are fsync-bound
numbers; they indicate relative cost, not portable throughput.

| Backend | mean | p50 | p95 | On-disk |
| --- | --- | --- | --- | --- |
| JSON rename + backup | 5.78 ms | 5.75 ms | 7.51 ms | 11.1 KB + 11.2 KB backup |
| JSON dual-slot | 3.02 ms | 2.85 ms | 5.41 ms | 11.2 KB + 11.1 KB |
| SQLite rollback journal | 3.21 ms | 3.05 ms | 4.44 ms | 12.3 KB database |
| SQLite WAL | 4.27 ms | 4.04 ms | 5.84 ms | 12.3 KB database |

All are within a factor of ~2. WAL is *slower* here because short-lived
connections checkpoint on every close; WAL's advantage needs a long-lived
connection, which the "no extra worker" requirement rules out. The JSON
backup protocol pays a second full-file flush per persist.

## 9. Complexity rubric (total production complexity)

| Dimension | JSON unified (dual-slot, the best JSON) | SQLite control DB |
| --- | --- | --- |
| Ledger implementation lines (non-test) | 321 (`json_ledger.rs`, of 352) | 285 (`sqlite_ledger.rs`, of 310) |
| Custom durability protocol we own | 129 lines: envelope 39, recovery 48, persist 42 | 0 (SQL statements only) |
| Recovery paths we own | candidate scan + per-strategy selection + checksum/schema validation | 0 (engine) |
| Platform-specific branches in our code | 0 `cfg(windows)`; behaviour still depends on `MoveFileEx`/`LockFileEx` semantics | 0; delegated to SQLite's Windows VFS |
| Platform assumptions we must document | rename durability, directory entries, lock semantics | SQLite's documented protocol |
| Sync points per persist | 1 | 2 + journal metadata |
| Synchronization primitives | 1 external exclusive file lock (held for the ledger's lifetime) | SQLite locks + busy timeout |
| Direct runtime dependencies | serde, serde_json | rusqlite, libsqlite3-sys (bundled SQLite C, needs a C compiler at build time) |
| Schema/versioning maintenance | hand-rolled `schema_version` inside the envelope; serde evolution | SQL schema + `PRAGMA user_version` |
| Multi-process correctness | ours (lock file) | engine |
| Files added to `data/` | 2 slots + lock file | 1 database (+ journal/WAL while open) |
| Evidence harness required to trust it | 607 lines (`sim.rs`) + 69 test lines | 72 test lines (hot journal/WAL) |
| Who maintains the crash protocol | RTWiki | SQLite |

Line counts are file lengths; "custom durability protocol" is the exact span of
`encode`/`decode` (`json_ledger.rs:72-110`), `recover` (`:112-159`) and
`persist` (`:199-240`).

This is the rubric the owner asked for: the second row is the decisive one.
Both options are the same order of magnitude in lines; they differ in *whose*
code the durability depends on and how many platform assumptions RTWiki must
keep true forever.

## 10. Portable-backup implications

The backup service backs up the main database with `VACUUM INTO`; the ledger
is a recovery marker, never user content, and must be **excluded** from
backups in both designs. Restoring an old backup then leaves a newer ledger
beside an older database - which is exactly what the generation check exists
for: it fails closed rather than guessing.

**JSON (dual-slot).** `data/` gains `restore-ledger.0.json`,
`restore-ledger.1.json` and `restore-ledger.lock` (0 bytes). A user copying
`data/` while RTWiki runs gets both slots; at most one is the newest complete
state and recovery picks it by sequence number. There are no sidecars and no
hot state. If a copy catches a torn slot, the other slot is complete. The lock
file is inert in a copy.

**SQLite control DB.** `data/` gains `restore-control.sqlite`; while a write or
checkpoint is open it is accompanied by `-journal` (DELETE) or `-wal`/`-shm`
(WAL). A file-level copy of `data/` while the app runs can miss those sidecars,
so a copied control DB may be stale or hot - it is still consistent when
opened, but it may not reflect the last operation. After a clean close, DELETE
mode leaves one 12 KB file and nothing else. Never copy the database file alone
while it is open; use SQLite's backup API or copy it with its sidecars.

Because WAL leaves sidecars, is slower with short-lived connections (measured),
and adds no concurrency this single-restore design needs, the SQLite option
should use the **rollback journal** (`journal_mode=DELETE`), `synchronous=FULL`.

## 11. Proven vs not proven

Proven in this spike:

- Under the adversarial replayed model, no JSON protocol ever recovered a state
  that had not been recorded; dual-slot recovered 22/22 states in the ledger
  scenario and never needed manual recovery there.
- Generation reconciliation never contradicted the generation on disk, in the
  replay (0 unsafe decisions across 4596 states) or with real killed processes.
- Real process kills recover with valid invariants and preserved duplicate-ID
  guards for JSON (3 protocols) and SQLite (DELETE and WAL).
- SQLite recovered from 12/12 real hot journal/WAL states atomically.
- The measured persist costs and on-disk sizes in §8.

Not proven / not tested:

- **A true power cut.** No VM or admin reboot was available. The replay models
  logical I/O reordering, not disk firmware caches, sector remapping or a
  failing drive.
- **Directory-entry durability on Windows for either option.** Microsoft
  documents `MoveFileEx` write-through for copy-and-delete, and
  `FlushFileBuffers` does not explicitly promise the replacement directory
  entry. SQLite does not close this either: its Windows VFS syncs only the file
  handle (`sqlite3.c:51386`, `winSync` -> `FlushFileBuffers`), while its Unix
  VFS fsyncs the directory (`sqlite3.c:44601`, `:47510`) - from the pinned
  `libsqlite3-sys 0.40.0` source. Both options therefore rest on NTFS metadata
  journaling for file creation/renaming; neither is *provably* safe from user
  mode.
- **SQLite's internal I/O through the replay harness.** That would need a
  custom VFS; not attempted. Its evidence is the vendor protocol plus §7.
- **Hardware behaviour of `FlushFileBuffers`** on the actual disk.
- Multi-writer contention beyond the lock (two simultaneous restores are
  refused by RTWiki's gate anyway).
- Release-mode timings; §8 is a debug build on one machine.

## 12. Recommendation

**Use the minimal SQLite control database**, with these constraints:

- One table, `PRIMARY KEY` operation id, `PRAGMA user_version` for the schema,
  unknown versions refused (no compatibility layer).
- `journal_mode=DELETE`, `synchronous=FULL`, `busy_timeout`, short-lived
  connections only - no worker, no long-lived connection.
- Keep it outside the database being replaced, exclude it (and any
  `-journal`/`-wal`/`-shm`) from backups, and document it in ADR-005's layout.
- On startup, reconcile the main database generation with the ledger exactly as
  in §5; fail closed when neither matches.
- Keep the stage machine and payload invariants (`src/model.rs`) as the
  semantic contract, so the storage can change without changing behaviour.

Reasons, in order of weight:

1. **The durability protocol is SQLite's, not ours.** The owner's instruction
   to prefer standard library/database guarantees over custom persistence is
   decisive: the JSON option needs 129 lines of custom protocol plus a lock
   file plus a 607-line replay harness to justify it, and every future schema
   change must preserve its invariants.
2. **Recovery is automatic and vendor-maintained.** 12/12 real hot states
   recovered atomically; the JSON alternative's recovery is code we own.
3. **Multi-process safety and duplicate prevention come free** (`PRIMARY KEY`,
   SQLite locks) instead of an external lock file and a scan.
4. **The crash-replay evidence does not favour JSON.** All JSON protocols
   passed, but the rename protocols expose 10-35x more crash states, and even
   dual-slot's protocol is ours to keep correct.
5. **Performance is a wash** (3.02 ms JSON dual vs 3.21 ms SQLite DELETE), so it
   cannot rescue the JSON option.
6. The JSON option's real advantages - human-readable state, no C dependency,
   no sidecars - are small here: RTWiki already ships bundled SQLite, and the
   ledger is machine state, not something a user reads.

The JSON ledger would win only if the product wanted zero C dependencies or
human-editable recovery state; neither is true of RTWiki.

## 13. Reproducible commands

```powershell
cd D:\Coding\OpenCode\user\tmp\opencode\rtwiki-ledger-spike
cargo test --locked
cargo test --locked --test power_loss -- --nocapture     # crash-state replay (§4)
cargo test --locked --test reconcile_crash -- --nocapture # three generation cases (§5)
cargo test --locked --test process_kill -- --nocapture   # process kills (§6)
cargo test --locked --test sqlite_recovery -- --nocapture # hot journal/WAL (§7)
cargo test --locked --test bench -- --nocapture          # persist cost (§8)
cargo test --locked --lib                               # stage machine, pruning, envelope
```

The spike pins `rusqlite 0.43.0` (bundled) and `serde_json 1.0.154`, the same
versions as the repository's lockfile; `Cargo.lock` is present in the scratch
directory.
