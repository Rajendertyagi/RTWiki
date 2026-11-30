import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { PageVersionConflictError } from '../src/server/repositories/page-repository.js'
import * as service from '../src/server/services/page-service.js'
import {
  canConvertPage,
  convertPage,
  PageValidationError
} from '../src/server/services/page-service.js'

function makeTempDir(): string {
  const dir = join(
    tmpdir(),
    `rtwiki-convert-test-${Date.now()}-${Math.random().toString(36).slice(2)}`
  )
  mkdirSync(dir, { recursive: true })
  return dir
}

describe('conversion foundation', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  it('rejects unsupported conversion pairs', () => {
    expect(canConvertPage('rich', 'html')).toBe(false)
    expect(canConvertPage('markdown', 'code')).toBe(false)
    expect(canConvertPage('rich', 'rich')).toBe(false)
  })

  it('rejects a stale expected version before checking pairs', () => {
    const page = service.createPage(db, { title: 'Convert me', pageType: 'rich', content: '' })
    expect(() =>
      convertPage(db, page.id, { targetType: 'html', expectedVersion: page.version + 1 })
    ).toThrow(PageVersionConflictError)
  })

  it('refuses a valid request with a clear validation error and leaves the page untouched', () => {
    const page = service.createPage(db, { title: 'Keep me', pageType: 'rich', content: '' })
    expect(() =>
      convertPage(db, page.id, { targetType: 'html', expectedVersion: page.version })
    ).toThrow(PageValidationError)
    const after = service.getPage(db, page.id)
    expect(after?.pageType).toBe('rich')
    expect(after?.version).toBe(page.version)
    expect(after?.content).toBe(page.content)
  })

  it('returns null for a missing page', () => {
    expect(
      convertPage(db, '00000000-0000-4000-8000-000000000000', {
        targetType: 'html',
        expectedVersion: 1
      })
    ).toBeNull()
  })
})
