/**
 * Cross-version backup/restore helper for the Rust migration's Phase 8
 * interop tests (`src-tauri/tests/backup_interop.rs`).
 *
 * The Rust tests own a real, fully migrated RTWiki database in a temp
 * directory and call this script with `bun run`. Each mode uses the
 * PRODUCTION Bun modules, never a reimplementation:
 *
 *   backup <dataDir>   open the database, run the real migrations, take a
 *                      real daily backup with `createBackup`, and report the
 *                      migration set it recognised plus the backup outcome.
 *   restore <dataDir>  open the database (populating the required-migration
 *                      set), validate the daily slot with `validateBackupFile`,
 *                      restore it with `performRestore`, reopen, and dump a
 *                      fingerprint of the restored workspace.
 *
 * Output is one `INTEROP:{json}` line on stdout. Anything else printed by
 * the production modules goes to stderr only through Bun's console, so the
 * test parses the marker line. Exit code is non-zero when the requested
 * operation failed.
 *
 * This is a durable verification tool: it lives in the repository because
 * the Rust interop tests invoke it by path. It writes only inside the
 * `dataDir` it is given (a temp directory).
 */

import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { createBackup, slotFilename } from '../../src/server/backup/backup-service.js'
import { performRestore } from '../../src/server/backup/restore-service.js'
import { validateBackupFile } from '../../src/server/backup/validation.js'
import { closeDatabase, initDatabase } from '../../src/server/database/index.js'
import { requiredMigrationNames, runMigrations } from '../../src/server/database/migrations.js'

const TABLES = [
  'pages',
  'page_revisions',
  'operation_log',
  'page_links',
  'settings',
  'schedule_entries',
  'schedule_presets',
  'reminders',
  'attachments',
  'import_sources',
  'search_index'
] as const

function emit(payload: Record<string, unknown>): void {
  process.stdout.write(`INTEROP:${JSON.stringify(payload)}\n`)
}

async function open(dataDir: string) {
  mkdirSync(join(dataDir, 'attachments'), { recursive: true })
  const db = initDatabase(dataDir)
  await runMigrations(db, join(dataDir, 'attachments'))
  return db
}

function migrationState(db: ReturnType<typeof initDatabase>) {
  const present = (
    db.query('SELECT name FROM _migrations ORDER BY name').all() as Array<{ name: string }>
  ).map((row) => row.name)
  const required = requiredMigrationNames()
  return {
    present,
    required,
    onlyRequired: present.every((name) => required.includes(name)),
    allRequired: required.every((name) => present.includes(name))
  }
}

function fingerprint(db: ReturnType<typeof initDatabase>) {
  const counts: Record<string, number> = {}
  for (const table of TABLES) {
    counts[table] = (db.query(`SELECT count(*) AS n FROM ${table}`).get() as { n: number }).n
  }
  return {
    counts,
    titles: db.query('SELECT id, title FROM pages ORDER BY id').all(),
    attachments: db
      .query('SELECT id, byte_size, length(data) AS stored FROM attachments ORDER BY id')
      .all(),
    provenance: db
      .query('SELECT id, original_name FROM import_sources ORDER BY id')
      .all(),
    revisions: db
      .query('SELECT id, page_id, version, title, content FROM page_revisions ORDER BY id')
      .all(),
    operation_log: db
      .query(
        `SELECT id, operation_kind, status, target_page_id, target_attachment_id
         FROM operation_log ORDER BY id`
      )
      .all(),
    links: db
      .query('SELECT source_id, target_id FROM page_links ORDER BY source_id, target_id')
      .all(),
    schedule: db
      .query('SELECT id, title, start_time FROM schedule_entries ORDER BY id')
      .all(),
    settings: db.query('SELECT key, value FROM settings ORDER BY key').all(),
    search: db
      .query('SELECT page_id, title, content FROM search_index ORDER BY page_id')
      .all(),
    port: db.query("SELECT value FROM settings WHERE key = 'server.port'").get() ?? null
  }
}

async function main(): Promise<number> {
  const [mode, dataDir] = process.argv.slice(2)
  if (!mode || !dataDir) {
    console.error('usage: bun scripts/verification/backup-interop.ts <backup|restore> <dataDir>')
    return 2
  }

  if (mode === 'backup') {
    const db = await open(dataDir)
    const migrations = migrationState(db)
    const result = await createBackup(dataDir, db, 'daily')
    await closeDatabase()
    emit({ mode, migrations, backup: result })
    return result.ok ? 0 : 1
  }

  if (mode === 'restore') {
    const db = await open(dataDir)
    const migrations = migrationState(db)
    const slot = join(dataDir, 'backups', slotFilename('daily'))
    const validation = validateBackupFile(slot)
    if (!validation.ok) {
      await closeDatabase()
      emit({ mode, migrations, validation })
      return 1
    }
    const restore = await performRestore(dataDir, slotFilename('daily'))
    let restoredFingerprint = null
    if (restore.ok) {
      const reopened = initDatabase(dataDir)
      await runMigrations(reopened, join(dataDir, 'attachments'))
      restoredFingerprint = fingerprint(reopened)
      await closeDatabase()
    }
    emit({ mode, migrations, validation, restore, fingerprint: restoredFingerprint })
    return restore.ok ? 0 : 1
  }

  console.error(`unknown mode: ${mode}`)
  return 2
}

process.exit(await main())
