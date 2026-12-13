import { Database } from 'bun:sqlite'
import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { existsSync, mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { slotFilename, slotPath } from '../src/server/backup/backup-service.js'
import { performRestore } from '../src/server/backup/restore-service.js'
import { closeDatabase, type Database as Db, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { DATABASE_FILENAME } from '../src/shared/constants/index.js'

/**
 * A restore that fails partway must leave the wiki exactly as it was.
 *
 * Both defects this file guards had no test, which is how they shipped:
 *
 *  1. The rollback condition tested `!existsSync(live)`, and a failed copy
 *     normally *leaves* a truncated `live` behind. So the rollback was skipped
 *     for the common case and RTWiki was left pointed at a file that cannot be
 *     opened, with the only intact copy under the pre-restore name.
 *  2. The rollback deleted the backup it was restoring from, so a failed restore
 *     destroyed the only intact copy of the user's data.
 *  3. A failed restore returned without reopening the database it had closed
 *     before the swap, leaving the still-running server with no usable handle
 *     even though the rolled-back wiki on disk was intact. The child below
 *     queries `getDb()` after the failure with no manual re-init, which is
 *     what a live server would do.
 *  4. A reopen failure after a successful rollback was swallowed, so the
 *     swap-failed detail claimed a rollback the server could not serve. The
 *     'reopen-fails' child below mocks `initDatabase` to throw on reopen and
 *     asserts `reopenError` is surfaced instead.
 *
 * The failure is forced in a CHILD PROCESS rather than with `mock.module`.
 * `mock.module` cannot be undone and leaks into every later test file in the
 * same `bun test` process -- not theoretical: with the mock installed in-process,
 * ten unrelated backup tests failed. A child gets a clean module registry, so the
 * parent can then assert on the real filesystem and perform a real retry, and the
 * production code needs no test-only seam.
 */

let tempDir: string
let db: Db

const modulePath = (relative: string): string =>
  new URL(relative, import.meta.url).pathname.replace(/^\//, '')

const IMPORTS = [
  ['DATABASE', '../src/server/database/index.ts'],
  ['MIGRATIONS', '../src/server/database/migrations.ts'],
  ['BACKUP_SERVICE', '../src/server/backup/backup-service.ts'],
  ['RESTORE', '../src/server/backup/restore-service.ts'],
  ['REPOSITORY', '../src/server/repositories/page-repository.ts']
] as const

interface FailureReport {
  ok: boolean
  reason?: { kind: string; detail?: string; reopenError?: string }
  slotSizeBefore: number
  slotSizeAfter: number
  slotIdentical: boolean
  slotExists: boolean
  dbUsableAfterFailure: boolean
  titlesAfterFailure: string[]
}

/**
 * In a child process: migrate, seed, back up, measure the slot, force the
 * replacement to fail, then report what the slot looks like afterwards.
 *
 * `behaviour: 'partial'` is what a full disk does -- the destination is created
 * and partly written before the write errors. `'none'` is a refusal that never
 * creates the destination.
 */
async function childForcesFailure(
  behaviour: 'partial' | 'none' | 'reopen-fails'
): Promise<FailureReport> {
  const script = join(tempDir, `fail-${behaviour}.ts`)
  const importLines = IMPORTS.map(
    ([name, rel]) => `import * as ${name} from ${JSON.stringify(modulePath(rel))}`
  ).join('\n')

  writeFileSync(
    script,
    [
      `import { mock } from 'bun:test'`,
      `import { createHash } from 'node:crypto'`,
      importLines,
      `const [dataDir, file, mode] = process.argv.slice(2)`,
      `const realFs = await import('node:fs')`,
      `const db = DATABASE.initDatabase(dataDir)`,
      `await MIGRATIONS.runMigrations(db, dataDir + '/attachments')`,
      // The order matters and mirrors reality: the backup is taken, and only then
      // does the wiki change. So the backup holds 'Before' alone, the live
      // database holds both, and a correct restore visibly undoes 'After'.
      `REPOSITORY.createPage(db, crypto.randomUUID(), 'Before', 'rich', 'before body', 'before body',`,
      `  { parentId: null, position: REPOSITORY.nextChildPosition(db, null) })`,
      `const backup = await BACKUP_SERVICE.createBackup(dataDir, db, 'daily')`,
      `if (!backup.ok) { process.stdout.write(JSON.stringify({ ok: false, reason: { kind: 'setup' } })); process.exit(0) }`,
      `REPOSITORY.createPage(db, crypto.randomUUID(), 'After', 'rich', 'after body', 'after body',`,
      `  { parentId: null, position: REPOSITORY.nextChildPosition(db, null) })`,
      `const slot = dataDir + '/backups/rtwiki-backup-daily'`,
      `const sizeBefore = realFs.statSync(slot).size`,
      `const hashBefore = createHash('sha256').update(realFs.readFileSync(slot)).digest('hex')`,
      `mock.module('node:fs', () => ({ ...realFs, copyFileSync: (src, dest) => {`,
      `  if (mode === 'partial') realFs.writeFileSync(dest, realFs.readFileSync(src).subarray(0, 200))`,
      `  throw new Error('ENOSPC: no space left on device')`,
      `} }))`,
      // 'reopen-fails': the swap still fails and rolls back, but the reopen
      // inside performRestore throws. Mocking the database module (spread of
      // the real one, initDatabase replaced) keeps closeDatabase/getDb real
      // for the assertions below while forcing that one call to fail.
      `if (mode === 'reopen-fails') mock.module(${JSON.stringify(modulePath('../src/server/database/index.ts'))}, () => ({ ...DATABASE, initDatabase: () => { throw new Error('forced reopen failure') } }))`,
      `const outcome = await RESTORE.performRestore(dataDir, file)`,
      // The service must have reopened the rolled-back database itself: query
      // through getDb() with NO manual initDatabase here. Before the fix this
      // threw "Database not initialized" and the server was left unusable.
      `let dbUsableAfterFailure = false`,
      `let titlesAfterFailure = []`,
      `try {`,
      `  const handle = DATABASE.getDb()`,
      `  titlesAfterFailure = handle.query("SELECT title FROM pages WHERE deleted_at IS NULL ORDER BY title").all().map((r) => r.title)`,
      `  dbUsableAfterFailure = true`,
      `} catch { dbUsableAfterFailure = false }`,
      `await DATABASE.closeDatabase()`,
      `const exists = realFs.existsSync(slot)`,
      `const sizeAfter = exists ? realFs.statSync(slot).size : -1`,
      `const hashAfter = exists`,
      `  ? createHash('sha256').update(realFs.readFileSync(slot)).digest('hex') : ''`,
      `process.stdout.write(JSON.stringify({`,
      `  ...outcome, slotSizeBefore: sizeBefore, slotSizeAfter: sizeAfter,`,
      `  slotIdentical: hashBefore === hashAfter, slotExists: exists,`,
      `  dbUsableAfterFailure, titlesAfterFailure`,
      `}))`
    ].join('\n')
  )

  const proc = Bun.spawn(['bun', 'run', script, tempDir, slotFilename('daily'), behaviour], {
    stdout: 'pipe',
    stderr: 'pipe'
  })
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
    proc.exited
  ])
  if (exitCode !== 0) {
    throw new Error(`child failed (${exitCode}): ${stderr}${stdout}`)
  }
  const payload = stdout.trim().split(/\r?\n/).filter(Boolean).pop() ?? '{}'
  return JSON.parse(payload) as FailureReport
}

function titlesOf(path: string): string[] {
  const handle = new Database(path, { readonly: true })
  try {
    return (
      handle
        .query('SELECT title FROM pages WHERE deleted_at IS NULL ORDER BY title')
        .all() as Array<{
        title: string
      }>
    ).map((r) => r.title)
  } finally {
    handle.close()
  }
}

beforeEach(() => {
  tempDir = mkdtempSync(join(tmpdir(), 'rtwiki-rollback-'))
  mkdirSync(join(tempDir, 'backups'), { recursive: true })
  mkdirSync(join(tempDir, 'attachments'), { recursive: true })
})

afterEach(async () => {
  await closeDatabase()
  rmSync(tempDir, { recursive: true, force: true })
})

describe('a replacement that fails after the database was moved aside', () => {
  it('leaves a valid live database when the copy leaves a truncated file behind', async () => {
    // The common case, and the one the inverted guard skipped: the half-written
    // file exists, so `!existsSync(live)` was false and nothing was rolled back.
    const report = await childForcesFailure('partial')
    expect(report.ok).toBe(false)
    expect(report.reason?.kind).toBe('swap-failed')
    expect(report.reason?.reopenError).toBeUndefined()
    // The service reopened the rolled-back database itself (the child queried
    // getDb() with no manual initDatabase), so the running server stays usable.
    expect(report.dbUsableAfterFailure).toBe(true)
    expect(report.titlesAfterFailure).toEqual(['After', 'Before'])

    const live = join(tempDir, DATABASE_FILENAME)
    expect(existsSync(live)).toBe(true)
    // A truncated 200-byte file raises "database disk image is malformed" here,
    // so opening it is itself the assertion that no partial file survived.
    expect(titlesOf(live)).toEqual(['After', 'Before'])
    expect(statSync(live).size).toBeGreaterThan(1000)
  })

  it('rolls back when the copy fails before creating any live file', async () => {
    const report = await childForcesFailure('none')
    expect(report.ok).toBe(false)
    expect(report.reason?.kind).toBe('swap-failed')
    expect(report.reason?.reopenError).toBeUndefined()
    expect(report.dbUsableAfterFailure).toBe(true)
    expect(report.titlesAfterFailure).toEqual(['After', 'Before'])

    const live = join(tempDir, DATABASE_FILENAME)
    expect(existsSync(live)).toBe(true)
    expect(titlesOf(live)).toEqual(['After', 'Before'])
  })

  it('surfaces reopenError when the rolled-back database cannot be reopened', async () => {
    const report = await childForcesFailure('reopen-fails')
    expect(report.ok).toBe(false)
    expect(report.reason?.kind).toBe('swap-failed')
    expect(report.reason?.reopenError).toContain('forced reopen failure')
    // The reopen failed, so no usable handle is left behind -- and that is
    // reported via reopenError above rather than hidden behind the swap detail.
    expect(report.dbUsableAfterFailure).toBe(false)
    expect(report.titlesAfterFailure).toEqual([])
    expect(report.slotExists).toBe(true)
    expect(report.slotIdentical).toBe(true)
  })

  it('never deletes the backup it was restoring from', async () => {
    // The regression: the old rollback deleted `source` here, so a failed restore
    // consumed the slot and left nothing to retry from.
    for (const behaviour of ['partial', 'none'] as const) {
      const scratch = mkdtempSync(join(tmpdir(), `rtwiki-slot-${behaviour}-`))
      mkdirSync(join(scratch, 'backups'), { recursive: true })
      mkdirSync(join(scratch, 'attachments'), { recursive: true })
      const outer = tempDir
      tempDir = scratch
      try {
        const report = await childForcesFailure(behaviour)
        expect(report.ok).toBe(false)
        expect(report.slotExists).toBe(true)
        expect(report.slotSizeAfter).toBe(report.slotSizeBefore)
        expect(report.slotIdentical).toBe(true)
        // Still a usable database, not a truncated one, and still holding only
        // what it held when it was taken.
        expect(titlesOf(slotPath(scratch, 'daily'))).toEqual(['Before'])
      } finally {
        tempDir = outer
        rmSync(scratch, { recursive: true, force: true })
      }
    }
  })

  it('leaves a separate attempt able to succeed', async () => {
    const report = await childForcesFailure('partial')
    expect(report.ok).toBe(false)
    expect(report.slotExists).toBe(true)
    expect(report.slotIdentical).toBe(true)
    // In the child's own process the service had already reopened the DB.
    expect(report.dbUsableAfterFailure).toBe(true)
    expect(report.titlesAfterFailure).toEqual(['After', 'Before'])

    // The parent's module registry was never mocked, so this is a genuine retry
    // against the genuine filesystem. This parent process never opened the
    // child's database, so it must bootstrap as a fresh start would --
    // initDatabase + migrations to populate the required set the schema
    // check compares against. That is not a workaround for a closed handle:
    // the child report above proves the service reopened it in-process.
    db = initDatabase(tempDir)
    await runMigrations(db, join(tempDir, 'attachments'))

    const retried = await performRestore(tempDir, slotFilename('daily'))
    expect(retried.ok).toBe(true)
    if (!retried.ok) return

    // The backup's content ('Before' only), not the pre-restore state.
    expect(titlesOf(join(tempDir, DATABASE_FILENAME))).toEqual(['Before'])
  })
})
