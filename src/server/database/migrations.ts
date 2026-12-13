import { readFileSync } from 'node:fs'
import {
  BACKUP_DEFAULT_INTERVAL_HOURS,
  BACKUP_SLOTS,
  DEFAULT_PORT,
  SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR,
  SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
  SETTINGS_KEY_SERVER_PORT
} from '@rtwiki/shared/constants'
import { joinPaths } from '../config/index.js'
import { ensureStoragePragmas, getDatabaseLogger, type getDb } from './index.js'

/**
 * The migration names this build **requires**, recorded as `runMigrations`
 * walks them rather than declared as a second list.
 *
 * Restore validation compares a backup's `_migrations` against this set to
 * reject a backup that is too new, or missing one the build expects. A
 * hand-maintained list of names would be a second source of truth that drifts
 * the moment a migration is added -- and would drift silently, because a
 * validation list that is one migration behind still passes every check it is
 * given. Deriving it from the calls themselves cannot drift.
 *
 * "Required" is deliberately not the same as "present in `_migrations` right
 * now". A migration this build will insist on applying is required even while
 * it is still outstanding -- that is precisely the case a restore must refuse,
 * and recording it only once applied turns a half-migrated database into a
 * backup the build believes it understands. The previous version conflated the
 * two, and the result was that `008_drop_stored_name` went unrecorded on every
 * database where `007_attachment_blobs` had already run, so a backup of a
 * perfectly healthy existing database was rejected as `schema-too-new`.
 */
const requiredMigrations = new Set<string>()

/**
 * Migration names this build requires, in application order. Populated by
 * `runMigrations`, so it reflects what this build will insist on rather than
 * what a list claims should be.
 */
export function requiredMigrationNames(): string[] {
  return [...requiredMigrations]
}

export async function runMigrations(
  db: ReturnType<typeof getDb>,
  attachmentsDir = ''
): Promise<void> {
  // Recomputed per run so a second bootstrap in one process (which the tests
  // do, against a fresh temp dataDir) reports its own migrations and not the
  // previous instance's.
  requiredMigrations.clear()

  await applyMigration(db, '001_create_pages', (db) => {
    db.run(`
      CREATE TABLE IF NOT EXISTS _migrations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL UNIQUE,
        applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
      )
    `)
    db.run(`
      CREATE TABLE IF NOT EXISTS pages (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL DEFAULT '',
        content TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
        deleted_at TEXT,
        version INTEGER NOT NULL DEFAULT 0
      )
    `)
    db.run(`
      CREATE TABLE IF NOT EXISTS search_index (
        page_id TEXT PRIMARY KEY,
        title TEXT NOT NULL DEFAULT '',
        content TEXT NOT NULL DEFAULT '',
        FOREIGN KEY (page_id) REFERENCES pages(id) ON DELETE CASCADE
      )
    `)
    db.run(`
      CREATE VIRTUAL TABLE IF NOT EXISTS search_index_fts USING fts5(
        title, content,
        content='search_index',
        content_rowid='page_id'
      )
    `)
  })

  await applyMigration(db, '002_add_page_type', (db) => {
    db.run("ALTER TABLE pages ADD COLUMN page_type TEXT NOT NULL DEFAULT 'rich'")
  })

  await applyMigration(db, '003_page_hierarchy', (db) => {
    // Adjacency-list hierarchy (ADR: Page Hierarchy Data Model).
    // Adding an FK column via ADD COLUMN requires a NULL default - satisfied here.
    db.run('ALTER TABLE pages ADD COLUMN parent_id TEXT REFERENCES pages(id) ON DELETE SET NULL')
    db.run('ALTER TABLE pages ADD COLUMN position INTEGER NOT NULL DEFAULT 0')

    // Deterministic backfill: every living page becomes a root positioned to
    // mirror the previous flat display order (updated_at DESC, rowid DESC).
    // Soft-deleted rows are excluded from sibling arithmetic.
    //
    // The `rowid` comparison below is a one-time data fix, not a live query
    // dependency: it reads the rowids this database happens to have now, and
    // the `position` values it writes are what every later ordering query
    // actually uses. Worth recording because `rowid` is *not* preserved by
    // `VACUUM INTO` -- a backup taken before this migration and restored after it
    // would compute different positions from the same pages. That is harmless
    // (positions only need to be a consistent total order) and cannot happen
    // twice, because a migration runs once. The live rowid tie-breaks that DO
    // matter across a restore are the five in `page-repository.ts`, each of which
    // carries a comment saying so. See docs/BACKUP_PLAN.md 3.3.
    db.run(`
      UPDATE pages
      SET position = (
        SELECT COUNT(*)
        FROM pages AS p2
        WHERE p2.parent_id IS NULL
          AND p2.deleted_at IS NULL
          AND (
            p2.updated_at > pages.updated_at
            OR (p2.updated_at = pages.updated_at AND p2.rowid > pages.rowid)
          )
      )
      WHERE parent_id IS NULL AND deleted_at IS NULL
    `)

    db.run(
      'CREATE INDEX idx_pages_parent_position ON pages(parent_id, position) WHERE deleted_at IS NULL'
    )
  })

  await applyMigration(db, '004_page_links', (db) => {
    // Exact internal-link relationships between Rich Notes, maintained
    // transactionally on content save. No FK constraints: a link to a
    // deleted target must survive as a broken link (the source keeps its
    // stored ID), and deleting a linked target must never be blocked.
    db.run(`
      CREATE TABLE IF NOT EXISTS page_links (
        source_id TEXT NOT NULL,
        target_id TEXT NOT NULL,
        PRIMARY KEY (source_id, target_id)
      )
    `)
    db.run('CREATE INDEX idx_page_links_target ON page_links(target_id)')
  })

  await applyMigration(db, '005_schedule', (db) => {
    // Study timetable: weekly/one-off periods, one-off reminders, and
    // user-created presets. No FK constraints: a linked page may be deleted,
    // and presets are independent user data.
    db.run(`
      CREATE TABLE IF NOT EXISTS schedule_entries (
        id TEXT PRIMARY KEY,
        recurrence_kind TEXT NOT NULL CHECK (recurrence_kind IN ('weekly', 'oneoff')),
        title TEXT NOT NULL,
        weekdays TEXT,
        date TEXT,
        start_time TEXT NOT NULL,
        end_time TEXT NOT NULL,
        linked_page_id TEXT,
        category TEXT,
        color TEXT,
        notes TEXT,
        notifications TEXT NOT NULL DEFAULT '{"enabled":true,"start":true,"fiveMinBefore":true,"customOffsets":[]}',
        enabled INTEGER NOT NULL DEFAULT 1,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
      )
    `)
    db.run(`
      CREATE TABLE IF NOT EXISTS reminders (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        due_datetime TEXT NOT NULL,
        linked_page_id TEXT,
        message TEXT,
        notifications TEXT NOT NULL DEFAULT '{"enabled":true,"customOffsets":[]}',
        enabled INTEGER NOT NULL DEFAULT 1,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
      )
    `)
    db.run(`
      CREATE TABLE IF NOT EXISTS schedule_presets (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        data TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
      )
    `)
    db.run('CREATE INDEX idx_schedule_entries_enabled ON schedule_entries(enabled)')
    db.run('CREATE INDEX idx_reminders_enabled ON reminders(enabled)')
  })

  await applyMigration(db, '006_attachments', (db) => {
    // Uploaded images, catalogued here. The bytes were originally files under
    // data/attachments (ADR-005); ADR-014 moves them into this table.
    //
    // The row is the only thing the browser ever names. Requests address an
    // attachment by `id`, never by a filename, so no user-supplied string ever
    // reaches the filesystem: a traversal attempt has nothing to traverse.
    //
    // `mime_type` is recorded from our own detection of the file's structure
    // (see shared/attachments/image-formats.ts) and never from the upload's
    // declared Content-Type, which is attacker-controlled. A stored image is
    // therefore always served as the type its bytes actually are.
    //
    // No foreign key to pages: an attachment may be uploaded before it is
    // referenced, and a note may be deleted while its images are still on disk.
    // Orphan files are reclaimable from this table, which is the point of having
    // it; without a table there would be no way to tell an orphan from a
    // referenced file.
    db.run(`
      CREATE TABLE IF NOT EXISTS attachments (
        id TEXT PRIMARY KEY,
        stored_name TEXT NOT NULL UNIQUE,
        mime_type TEXT NOT NULL,
        byte_size INTEGER NOT NULL,
        original_name TEXT,
        checksum TEXT,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
      )
    `)
    // Reclaim walks the whole table, but deletion and retention both look rows up
    // by id and list them by age, so both are indexed.
    db.run('CREATE INDEX idx_attachments_created_at ON attachments(created_at)')
  })

  // Moves image bytes into the row (ADR-014). Deliberately *outside*
  // applyMigration: it reads files from disk and runs VACUUM, neither of which
  // belongs inside a synchronous schema transaction, and its safety depends on
  // being able to stop and report rather than roll back.
  await migrateAttachmentBytesToBlobs(db, attachmentsDir)

  await applyMigration(db, '009_document_attachments', (db) => {
    // Documents share the attachments table and therefore the same storage,
    // upload endpoint and streaming path as images (ADR-015).
    //
    // `kind` is what tells the two apart. It is derived from the stored MIME at
    // read time as well, so it is not the authority on its own; it exists so a
    // listing can answer "images" or "documents" without re-deriving, and so a
    // signature-less document (see document-formats.ts) can be marked as text
    // rather than as something to be rendered.
    //
    // `extracted_text` holds the readable text a document yielded, so its content
    // can be found by search. It is NOT the document: the bytes stay in `data`
    // and are what gets served. A signature-less upload stores its text here and
    // no servable bytes, because its bytes could never be identified.
    db.run("ALTER TABLE attachments ADD COLUMN kind TEXT NOT NULL DEFAULT 'image'")
    db.run('ALTER TABLE attachments ADD COLUMN extracted_text TEXT')
  })

  await applyMigration(db, '010_mindmap_pages_to_diagram', (db) => {
    // The Mind Map page is retired. It was a second Mermaid page whose entire
    // difference from the Diagram page was the block type it inserted and the
    // starter source it began from - one ternary in mermaid-workspace.tsx and two
    // starter strings. Mermaid's `mindmap` is an ordinary diagram type and is
    // already offered from the shared template list, so the separate page type
    // duplicated something that existed.
    //
    // Every one of these rows becomes an ordinary Diagram page: same workspace,
    // same canvas, same secure render pipeline. The stored block content still
    // loads, because the `mindMap` block stays registered for reading (see
    // rich-editor/schema.ts) - retiring the page type is not a content migration.
    //
    // Rewritten, never deleted. `page_type` is a plain TEXT column with no CHECK
    // constraint (002_add_page_type), so nothing ever stopped these rows being
    // written. A row left as 'mindmap' would fail the pageType enum at
    // src/shared/schemas/pages.ts on read, and because that enum guards the whole
    // page response, one stale row would take the entire page list down rather
    // than just its own page.
    db.run("UPDATE pages SET page_type = 'diagram' WHERE page_type = 'mindmap'")
  })

  await applyMigration(db, '011_signatureless_attachment_bytes', (db) => {
    // Historical decision, later narrowed by ADR-023: this migration made `data`
    // nullable so the old attachment route could keep a signature-less document's
    // text without its bytes. `.txt`, `.md` and `.html` could not be identified
    // from their bytes, and that route refused to serve them, so the bytes were
    // dead weight copied into every backup. The repository comment already
    // described that intended behaviour and the code had drifted away from it;
    // this migration made the schema able to say so.
    //
    // The ingest path now stores bytes for every file, signature-less ones
    // included, and serves them as forced downloads (ADR-023). This migration is
    // unchanged because legacy rows still need the distinction it introduced:
    // `bytes_stored = 0` marks a deliberate old absence, `1` with NULL data marks
    // a row whose bytes were never migrated and which backup must refuse.
    //
    // ## Why `data` must be rebuilt rather than altered
    //
    // SQLite cannot drop a NOT NULL constraint. `data BLOB NOT NULL` has to become a
    // table rebuild, which is the same shape `008_drop_stored_name` used, and for the
    // same reason: the old table is verified intact before it is dropped.
    //
    // ## Why `bytes_stored` and not an inference
    //
    // Making `data` nullable alone would be ambiguous. `data IS NULL` would mean either
    // "this document deliberately has no bytes" or "this row's bytes were never
    // migrated" — and the second is what backup refuses to run over. An explicit flag
    // separates them in the row itself, so the distinction survives a database that
    // nobody remembers the history of.
    //
    // Existing rows are backfilled to 1, because every row that exists today has its
    // bytes: nothing wrote a signature-less upload without them.
    //
    // ## Why this must not finish on an unfinished ADR-014 database
    //
    // `008_drop_stored_name` deliberately does nothing while any row still holds its
    // bytes on disk, leaving `stored_name` in place for the next boot to finish from. A
    // rebuild here that dropped that column would strand a half-migrated database:
    // the bytes exist, nothing knows their filenames, and
    // `migrateAttachmentBytesToBlobs` has nothing to read.
    //
    // So the *settling* rebuild below stands down while `stored_name` exists, and
    // `applyMigration` must not record this migration for a stand-down (returning
    // `false`): the next boot retries it, by which time 008's retry has either
    // dropped `stored_name` or is still pending. Recording a stand-down was the
    // bug that permanently disabled uploads: `bytes_stored` was absent, yet 011
    // was marked applied and never ran again.
    //
    // Standing down must not strand inserts either. `bytes_stored` is therefore
    // added unconditionally and idempotently *before* the stand-down check, and
    // `stored_name` is made nullable (preserving its values) so an insert that
    // omits it can succeed while the backfill is still pending. The column add
    // does not depend on the drop; only the final settling does.
    ensureBytesStoredColumn(db)
    const storedNameColumn = attachmentColumns(db).find((c) => c.name === 'stored_name')
    if (storedNameColumn) {
      if (storedNameColumn.notnull === 1) {
        rebuildAttachments(db, { nullableColumns: ['stored_name'] })
      }
      return false
    }

    // `stored_name` is gone. The remaining work is making `data` nullable when
    // 008 left it NOT NULL. The rebuild preserves every column present now
    // (kind, extracted_text, bytes_stored, and deleted_at on a retry after
    // 014 has run), rather than an explicit list that would drop later ones.
    const dataColumn = attachmentColumns(db).find((c) => c.name === 'data')
    if (dataColumn?.notnull === 1) {
      rebuildAttachments(db, { nullableColumns: ['data'] })
    }
  })

  await applyMigration(db, '012_create_settings', (db) => {
    // Single source of truth for persistent settings. One key/value table; each
    // value is a JSON scalar or object. Defaults are seeded here so a fresh
    // database has every key, and the settings service validates per key on read
    // (an invalid value resets only that key). No old JSON files are imported or
    // deleted — they are simply left unused.
    db.run(`
      CREATE TABLE IF NOT EXISTS settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
      )
    `)
    const defaultSlots = Object.fromEntries(
      BACKUP_SLOTS.map((slot) => [
        slot,
        { enabled: true, intervalHours: BACKUP_DEFAULT_INTERVAL_HOURS[slot], lastRunAt: null }
      ])
    )
    const defaults: Array<[string, string]> = [
      [SETTINGS_KEY_SERVER_PORT, String(DEFAULT_PORT)],
      [SETTINGS_KEY_CLOSE_BEHAVIOR, '"ask"'],
      [SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, 'false'],
      [SETTINGS_KEY_BACKUP_SLOTS, JSON.stringify({ slots: defaultSlots })]
    ]
    for (const [key, value] of defaults) {
      db.run('INSERT OR IGNORE INTO settings (key, value) VALUES (?, ?)', [key, value])
    }
  })

  await applyMigration(db, '013_create_import_sources', (db) => {
    // Import provenance is a snapshot of the import event, not a property of the
    // page. It deliberately has NO foreign key to `pages`: the row survives the
    // page being deleted, duplicated or re-imported (ADR-024 §4). `source_kind`
    // is constrained to the one source the foundation accepts, so a future
    // paste/API source cannot be written here without an explicit migration.
    db.run(`
      CREATE TABLE IF NOT EXISTS import_sources (
        id TEXT PRIMARY KEY,
        page_id TEXT NOT NULL,
        attachment_id TEXT NOT NULL,
        source_kind TEXT NOT NULL CHECK(source_kind IN ('file')),
        original_name TEXT NOT NULL,
        byte_size INTEGER NOT NULL,
        checksum TEXT NOT NULL,
        mime_type TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
      )
    `)
    db.run('CREATE INDEX IF NOT EXISTS idx_import_sources_page ON import_sources(page_id)')
  })

  await applyMigration(db, '014_soft_delete_attachments', (db) => {
    // Soft delete keeps the bytes: a trashed attachment must be restorable, so
    // `data` is deliberately left untouched and there is no table rebuild.
    // `deleted_at IS NULL` is the living set; the index serves the trash list
    // and the retention sweep, both of which filter on it.
    db.run('ALTER TABLE attachments ADD COLUMN deleted_at TEXT')
    db.run('CREATE INDEX idx_attachments_deleted_at ON attachments(deleted_at)')
  })

  await applyMigration(db, '015_recovery_data', (db) => {
    // Recovery snapshots are deliberately detached from `pages` and
    // `attachments`: no foreign keys, following the `import_sources` precedent
    // (ADR-024 §4). Soft-deleted pages keep their revisions for restore; a
    // permanent delete explicitly purges them in the same transaction (§6.13),
    // so no cascade is needed and no recovery row can outlive that decision.
    //
    // `created_at` is the page's ORIGINAL creation time, captured with the
    // snapshot and preserved verbatim on restore; `captured_at` is when the
    // revision itself was taken. They are not interchangeable.
    db.run(`
      CREATE TABLE page_revisions (
        id TEXT PRIMARY KEY,
        page_id TEXT NOT NULL,
        version INTEGER NOT NULL,
        title TEXT NOT NULL,
        content TEXT NOT NULL,
        page_type TEXT NOT NULL,
        parent_id TEXT,
        position INTEGER NOT NULL,
        search_content TEXT,
        children_snapshot TEXT,
        links_snapshot TEXT,
        capture_kind TEXT NOT NULL,
        actor TEXT,
        captured_at TEXT NOT NULL,
        created_at TEXT NOT NULL
      )
    `)
    db.run('CREATE INDEX idx_page_revisions_page_version ON page_revisions(page_id, version DESC)')
    db.run('CREATE INDEX idx_page_revisions_captured_at ON page_revisions(captured_at)')

    // Only committed recovery operations are logged -- this is not a general
    // activity log. The closed value sets live in shared/schemas/recovery.ts.
    db.run(`
      CREATE TABLE operation_log (
        id TEXT PRIMARY KEY,
        operation_kind TEXT NOT NULL,
        target_page_id TEXT,
        target_attachment_id TEXT,
        before_revision_id TEXT,
        after_revision_id TEXT,
        actor TEXT,
        status TEXT NOT NULL,
        created_at TEXT NOT NULL
      )
    `)
    db.run('CREATE INDEX idx_operation_log_created_at ON operation_log(created_at)')

    // Internal structural counter: increments only when parent_id or position
    // changes, never on ordinary content edits. Existing rows start at 0.
    db.run('ALTER TABLE pages ADD COLUMN structure_version INTEGER NOT NULL DEFAULT 0')
  })

  await applyMigration(db, '016_note_identity', (db) => {
    // Per-page identity (note icons and colours). Both columns are nullable:
    // NULL means "unset" and falls back to the page-type default in the UI, so
    // every existing page keeps its current appearance with no backfill.
    //
    // `page_revisions` carries the same two columns so an icon/colour change is
    // captured and can be undone. Without them, capture would be write-only and
    // an undo could not restore the values it was given.
    //
    // No CHECK constraint: the allowed values live once in
    // `src/shared/schemas/note-identity.ts` and are validated at the API and
    // service boundaries. A CHECK here would be a second source of truth that
    // could drift from the shared tuple, and SQLite cannot alter one in place.
    db.run('ALTER TABLE pages ADD COLUMN icon TEXT')
    db.run('ALTER TABLE pages ADD COLUMN color TEXT')
    db.run('ALTER TABLE page_revisions ADD COLUMN icon TEXT')
    db.run('ALTER TABLE page_revisions ADD COLUMN color TEXT')
  })

  await applyMigration(db, '017_template_snippet_flags', (db) => {
    // User-defined templates and snippets (ADR-037). Two boolean flags on the
    // page row replace Trilium's `#template` label: a page may carry either or
    // both. `NOT NULL DEFAULT 0` backfills every existing page to unflagged,
    // so the upgrade is additive and no row changes meaning.
    //
    // `page_revisions` carries the same two columns, following the 016
    // icon/color precedent: a flag toggle is a revision-captured change, and
    // an undo to a prior revision must restore the flag state it captured
    // rather than silently dropping the marking.
    db.run('ALTER TABLE pages ADD COLUMN is_template INTEGER NOT NULL DEFAULT 0')
    db.run('ALTER TABLE pages ADD COLUMN is_snippet INTEGER NOT NULL DEFAULT 0')
    db.run('ALTER TABLE page_revisions ADD COLUMN is_template INTEGER NOT NULL DEFAULT 0')
    db.run('ALTER TABLE page_revisions ADD COLUMN is_snippet INTEGER NOT NULL DEFAULT 0')
  })
}

interface AttachmentColumn {
  name: string
  type: string
  notnull: number
  dflt_value: string | null
  pk: number
}

function attachmentColumns(db: ReturnType<typeof getDb>): AttachmentColumn[] {
  return db.query('PRAGMA table_info(attachments)').all() as AttachmentColumn[]
}

function hasAttachmentColumn(db: ReturnType<typeof getDb>, name: string): boolean {
  return attachmentColumns(db).some((c) => c.name === name)
}

/**
 * Adds `bytes_stored` when it is absent, idempotently.
 *
 * This runs on every boot (via the backfill retry) as well as inside 011, so a
 * database the old code left with 011 recorded but the column absent heals on
 * the next boot instead of staying broken forever. Existing rows get the
 * DEFAULT 1: before this column existed no deliberate signature-less row could
 * have been written (inserts naming the column failed), so a NULL `data` row
 * with a `stored_name` is awaiting bytes and must read as 1. A NULL-data row
 * with no `stored_name` can only be a deliberate absence, so it reads as 0.
 */
function ensureBytesStoredColumn(db: ReturnType<typeof getDb>): void {
  const columns = attachmentColumns(db)
  if (columns.length === 0 || columns.some((c) => c.name === 'bytes_stored')) return
  db.run('ALTER TABLE attachments ADD COLUMN bytes_stored INTEGER NOT NULL DEFAULT 1')
  if (columns.some((c) => c.name === 'data') && columns.some((c) => c.name === 'stored_name')) {
    db.run('UPDATE attachments SET bytes_stored = 0 WHERE data IS NULL AND stored_name IS NULL')
  }
}

/**
 * Rebuilds `attachments` preserving every column present now, optionally
 * dropping one column or relaxing NOT NULL on named columns.
 *
 * The caller owns the transaction. A dynamic column list is required, not a
 * convenience: a retry on a later boot runs after 009/011/014 have added
 * `kind`, `extracted_text`, `bytes_stored` and `deleted_at`, and an explicit
 * list from an earlier shape would silently drop those columns and their data.
 * Row count is verified before the old table is dropped.
 *
 * Implicit UNIQUE constraints are not preserved. The rebuilt definition is
 * derived from `PRAGMA table_info`, which carries no UNIQUE information, and
 * the index recreation below only replays indexes whose `sql` is not NULL --
 * `sqlite_autoindex_*` entries (sql NULL) backing a UNIQUE column such as
 * `stored_name` are therefore lost while `stored_name` is pending. That is
 * acceptable: no code outside migrations reads `stored_name`, and the column
 * is dropped shortly after by 008, so the window without its UNIQUE
 * enforcement has no observable effect.
 */
function rebuildAttachments(
  db: ReturnType<typeof getDb>,
  options: { dropColumn?: string; nullableColumns?: string[] } = {}
): void {
  const columns = attachmentColumns(db)
  if (columns.length === 0) throw new Error('attachments table does not exist')
  const kept = columns.filter((c) => c.name !== options.dropColumn)
  const nullable = new Set(options.nullableColumns ?? [])
  const definitions = kept.map((c) => {
    const parts = [c.name, c.type || 'TEXT']
    if (c.pk) parts.push('PRIMARY KEY')
    else if (c.notnull === 1 && !nullable.has(c.name)) parts.push('NOT NULL')
    if (c.dflt_value !== null) {
      // PRAGMA strips the parentheses around an expression default such as
      // `(strftime(...))`, and a bare function call is not a valid DEFAULT.
      // Re-wrap expressions; literals ('image', 1) stay as they are.
      const isExpression = /^[A-Za-z_][\w]*\s*\(/.test(c.dflt_value)
      parts.push(`DEFAULT ${isExpression ? `(${c.dflt_value})` : c.dflt_value}`)
    }
    return parts.join(' ')
  })
  const indexes = db
    .query(
      "SELECT sql FROM sqlite_master WHERE type = 'index' AND tbl_name = 'attachments' AND sql IS NOT NULL"
    )
    .all() as Array<{ sql: string }>
  const columnList = kept.map((c) => c.name).join(', ')
  db.run(`CREATE TABLE attachments_rebuilt (${definitions.join(', ')})`)
  db.run(`INSERT INTO attachments_rebuilt (${columnList}) SELECT ${columnList} FROM attachments`)
  const moved = db.query('SELECT count(*) AS n FROM attachments_rebuilt').get() as { n: number }
  const before = db.query('SELECT count(*) AS n FROM attachments').get() as { n: number }
  if (moved.n !== before.n) {
    throw new Error(`row count changed during the copy: ${before.n} became ${moved.n}`)
  }
  db.run('DROP TABLE attachments')
  db.run('ALTER TABLE attachments_rebuilt RENAME TO attachments')
  for (const index of indexes) {
    db.run(index.sql)
  }
}

/**
 * Makes `stored_name` nullable (preserving its values) when it still exists.
 *
 * While the backfill is pending, new inserts omit `stored_name`; with the
 * original NOT NULL they all failed, which is what permanently disabled
 * uploads on an interrupted database. Pending legacy rows keep their
 * `stored_name` values, so the next boot can still find their files. The
 * caller owns the transaction.
 */
function ensureStoredNameNullable(db: ReturnType<typeof getDb>): void {
  const column = attachmentColumns(db).find((c) => c.name === 'stored_name')
  if (!column || column.notnull === 0) return
  rebuildAttachments(db, { nullableColumns: ['stored_name'] })
}

/**
 * Moves image bytes out of files and into the `attachments` row (ADR-014).
 *
 * ## Why this is not an ordinary schema migration
 *
 * Three things here cannot happen inside the synchronous transaction that
 * `applyMigration` wraps: reading files from disk, running `VACUUM`, and
 * stopping to report a problem without rolling back. The safety property that
 * matters is not "the transaction committed" but "no file was removed before its
 * bytes were proven to be in the database", so the steps are ordered to make
 * that true at every point.
 *
 * ## Order, and why it is this order
 *
 * 1. `auto_vacuum` is applied and `VACUUM` run, because a populated database
 *    silently ignores the pragma otherwise (ADR-014 §3).
 * 2. The `data` column is added. Every row is still readable and servable, so a
 *    failure from here on is recoverable.
 * 3. Bytes are copied in, one row at a time, verifying each against its recorded
 *    `byte_size`.
 * 4. The copy is verified from the database itself.
 * 5. `stored_name` is dropped - only once every row is known to hold its bytes.
 *
 * No file is deleted at any point. Files on disk with no row are left alone:
 * they are unreferenced, so nothing can display them, but the application cannot
 * prove they are garbage rather than merely not-yet-referenced. Reclaiming them
 * belongs to a separate retention pass.
 */
async function migrateAttachmentBytesToBlobs(
  db: ReturnType<typeof getDb>,
  attachmentsDir: string
): Promise<void> {
  const logger = getDatabaseLogger()
  // Named once: this string is the migration's identity in `_migrations`, and
  // restore validation compares that table against the build's required set, so
  // it must not be spelled two ways.
  const name = '007_attachment_blobs'
  // Both migrations this function owns are added to the required set at
  // entry, unconditionally: they are required whether or not still
  // outstanding. They are recorded in `_migrations` only when their work is
  // done (007 when the `data` column exists, 008 when `stored_name` is
  // dropped), so a mid-migration database is refused by backup validation
  // and retried on the next boot. The retry below keys off `stored_name`
  // still existing, not off 007 being unrecorded.
  const dropName = '008_drop_stored_name'
  requiredMigrations.add(name)
  requiredMigrations.add(dropName)

  // Step 1: the pragma, then the VACUUM that makes it stick. Runs on every
  // boot, including when 007 is already recorded.
  ensureAutoVacuum(db, logger)

  if (attachmentColumns(db).length === 0) return

  // `bytes_stored` must exist before any insert can run, on every boot and
  // regardless of what `_migrations` claims. Idempotent; see the helper.
  ensureBytesStoredColumn(db)

  if (!hasAttachmentColumn(db, 'stored_name')) {
    // The backfill already finished on an earlier boot. Confirm both
    // migrations are recorded (they are, on every healthy path) so the
    // required set and `_migrations` agree, and make sure `data` exists.
    if (!hasAttachmentColumn(db, 'data')) {
      db.run('ALTER TABLE attachments ADD COLUMN data BLOB')
    }
    db.run('INSERT OR IGNORE INTO _migrations (name) VALUES (?)', [name])
    db.run('INSERT OR IGNORE INTO _migrations (name) VALUES (?)', [dropName])
    return
  }

  // `stored_name` still exists: the backfill is outstanding and must be
  // retried on this boot, even when 007 is already recorded. Returning early
  // on 007's record was the bug that made the retry unreachable. The retry
  // is idempotent: only rows still awaiting bytes are copied.
  if (!hasAttachmentColumn(db, 'data')) {
    // Step 2: add the column. Existing rows stay fully readable.
    db.run('ALTER TABLE attachments ADD COLUMN data BLOB')
    logger.info('Attachment blob column added', { event: 'migration', name })
  }
  db.run('INSERT OR IGNORE INTO _migrations (name) VALUES (?)', [name])

  // Step 3: copy the bytes, checking each against what the catalogue recorded.
  // Pending means a legacy row still pointing at a file: `stored_name` present
  // and no bytes yet. A new signature-less row has no `stored_name` and NULL
  // data deliberately, and must not be counted here.
  const pending = db
    .query(
      'SELECT id, stored_name, byte_size FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL'
    )
    .all() as Array<{ id: string; stored_name: string; byte_size: number }>

  if (pending.length === 0) {
    dropStoredName(db)
    return
  }

  const failures: string[] = []
  let copied = 0

  for (const row of pending) {
    try {
      const bytes = readFileSync(joinPaths(attachmentsDir, row.stored_name))
      if (bytes.byteLength !== row.byte_size) {
        // The catalogue and the file disagree. Storing either would record a
        // lie, so the row is left alone and reported.
        failures.push(`${row.id}: ${bytes.byteLength} bytes on disk, ${row.byte_size} recorded`)
        continue
      }
      db.run('UPDATE attachments SET data = ? WHERE id = ?', [bytes, row.id])
      copied++
    } catch (err) {
      failures.push(`${row.id}: ${err instanceof Error ? err.name : 'unknown'}`)
    }
  }

  // Step 4: verify from the database, not from the loop's own count. Only
  // rows still pointing at a file count as missing; a deliberate
  // signature-less row (no `stored_name`, NULL data) does not.
  const stillMissing = db
    .query('SELECT count(*) AS n FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL')
    .get() as { n: number }

  if (stillMissing.n > 0) {
    // Deliberately does not throw. The application still works - every row kept
    // its file and its `stored_name` - and the problem is reported rather than
    // discovered later as a broken image. 008 is not recorded, so the next
    // boot retries this copy.
    logger.error('Attachment backfill incomplete; no files were removed', {
      event: 'attachment_backfill_incomplete',
      migrated: String(copied),
      pending: String(stillMissing.n),
      // Ids and reasons only: no filenames, no paths, no user content.
      failures: failures.slice(0, 10).join('; ')
    })
    // Uploads must work while incomplete: make `stored_name` nullable
    // (values preserved) so an insert omitting it succeeds. `bytes_stored`
    // was already ensured above. A failure here is logged, not thrown, for
    // the same reason the incomplete backfill itself is not thrown.
    try {
      db.run('BEGIN IMMEDIATE')
      ensureStoredNameNullable(db)
      db.run('COMMIT')
    } catch (err) {
      try {
        db.run('ROLLBACK')
      } catch {
        // No transaction to roll back; the log below is the report.
      }
      logger.error('Could not relax stored_name while the backfill is incomplete', {
        event: 'attachment_backfill_incomplete',
        error: err instanceof Error ? err.message : String(err)
      })
    }
    return
  }
  const total = db
    .query('SELECT count(*) AS n, sum(length(data)) AS bytes FROM attachments')
    .get() as { n: number; bytes: number | null }
  logger.info('Attachment bytes moved into the database', {
    event: 'attachment_backfill_complete',
    attachments: String(total.n),
    bytes: String(total.bytes ?? 0)
  })

  // Only now, with every row proven to hold its bytes.
  dropStoredName(db)
}

/**
 * Drops `stored_name` once every legacy row is known to hold its bytes.
 *
 * A separate step, and deliberately the last one: the column has to survive
 * until the copy is verified, and only then become redundant. While it
 * survives an incomplete backfill it is made nullable (see
 * `ensureStoredNameNullable`), so new inserts that omit it succeed; pending
 * is therefore "stored_name present and data NULL", not merely "data NULL" —
 * a signature-less row inserted meanwhile has NULL data deliberately.
 *
 * The rebuild preserves every other column present now. On a first boot
 * that is the pre-009 shape; on a retry after an incomplete boot it also
 * includes `kind`, `extracted_text`, `bytes_stored` and `deleted_at`, which
 * an explicit early-shape list would silently drop. `data` keeps its
 * current nullability: 011 settles it to nullable, and forcing NOT NULL
 * here would reject the signature-less rows inserted while incomplete.
 *
 * Recorded in `_migrations` only when the drop actually commits. The
 * required set is populated at entry regardless, so a backup of a database
 * still mid-migration is refused by the schema check.
 */
function dropStoredName(db: ReturnType<typeof getDb>): void {
  const logger = getDatabaseLogger()
  const name = '008_drop_stored_name'
  requiredMigrations.add(name)
  if (!hasAttachmentColumn(db, 'stored_name')) {
    db.run('INSERT OR IGNORE INTO _migrations (name) VALUES (?)', [name])
    return
  }
  if (db.query('SELECT id FROM _migrations WHERE name = ?').get(name)) {
    // Recorded only on a committed drop, so this means the column should
    // already be gone. If it is somehow present, fall through and drop it
    // rather than trusting the record over the schema.
    if (!hasAttachmentColumn(db, 'stored_name')) return
  }

  const stillMissing = hasAttachmentColumn(db, 'data')
    ? (
        db
          .query(
            'SELECT count(*) AS n FROM attachments WHERE data IS NULL AND stored_name IS NOT NULL'
          )
          .get() as { n: number }
      ).n
    : 0
  if (stillMissing > 0) {
    logger.warn('stored_name retained: some attachments have no bytes yet', {
      event: 'attachment_backfill_incomplete',
      pending: String(stillMissing)
    })
    return
  }

  db.run('BEGIN IMMEDIATE')
  try {
    const before = db.query('SELECT count(*) AS n FROM attachments').get() as { n: number }
    rebuildAttachments(db, { dropColumn: 'stored_name' })
    db.run('INSERT OR IGNORE INTO _migrations (name) VALUES (?)', [name])
    db.run('COMMIT')
    logger.info('Attachment filename column removed', {
      event: 'migration',
      name,
      rows: String(before.n)
    })
  } catch (err) {
    try {
      db.run('ROLLBACK')
    } catch {
      // No transaction to roll back; the log below is the report.
    }
    logger.error('Could not remove the attachment filename column', {
      event: 'migration',
      name,
      error: err instanceof Error ? err.message : String(err)
    })
    // Not thrown: the database is still correct and the application still works,
    // because the rows kept both their bytes and their filenames.
  }
}

/**
 * Applies `auto_vacuum` and runs the `VACUUM` an existing database needs.
 *
 * On a database that already has tables the pragma alone does nothing - the value
 * stays 0, nothing is raised, and deleted space is never returned. Running
 * `VACUUM` afterwards is what makes it take effect.
 *
 * The page size is deliberately *not* chased here. In WAL mode it cannot be
 * changed at all, not even by `VACUUM`, so a database created before ADR-014
 * keeps its 4 KB pages and the honest outcome is to say so rather than to
 * pretend. It is a performance difference, not a correctness one.
 */
function ensureAutoVacuum(
  db: ReturnType<typeof getDb>,
  logger: ReturnType<typeof getDatabaseLogger>
): void {
  const stale = ensureStoragePragmas(db)
  if (!stale.includes('auto_vacuum')) return
  try {
    db.run('VACUUM')
    if (ensureStoragePragmas(db).includes('auto_vacuum')) {
      logger.warn('auto_vacuum could not be enabled; deleted images will not reclaim space', {
        event: 'db_storage_pragmas_stale',
        pragmas: 'auto_vacuum'
      })
    }
  } catch (err) {
    logger.warn('auto_vacuum could not be enabled; deleted images will not reclaim space', {
      event: 'db_storage_pragmas_stale',
      pragmas: 'auto_vacuum',
      error: err instanceof Error ? err.name : 'unknown'
    })
  }
}

/**
 * Applies one migration in a transaction and records it only when its work
 * is done. An `up` returning `false` stands down: any idempotent work it did
 * before standing down commits, but no `_migrations` row is written, so the
 * next boot retries it. Recording a stand-down would mark unfinished work
 * applied forever — the interrupted-backfill bug.
 */
async function applyMigration(
  db: ReturnType<typeof getDb>,
  name: string,
  up: (db: ReturnType<typeof getDb>) => boolean | undefined
): Promise<void> {
  db.run('BEGIN IMMEDIATE')
  try {
    db.run(`
      CREATE TABLE IF NOT EXISTS _migrations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL UNIQUE,
        applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
      )
    `)
    const existing = db.query('SELECT id FROM _migrations WHERE name = ?').get(name)
    // Recorded on both paths. A migration already in `_migrations` is just as
    // much a part of the required set as one applied a moment ago, and the
    // early return below would otherwise lose it -- which is exactly the case
    // every run after the first upgrade hits.
    requiredMigrations.add(name)
    if (existing) {
      db.run('COMMIT')
      getDatabaseLogger().info('Migration already applied', {
        event: 'migration',
        name,
        skipped: true
      })
      return
    }
    const completed = up(db)
    if (completed === false) {
      db.run('COMMIT')
      getDatabaseLogger().warn('Migration stood down; will retry on next boot', {
        event: 'migration',
        name,
        stoodDown: true
      })
      return
    }
    db.run('INSERT INTO _migrations (name) VALUES (?)', [name])
    db.run('COMMIT')
    getDatabaseLogger().info('Migration applied', { event: 'migration', name })
  } catch (err) {
    db.run('ROLLBACK')
    const message = err instanceof Error ? err.message : String(err)
    getDatabaseLogger().error('Migration failed', {
      event: 'migration',
      name,
      error: message
    })
    throw err
  }
}
