import { Database } from 'bun:sqlite'

export type { Database } from 'bun:sqlite'

import { DATABASE_FILENAME } from '@rtwiki/shared/constants'
import { joinPaths } from '../config/index.js'
import { createConsoleLogger, type Logger } from '../logging/index.js'

let dbInstance: Database | null = null

// Database events are logged through an explicitly injected logger. The
// default console logger keeps module imports side-effect free: importing
// this module never creates files. bootstrap() installs the real file logger
// via setDatabaseLogger().
let databaseLog: Logger = createConsoleLogger()

export function setDatabaseLogger(log: Logger): void {
  databaseLog = log
}

export function getDatabaseLogger(): Logger {
  return databaseLog
}

/**
 * Page size and auto-vacuum mode, applied together and before anything else.
 *
 * ## Order matters, and getting it wrong is completely silent
 *
 * SQLite honours both only on a database with no tables yet. Two traps compound:
 *
 * 1. On a populated database `PRAGMA auto_vacuum` is a no-op - the value stays 0,
 *    nothing is raised, and deleted space is never returned. `VACUUM` afterwards
 *    is what makes it take effect.
 * 2. **`PRAGMA page_size` is ignored entirely once the database is in WAL mode,
 *    and `VACUUM` cannot undo that.** Verified: setting `journal_mode = WAL`
 *    first and `page_size = 8192` second leaves the page size at 4096, before or
 *    after a `VACUUM`. Setting the page size first and WAL second works.
 *
 * So these are applied *before* `journal_mode = WAL`, and the values are read
 * back. A setting whose failure is invisible is worse than no setting at all.
 *
 * `auto_vacuum = INCREMENTAL` is what makes a deleted image give its space back.
 * Measured: four 8 MB blobs inserted then deleted leave the file at 32.1 MB with
 * the default mode, and at 0.0 MB with this one once `incremental_vacuum` runs.
 *
 * 8192 is one of the two page sizes SQLite's own guidance names as best for
 * large BLOB I/O. See ADR-014.
 */
const STORAGE_PRAGMAS: ReadonlyArray<{ pragma: string; expected: number; label: string }> = [
  { pragma: 'page_size = 8192', expected: 8192, label: 'page_size' },
  { pragma: 'auto_vacuum = INCREMENTAL', expected: 2, label: 'auto_vacuum' }
]

/** Reads a single-value pragma, which `bun:sqlite` returns keyed by column name. */
function readPragma(db: Database, name: string): number | null {
  const row = db.query(`PRAGMA ${name}`).get() as Record<string, unknown> | null
  if (!row) return null
  const value = Object.values(row)[0]
  return typeof value === 'number' ? value : null
}

/**
 * Applies the storage pragmas and confirms they took effect.
 *
 * Safe to call on every startup: the pragmas are no-ops once the values are
 * already correct, and the verification is what makes an existing database that
 * predates this change report itself rather than quietly never reclaiming space.
 */
export function ensureStoragePragmas(db: Database): string[] {
  for (const entry of STORAGE_PRAGMAS) {
    db.exec(`PRAGMA ${entry.pragma}`)
  }
  return STORAGE_PRAGMAS.filter((entry) => readPragma(db, entry.label) !== entry.expected).map(
    (entry) => entry.label
  )
}

export function getDatabasePath(dataDir: string): string {
  // Always resolve from the caller's directory. The previous implementation
  // memoised the first path process-wide, so a second `initDatabase(otherDir)`
  // in one process silently reopened the *first* directory's file — every
  // later test in the process shared one database while believing it had a
  // fresh one (measured: a paired run applied 15 migrations fresh and 105
  // already-applied, i.e. one DB total).
  return joinPaths(dataDir, DATABASE_FILENAME)
}

export function initDatabase(dataDir: string): Database {
  // Re-initialising replaces the previous handle: close it first so no
  // connection is leaked pointing at a file the caller has moved on from,
  // and honour this call's `dataDir` (see `getDatabasePath`). Production
  // calls this once at startup and the restore path closes before
  // reopening, so replacing only changes behaviour for repeated in-process
  // initialisation (tests). Callers must not keep using a handle after
  // re-initialising — pass the one handle around instead (the deps-factory
  // pattern in tests/destructive-confirmation.test.ts).
  const path = getDatabasePath(dataDir)
  if (dbInstance) {
    try {
      dbInstance.close()
    } catch {
      // Already closed (e.g. a simulated crash closed it directly) —
      // replacing it below is still correct; there is nothing to salvage
      // from a connection that refuses to close cleanly.
    }
    dbInstance = null
  }
  const sqlite = new Database(path)

  // BEFORE journal_mode = WAL, and before any table. See STORAGE_PRAGMAS: in WAL
  // mode the page size cannot be changed at all, not even by VACUUM, so setting
  // it afterwards fails without any error.
  const notApplied = ensureStoragePragmas(sqlite)

  // WAL gives safe, concurrent reads with a single writer. foreign_keys is opt-in
  // in SQLite and must be enabled per connection.
  sqlite.exec('PRAGMA journal_mode = WAL')
  sqlite.exec('PRAGMA foreign_keys = ON')
  sqlite.exec('PRAGMA busy_timeout = 5000')

  // FULL, not NORMAL, and not left unset.
  //
  // `synchronous` is a connection setting, not a property of the file, so it
  // must be set on every connection and it is set here once because this is the
  // one place a connection is created.
  //
  // It is load-bearing for backup. SQLite documents that for `VACUUM INTO`,
  // "if the PRAGMA synchronous setting of the original database is NORMAL or
  // FULL, then SQLite invokes fsync() to sync the output database to disk after
  // it has been written" -- so a power loss after a backup completes cannot
  // corrupt it. Left unset, that guarantee rests on a compile-time default
  // inside the bundled SQLite, which this project does not control.
  //
  // NORMAL is the tempting choice because it is the usual performance trade: in
  // WAL mode it still survives an application crash, trading only power-loss
  // durability for throughput. That is the wrong trade here. Autosave commits
  // every PROVISIONAL_AUTOSAVE_DEBOUNCE_MS, so the fsync cost is a handful per
  // second and negligible, and the thing being protected is someone's notes.
  sqlite.exec('PRAGMA synchronous = FULL')

  if (notApplied.length > 0) {
    // A database that already had tables. The page size in particular cannot be
    // recovered without recreating the file, so this says so plainly rather than
    // implying the setting will take effect on a later run.
    databaseLog.warn('Storage settings could not be fully applied to this database', {
      event: 'db_storage_pragmas_stale',
      // Names only. No path, no user content.
      pragmas: notApplied.join(',')
    })
  }

  dbInstance = sqlite
  databaseLog.info('Database connection established', { event: 'db_init' })
  return sqlite
}

export function getDb(): Database {
  if (!dbInstance) {
    throw new Error('Database not initialized. Call initDatabase() first.')
  }
  return dbInstance
}

/**
 * Runs `PRAGMA integrity_check`. Returns true only when SQLite reports a single
 * 'ok' row. A corrupt database must never be reported as healthy.
 */
export function checkIntegrity(): boolean {
  const db = getDb()

  // `PRAGMA integrity_check` does not always *answer* — it throws. Measured on
  // SQLite 3.53.2: a database truncated to 60% raises
  // `database disk image is malformed`, and a file that is not a database at all
  // raises `file is not a database`. Both are corruption, so both are `false`.
  //
  // Without this, the worst corruption escaped as a raw SQLiteError instead of
  // the intended result: at `bootstrap.ts` the log line and the human-readable
  // message both sat after the call and so never ran, and the user saw a
  // SQLite message rather than "your database could not be read".
  //
  // **Any future validator must treat a throw as failure**, not merely as
  // "not ok" -- `integrity_check` alone is also not sufficient, because it does
  // not check foreign keys; see SECURITY.md 8.1.
  let rows: Array<Record<string, string>>
  try {
    rows = db.query('PRAGMA integrity_check').all() as Array<Record<string, string>>
  } catch (error) {
    databaseLog.error('Database integrity check failed', {
      event: 'db_integrity',
      detail: error instanceof Error ? error.message : String(error)
    })
    return false
  }

  const ok = rows.length === 1 && rows[0]?.integrity_check === 'ok'
  if (!ok) {
    databaseLog.error('Database integrity check failed', {
      event: 'db_integrity',
      detail: JSON.stringify(rows)
    })
  }
  return ok
}

/**
 * Result of the bounded full save at shutdown. `ok: false` is reported, never
 * thrown: a failed checkpoint must not prevent the database from being closed.
 */
export interface FullSaveResult {
  ok: boolean
  detail?: string
}

/**
 * Copies all committed WAL pages into the main database file before shutdown.
 *
 * With `journal_mode = WAL` a clean close of the last connection checkpoints
 * automatically, but that is implicit and gives no signal when it cannot run.
 * Doing it explicitly makes the result testable and lets a failure be logged
 * while the close still proceeds. After this returns the folder is normally
 * safe to copy after a clean close.
 *
 * `timeoutMs` is applied as the connection's `busy_timeout`, but note that
 * `PRAGMA wal_checkpoint(TRUNCATE)` does NOT honour `busy_timeout`: if the WAL
 * write lock is held it returns `busy=1` immediately rather than waiting. This
 * function therefore does not bound a wait for that lock — it reports `busy` as
 * a failure. The bound on shutdown comes from the caller's overall deadline,
 * not from a checkpoint lock wait here.
 */
export function fullSaveToMainFile(timeoutMs: number): FullSaveResult {
  const db = dbInstance
  if (!db) return { ok: false, detail: 'no database connection' }
  try {
    // Set the connection's busy timeout for the duration of the call. This does
    // NOT make wal_checkpoint wait for the WAL lock (that pragma returns busy=1
    // immediately); it only governs any other statement run before the normal
    // timeout is restored in `finally` below.
    db.exec(`PRAGMA busy_timeout = ${timeoutMs}`)
    const row = db.query('PRAGMA wal_checkpoint(TRUNCATE)').get() as
      | { busy: number; log: number; checkpointed: number }
      | undefined
    if (!row) return { ok: false, detail: 'wal_checkpoint returned no row' }
    if (row.busy !== 0) {
      return { ok: false, detail: `wal_checkpoint could not acquire the lock (busy=${row.busy})` }
    }
    return { ok: true }
  } catch (err) {
    return { ok: false, detail: err instanceof Error ? err.message : String(err) }
  } finally {
    // Restore the normal timeout in case the caller continues to use the handle.
    try {
      db.exec('PRAGMA busy_timeout = 5000')
    } catch {
      // non-fatal: the connection is about to close
    }
  }
}

export async function closeDatabase(): Promise<void> {
  // Closes the open handle (if any) and clears the instance. No path is
  // cached, so the next `initDatabase` resolves its path from its own
  // `dataDir` argument via `getDatabasePath`.
  if (dbInstance) {
    dbInstance.close()
    dbInstance = null
    databaseLog.info('Database connection closed', { event: 'db_close' })
  }
}
