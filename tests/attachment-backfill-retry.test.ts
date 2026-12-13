import { Database } from 'bun:sqlite'
import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { getAttachment, insertAttachment } from '../src/server/attachments/attachment-repository.js'
import { countAttachmentsAwaitingBytes } from '../src/server/backup/validation.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { requiredMigrationNames, runMigrations } from '../src/server/database/migrations.js'
import { ATTACHMENTS_DIR } from '../src/shared/constants/index.js'

/**
 * Regression for the interrupted ADR-014 backfill.
 *
 * One legacy attachment file missing used to strand a database forever:
 * boot 1 logged `attachment_backfill_incomplete`, kept `stored_name`, yet
 * recorded `011_signatureless_attachment_bytes` as applied while its
 * `bytes_stored` column was absent, so every `insertAttachment` failed with
 * "table attachments has no column named bytes_stored". Boot 2 changed
 * nothing, because `007_attachment_blobs` was already recorded and the
 * retry path returned early, so `008_drop_stored_name` was never retried.
 *
 * The fix must make boot 1 incomplete-but-usable (uploads work), boot 2
 * (after the missing file is restored) finish the backfill, and boot 3 a
 * no-op.
 */

const REAL_PNG = new Uint8Array(
  Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
    'base64'
  )
)

const PRESENT_ID = '11111111-1111-4111-8111-111111111111'
const MISSING_ID = '22222222-2222-4222-8222-222222222222'

let tempDir: string
let attachmentsDir: string
let db: ReturnType<typeof initDatabase>

function columnNames(handle: ReturnType<typeof initDatabase>): string[] {
  return (handle.query('PRAGMA table_info(attachments)').all() as Array<{ name: string }>).map(
    (c) => c.name
  )
}

function columnInfo(
  handle: ReturnType<typeof initDatabase>,
  name: string
): { name: string; notnull: number } | undefined {
  return (
    handle.query('PRAGMA table_info(attachments)').all() as Array<{ name: string; notnull: number }>
  ).find((c) => c.name === name)
}

function migrationNames(handle: ReturnType<typeof initDatabase>): string[] {
  return (handle.query('SELECT name FROM _migrations').all() as Array<{ name: string }>).map(
    (r) => r.name
  )
}

/** Builds the pre-ADR-014 shape: rows plus files, no blob column. */
function seedLegacyDatabase(): void {
  const legacy = new Database(join(tempDir, 'rtwiki.sqlite'))
  legacy.exec('PRAGMA journal_mode = WAL')
  legacy.exec(`
    CREATE TABLE IF NOT EXISTS _migrations (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      name TEXT NOT NULL UNIQUE,
      applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    )
  `)
  legacy.exec(`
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
  legacy
    .query(
      'INSERT INTO attachments (id, stored_name, mime_type, byte_size, original_name) VALUES (?, ?, ?, ?, ?)'
    )
    .run(PRESENT_ID, `${PRESENT_ID}.png`, 'image/png', REAL_PNG.byteLength, 'present.png')
  legacy
    .query(
      'INSERT INTO attachments (id, stored_name, mime_type, byte_size, original_name) VALUES (?, ?, ?, ?, ?)'
    )
    .run(MISSING_ID, `${MISSING_ID}.png`, 'image/png', REAL_PNG.byteLength, 'missing.png')
  legacy.close()
  // Only the present row's file exists. The missing row's file is restored
  // between boot 1 and boot 2, exactly as a user recovering a lost file would.
  writeFileSync(join(attachmentsDir, `${PRESENT_ID}.png`), REAL_PNG)
}

async function boot(): Promise<ReturnType<typeof initDatabase>> {
  await closeDatabase()
  db = initDatabase(tempDir)
  await runMigrations(db, attachmentsDir)
  return db
}

function insertUpload(id: string): void {
  insertAttachment(db, {
    id,
    mimeType: 'image/png',
    byteSize: REAL_PNG.byteLength,
    kind: 'image',
    extractedText: null,
    originalName: 'upload.png',
    checksum: null,
    data: REAL_PNG
  })
}

beforeEach(() => {
  tempDir = mkdtempSync(join(tmpdir(), 'rtwiki-backfill-retry-'))
  attachmentsDir = join(tempDir, ATTACHMENTS_DIR)
  mkdirSync(attachmentsDir, { recursive: true })
  db = initDatabase(tempDir)
})

afterEach(async () => {
  await closeDatabase()
  rmSync(tempDir, { recursive: true, force: true })
})

describe('interrupted attachment backfill', () => {
  it('boot 1 is incomplete but uploads work, boot 2 completes, boot 3 is a no-op', async () => {
    seedLegacyDatabase()

    // Boot 1: one file missing, so the backfill cannot finish.
    await boot()
    expect(columnNames(db)).toContain('stored_name')
    expect(columnNames(db)).toContain('bytes_stored')
    expect(columnNames(db)).toContain('data')
    // 007's column-add step is done and recorded; 008 and 011 are not,
    // because their work is not done. Recording either would strand the DB.
    expect(migrationNames(db)).toContain('007_attachment_blobs')
    expect(migrationNames(db)).not.toContain('008_drop_stored_name')
    expect(migrationNames(db)).not.toContain('011_signatureless_attachment_bytes')

    // The present row was copied; the missing row was not invented.
    const presentData = db.query('SELECT data FROM attachments WHERE id = ?').get(PRESENT_ID) as {
      data: Uint8Array | null
    }
    expect(presentData.data).not.toBeNull()
    expect(presentData.data ? new Uint8Array(presentData.data) : null).toEqual(REAL_PNG)
    const missingData = db.query('SELECT data FROM attachments WHERE id = ?').get(MISSING_ID) as {
      data: Uint8Array | null
    }
    expect(missingData.data).toBeNull()

    // Uploads work on the incomplete database. This is the auditor's
    // failure: insertAttachment writes bytes_stored (and omits stored_name).
    insertUpload('upload-after-boot1')
    expect(getAttachment(db, 'upload-after-boot1')?.originalName).toBe('upload.png')

    // A signature-less upload (data NULL, bytes_stored = 0) must not be
    // mistaken for a row still awaiting its bytes on the next boot.
    insertAttachment(db, {
      id: 'upload-signatureless-boot1',
      mimeType: 'text/plain',
      byteSize: 5,
      kind: 'document',
      extractedText: 'hello',
      originalName: 'notes.txt',
      checksum: null,
      data: null
    })
    expect(countAttachmentsAwaitingBytes(db)).toBe(1)

    // Restore the missing file, then boot 2.
    writeFileSync(join(attachmentsDir, `${MISSING_ID}.png`), REAL_PNG)
    await boot()

    expect(columnNames(db)).not.toContain('stored_name')
    expect(columnNames(db)).toContain('bytes_stored')
    expect(columnInfo(db, 'data')?.notnull).toBe(0)
    expect(migrationNames(db)).toContain('007_attachment_blobs')
    expect(migrationNames(db)).toContain('008_drop_stored_name')
    expect(migrationNames(db)).toContain('011_signatureless_attachment_bytes')
    // Required and present agree in both directions on a settled database.
    expect([...requiredMigrationNames()].sort()).toEqual([...migrationNames(db)].sort())

    // Both legacy rows now hold their bytes.
    for (const id of [PRESENT_ID, MISSING_ID]) {
      const row = db.query('SELECT data FROM attachments WHERE id = ?').get(id) as {
        data: Uint8Array | null
      }
      expect(row.data).not.toBeNull()
      expect(row.data ? new Uint8Array(row.data) : null).toEqual(REAL_PNG)
    }
    // Rows inserted while incomplete survived the drop of stored_name,
    // including the signature-less one with no bytes.
    expect(getAttachment(db, 'upload-after-boot1')).not.toBeNull()
    const sig = db
      .query('SELECT data, bytes_stored, extracted_text FROM attachments WHERE id = ?')
      .get('upload-signatureless-boot1') as {
      data: Uint8Array | null
      bytes_stored: number
      extracted_text: string | null
    }
    expect(sig.data).toBeNull()
    expect(sig.bytes_stored).toBe(0)
    expect(sig.extracted_text).toBe('hello')
    expect(countAttachmentsAwaitingBytes(db)).toBe(0)

    insertUpload('upload-after-boot2')
    expect(getAttachment(db, 'upload-after-boot2')).not.toBeNull()

    // Boot 3: no-op. Same migrations, same columns, same rows.
    const migrationsBefore = migrationNames(db)
    const columnsBefore = columnNames(db)
    const countBefore = (db.query('SELECT count(*) AS n FROM attachments').get() as { n: number }).n
    await boot()
    expect(migrationNames(db)).toEqual(migrationsBefore)
    expect(columnNames(db)).toEqual(columnsBefore)
    expect((db.query('SELECT count(*) AS n FROM attachments').get() as { n: number }).n).toBe(
      countBefore
    )
    insertUpload('upload-after-boot3')
    expect(getAttachment(db, 'upload-after-boot3')).not.toBeNull()
  })

  it('heals a database the old code left with 011 recorded but bytes_stored absent', async () => {
    seedLegacyDatabase()
    await boot()
    // Simulate the old buggy boot 1 outcome: 011 recorded, column absent.
    db.run('ALTER TABLE attachments DROP COLUMN bytes_stored')
    db.run("INSERT INTO _migrations (name) VALUES ('011_signatureless_attachment_bytes')")
    expect(columnNames(db)).not.toContain('bytes_stored')

    // Next boot (file still missing) must restore the column idempotently
    // even though 011 is already recorded, so uploads work again.
    await boot()
    expect(columnNames(db)).toContain('bytes_stored')
    expect(columnNames(db)).toContain('stored_name')
    expect(migrationNames(db)).not.toContain('008_drop_stored_name')
    insertUpload('upload-healed')
    expect(getAttachment(db, 'upload-healed')).not.toBeNull()

    // Restoring the file lets a later boot finish the backfill.
    writeFileSync(join(attachmentsDir, `${MISSING_ID}.png`), REAL_PNG)
    await boot()
    expect(columnNames(db)).not.toContain('stored_name')
    expect(columnNames(db)).toContain('bytes_stored')
    expect(migrationNames(db)).toContain('008_drop_stored_name')
    expect(migrationNames(db)).toContain('011_signatureless_attachment_bytes')
    expect([...requiredMigrationNames()].sort()).toEqual([...migrationNames(db)].sort())
    expect(getAttachment(db, 'upload-healed')).not.toBeNull()
  })

  it('leaves a fresh database settled and unchanged on a second boot', async () => {
    await boot()
    expect(columnNames(db)).not.toContain('stored_name')
    expect(columnNames(db)).toContain('bytes_stored')
    expect(columnInfo(db, 'data')?.notnull).toBe(0)
    expect([...requiredMigrationNames()].sort()).toEqual([...migrationNames(db)].sort())
    insertUpload('fresh-upload')
    const before = migrationNames(db)
    await boot()
    expect(migrationNames(db)).toEqual(before)
    expect(getAttachment(db, 'fresh-upload')).not.toBeNull()
  })
})
