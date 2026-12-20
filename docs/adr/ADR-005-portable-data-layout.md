# ADR-005: Portable Data Layout Beside the Executable

| Field | Value |
|-------|-------|
| **Status** | **Accepted** |
| **Date** | 2026-08-19 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | — |

## Context

RTWiki is distributed as a portable Windows artifact — a `.zip` file containing an executable and all runtime assets. The user extracts it and runs it. There is no installer, no registry entries, and no system-wide installation.

The application needs a place to store mutable data: the SQLite database, attachments, backups, and logs. Where should this data live?

Two fundamentally different approaches exist:

1. **Beside the executable** — all mutable files live in subdirectories of the folder that contains `RTWiki.exe`. The entire workspace travels with the application.
2. **In a system directory** — data is placed in `%LOCALAPPDATA%`, the user profile, or another OS-managed location. This separates the data from the application binary.

The owner requires true portability: the user must be able to move, copy, or rename the RTWiki folder and have the application continue working without reconfiguration. System directories break this guarantee because the data would remain behind when the folder is moved.

## Decision

RTWiki stores **all** mutable application files beside `RTWiki.exe` using a fixed directory structure determined at runtime from the executable's location, never from the current working directory.

### Directory Layout

```text
RTWiki/
├── RTWiki.exe
├── data/
│   ├── rtwiki.sqlite
│   ├── rtwiki.sqlite-wal
│   ├── rtwiki.sqlite-shm
│   ├── attachments/     # legacy: image files predate ADR-014, no longer written
│   └── backups/
└── logs/
    └── rtwiki.log
```

### Desktop-Artifact Layout (ADR-011)

The Tauri desktop package keeps the same portable principle with two
executables side by side. Both resolve `data/` and `logs/` from their own
executable directory, so they share one workspace:

```text
RTWiki/
├── RTWiki.exe            (Tauri shell — what the user runs)
├── RTWikiServer.exe      (Bun server sidecar)
├── web/
│   ├── index.html
│   └── assets/
├── data/
│   ├── rtwiki.sqlite
│   ├── rtwiki.sqlite-wal
│   ├── rtwiki.sqlite-shm
│   ├── attachments/
│   └── backups/
└── logs/
    └── rtwiki.log
```

All persistent settings — including the listening port, close behavior, backup
schedule, and desktop window geometry — live in the `settings` table inside
`rtwiki.sqlite` (single source of truth). Window geometry holds only integers
and a boolean, never user content. No system directory (`%APPDATA%`, registry
files) is written for workspace state. The legacy JSON files (`server.json`,
`desktop.json`, `backups.json`, `window-state.json`) are no longer read or
written; they are left untouched on existing installs and are not recreated.

### How Paths Are Determined

At startup, the application resolves the absolute path of its own executable and derives every data path from it:

```
<directory_of_RTWiki.exe>/data/rtwiki.sqlite
<directory_of_RTWiki.exe>/data/attachments/    # legacy, read once by the ADR-014 migration
<directory_of_RTWiki.exe>/data/backups/
<directory_of_RTWiki.exe>/logs/rtwiki.log
```

No path is calculated from `process.cwd()`, `__dirname`, or any relative reference. The executable directory is resolved once and cached in the centralized typed configuration object.

### Centralized Configuration

Directory names and filenames are defined exactly once in the configuration module:

```typescript
const config = {
  data: {
    directory: path.join(exeDirectory, "data"),
    database: "rtwiki.sqlite",
    attachments: "attachments",
    backups: "backups",
  },
  logs: {
    directory: path.join(exeDirectory, "logs"),
    filename: "rtwiki.log",
  },
  // …
};
```

No module repeats the strings `"data"`, `"logs"`, `"attachments"`, `"backups"`, or `"rtwiki.sqlite"` anywhere else in the codebase.

### Startup Behaviour

On first launch the application:

1. Resolves the executable directory.
2. Creates `data/` and `logs/` if they do not exist.
3. Checks that the executable directory is writable by attempting to create a temporary file.
4. If the directory is **not writable**, the application displays a clear error message and exits:

   > "RTWiki cannot write to its data folder. Please move the RTWiki folder to a writable location such as Documents or Desktop, then try again."

5. The application **never** silently falls back to another location. If the executable directory is not writable, the application refuses to start.

### SQLite WAL Files

SQLite WAL mode is enabled. The WAL (`-wal`) and shutdown (`-shm`) files are stored in the same `data/` directory as the main database file. No WAL files are placed outside the data directory.

At graceful shutdown the server performs a bounded full save
(`PRAGMA wal_checkpoint(TRUNCATE)`) into the main file before closing, so the
folder is **normally safe to copy after a clean close** (a failure is logged and
the database still closes). The `data/` directory also holds the `clean-exit`
marker (created once bootstrap checks pass, removed on a clean exit). It is not
user content and is not included in backups. Server ownership is a Windows Job
Object (`KILL_ON_JOB_CLOSE`), not a marker file: the server dies with the shell.

### Attachments

> **Superseded by [ADR-014](ADR-014-blob-stored-image-bytes.md).** Image bytes are stored in the
> `attachments` table, not as files under `data/attachments/`. The decision below remains in force for
> everything else on this page: the database, backups and logs still live beside the executable, and
> the directory name is still defined once in the config module.

Allowed attachments are stored under `data/attachments/`. The storage path for each attachment is derived from the attachment's unique ID and the configured attachments subdirectory name.

### Backups

> **Superseded by [ADR-014](ADR-014-blob-stored-image-bytes.md).** A backup is now a single consistent
> snapshot of the database, taken with `VACUUM INTO`. It no longer has to gather an attachments
> directory alongside it, which removes the possibility of a backup whose database and files disagree.

**Built** (`src/server/backup/`, `docs/BACKUP_PLAN.md`). The layout is:

```text
data/
├── rtwiki.sqlite
├── rtwiki.pre-restore-<timestamp>.sqlite   <- the database a restore replaced, moved aside
├── rtwiki.pre-restore-<timestamp>.sqlite-wal
├── rtwiki.pre-restore-<timestamp>.sqlite-shm
├── attachments/
└── backups/
    ├── rtwiki-backup-daily
    ├── rtwiki-backup-weekly
    └── rtwiki-backup-monthly
```

**Three fixed slots, one file each, overwritten in place.** The filename is the period, not a
timestamp, which is what bounds storage at three files with no retention setting to configure and
stops one period overwriting another. There is deliberately no pruning code. The cost — a mistake
that persists across a backup window overwrites that period's last good copy — is recorded in the
plan rather than argued about here.

**A backup in progress is written as `rtwiki-backup-<period>.partial`** and moved onto its slot only
once complete. This is forced by the API rather than chosen for safety: `VACUUM INTO` refuses a
target that already exists, so a slot cannot be written in place at all. Leftover `.partial` files
are swept at startup, because "delete on failure" does not run when the process is killed and an
interrupted `VACUUM INTO` "might be incomplete and corrupt".

**The pre-restore copy is not a backup and is not treated as one.** It lives in `data/`, not
`data/backups/`, precisely so it is never a backup candidate and never swept as one. It is written by
restore and is never deleted: a bad restore is recoverable by hand. It carries the `-wal` and `-shm`
sidecars under matching names, because a working WAL database is three files and replacing only the
main one would leave the previous database's WAL to be replayed over the restored one. To recover,
rename all three back.

**The restore journal** (`data/restore-journal.json`, P1.4) is a small versioned recovery record written by a restore: schema version, operation id, stage, candidate and pre-restore filenames, worker state and a timestamp - never an absolute path or user content. It lives beside the database (not inside it) so it survives the file replacement, is written with a temp file plus flush and atomic replace, and is **excluded from backups** (a backup is a database snapshot only). A settled restore removes it; a restore that needs recovery keeps it, and startup reconciles it with the files on disk, refusing when the two disagree. It is a recovery marker like `clean-exit`, not user data.

The durable completed-operation record (`data/restore-operations.json`, written through `restore-operations.json.tmp`) lists the operation IDs whose restore already finished, so a delayed duplicate request is rejected across restarts. It is shell recovery state like the journal - never user content and never an absolute path - and it is likewise **excluded from SQLite backups**.

Logs are **excluded** from backups, as they always have been. There is no backup *or restore* feature
that gathers `logs/`; the statement is retained because it is still true, not because anything
implements it.

The one exception to "a backup is one file": a database caught mid-migration by `dropStoredName()`
has attachment bytes still in `data/attachments/`, and the backup service **refuses** rather than
producing a backup that looks complete and is not. See [SECURITY.md](../SECURITY.md) §8.1.

### Logs

Application logs are stored under `logs/rtwiki.log`. Log files use rotation (by size and/or age) and retention limits so they cannot grow indefinitely. Logs never contain page content, pasted content, or other private document data.

### Portability Guarantees

- Moving or copying the complete `RTWiki/` folder preserves the workspace.
- Renaming the `RTWiki/` folder does not break the application.
- The application continues to work after the folder is moved to a different drive or computer.
- Runtime-created folders (`data/`, `logs/`) may be absent from a fresh ZIP download. The application creates them automatically on first launch.

## Alternatives Considered

| Alternative | Reason for Rejection |
|------------|---------------------|
| `%LOCALAPPDATA%\RTWiki` | Standard Windows location, but data is separated from the executable. Moving the application folder leaves data behind, breaking the portable guarantee. Silent fallback to this location is prohibited. |
| User's home directory (`%USERPROFILE%\RTWiki`) | Same portability problem as LOCALAPPDATA. Also more visible to the user, which increases the chance of accidental deletion. |
| Registry-based data path | Requires an installer and administrative privileges. Contradicts the portable, no-install requirement. |

## Consequences

**Positive:**
- True portability. The user can copy, move, or rename the RTWiki folder and everything works.
- No installer, no registry, no system-wide state.
- Backup is trivial: copy the `data/` folder or use the built-in backup feature.
- The application behaves predictably — there is only one location for data, and it is always beside the executable.
- Non-technical users do not need to understand paths, environment variables, or system directories.

**Negative:**
- If the user extracts the artifact to a read-only location (e.g., `Program Files`), the application will not start. The startup error message guides the user to a writable location.
- The data directory is less discoverable via Windows Explorer than `%LOCALAPPDATA%`. A non-technical user may not immediately know where to find it for manual backup. The built-in backup feature and the clear error message mitigate this.
- Antivirus software may occasionally flag an executable writing to its own directory. This is uncommon but possible.

**Neutral:**
- There is no environment-variable escape hatch. This is intentional — the owner's requirement is portable-by-design, not configurable-by-override.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| User extracts to a read-only location (e.g., `Program Files`) | Low | Startup writable-directory check shows a clear error message directing the user to move the folder to Documents or Desktop. |
| User deletes the extracted folder and loses data | Medium | This is inherent to portable applications. The built-in backup feature mitigates this. The UI should surface backup as a regular habit. |
| Antivirus false positive on executable writing to its directory | Low | Uncommon. If it becomes a frequent issue, document the exception for the antivirus software. |
| User tries to share one data directory between multiple extracted copies | Low | Each extraction creates its own `data/` directory. Shared data is not supported and is not a required use case. |

## Revisit Conditions

This decision should be revisited only if:
- A future distribution model requires an installer (e.g., enterprise deployment with group policy).
- User feedback consistently indicates that a fixed system-directory location is strongly desired for a use case not covered by the portable model.
- A technical limitation makes the beside-executable approach infeasible (e.g., a dependency that requires writing to a fixed system path).
