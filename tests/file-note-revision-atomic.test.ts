import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { attachmentIdsInRetainedRevisions } from '../src/server/attachments/attachment-references.js'
import { insertAttachment } from '../src/server/attachments/attachment-repository.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { createPage } from '../src/server/services/page-service.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'
import {
  attachmentIdFromUrl,
  attachmentUrlFor,
  parseFileContent,
  serializeFileContent
} from '../src/shared/schemas/file-content.js'

/**
 * Phase 5 audit correction — a File Note revision is ONE transaction.
 *
 * The old client did `uploadDocumentRecord(file)` then `persist(next)` as two
 * calls, so a successful upload followed by a failed page save orphaned the
 * attachment. `POST /api/import/file-note-revision` now stores the bytes,
 * captures the before_update revision, CAS-updates the page and logs the
 * operation in a single `BEGIN IMMEDIATE`. These tests assert both halves: a
 * stale version leaves nothing behind, and a success commits exactly one of
 * each record while the retained revision still protects the old bytes.
 */

const BASE = 'http://localhost'
const PDF_MIME = 'application/pdf'

function fileContent(id: string, name: string): string {
  return serializeFileContent({
    version: 1,
    attachmentUrl: attachmentUrlFor(id),
    displayName: name,
    detectedFormat: PDF_MIME
  })
}

function makeDeps(tempDir: string): AppDependencies {
  const db = initDatabase(tempDir)
  return {
    coordinator: new ShutdownCoordinator({
      stopGracefully: async () => {},
      closeDatabase: async () => {},
      logInfo: () => {},
      logWarn: () => {},
      logError: () => {},
      closeLogger: async () => {}
    }),
    token: randomUUID(),
    getDb: () => db,
    logger: {
      info: () => {},
      warn: () => {},
      error: () => {},
      close: async () => {}
    } as unknown as import('../src/server/logging/index.js').Logger,
    frontendDistDir: '',
    debugEventSink: { append: () => {} },
    host: '127.0.0.1',
    dataDir: tempDir
  }
}

function counts(db: ReturnType<typeof initDatabase>): Record<string, number> {
  const out: Record<string, number> = {}
  for (const table of ['attachments', 'page_revisions', 'operation_log']) {
    out[table] = (db.query(`SELECT count(*) AS n FROM ${table}`).get() as { n: number }).n
  }
  return out
}

interface RevisionResponse {
  page?: { id: string; content: string; version: number }
  attachmentId?: string
  error?: string
  code?: string
}

describe('File Note revision replacement is atomic', () => {
  let tempDir: string
  let app: ReturnType<typeof createApp>
  let db: ReturnType<typeof initDatabase>

  beforeAll(async () => {
    tempDir = join(tmpdir(), `rtwiki-file-note-revision-${Date.now()}-${randomUUID().slice(0, 8)}`)
    mkdirSync(tempDir, { recursive: true })
    const deps = makeDeps(tempDir)
    db = deps.getDb()
    await runMigrations(db)
    app = createApp(deps)
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  function addAttachment(id: string, text: string): void {
    const bytes = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31])
    insertAttachment(db, {
      id,
      mimeType: PDF_MIME,
      byteSize: bytes.byteLength,
      kind: 'document',
      extractedText: text,
      originalName: `${id}.pdf`,
      checksum: null,
      data: bytes
    })
  }

  async function replace(
    pageId: string,
    expectedVersion: number
  ): Promise<{ status: number; body: RevisionResponse }> {
    const form = new FormData()
    form.append('file', new File(['new document words'], 'new.txt', { type: 'text/plain' }))
    form.append('pageId', pageId)
    form.append('expectedVersion', String(expectedVersion))
    form.append('displayName', 'new.txt')
    form.append('detectedFormat', 'text/plain')
    const res = await app.request(`${BASE}/api/import/file-note-revision`, {
      method: 'POST',
      body: form
    })
    return { status: res.status, body: (await res.json()) as RevisionResponse }
  }

  it('a stale version returns 409 with no attachment, revision or operation row', async () => {
    addAttachment('old-id', 'old document words')
    const page = createPage(db, {
      title: 'Stale target',
      pageType: 'file',
      content: fileContent('old-id', 'old.pdf')
    })
    const before = counts(db)

    const result = await replace(page.id, page.version + 99)
    expect(result.status).toBe(409)
    expect(result.body.code).toBe('version_conflict')
    expect(counts(db)).toEqual(before)

    // The page is byte-identical: no CAS write happened either.
    const stored = db.query('SELECT content, version FROM pages WHERE id = ?').get(page.id) as {
      content: string
      version: number
    }
    expect(stored.content).toBe(fileContent('old-id', 'old.pdf'))
    expect(stored.version).toBe(page.version)
  })

  it('a revision on a non-Document page is a 400 validation error, not a 500, and rolls back', async () => {
    const page = createPage(db, {
      title: 'Not a document',
      pageType: 'markdown',
      content: JSON.stringify({ version: 1, markdown: '# hi' })
    })
    const before = counts(db)

    const result = await replace(page.id, page.version)
    expect(result.status).toBe(400)
    expect(result.body.code).toBe('invalid_field')
    expect(result.body.error).toContain('Document')
    expect(counts(db)).toEqual(before)
  })

  it('a success commits one attachment, one revision and one operation, and protects the old bytes', async () => {
    addAttachment('protected-old-id', 'unique old phrase')
    const page = createPage(db, {
      title: 'Replace me',
      pageType: 'file',
      content: fileContent('protected-old-id', 'old.pdf')
    })
    const before = counts(db)

    const result = await replace(page.id, page.version)
    expect(result.status).toBe(200)
    expect(typeof result.body.attachmentId).toBe('string')
    const newId = result.body.attachmentId ?? ''
    expect(newId.length).toBeGreaterThan(0)
    expect(newId).not.toBe('protected-old-id')

    // The page now references the new id through the canonical URL.
    const stored = db.query('SELECT content, version FROM pages WHERE id = ?').get(page.id) as {
      content: string
      version: number
    }
    const parsed = parseFileContent(stored.content)
    expect(parsed.ok).toBe(true)
    if (!parsed.ok) return
    expect(attachmentIdFromUrl(parsed.content.attachmentUrl)).toBe(newId)
    expect(stored.version).toBe(page.version + 1)

    // Exactly one of each record, all committed together.
    const after = counts(db)
    expect(after.attachments).toBe(before.attachments + 1)
    expect(after.page_revisions).toBe(before.page_revisions + 1)
    expect(after.operation_log).toBe(before.operation_log + 1)

    const revision = db
      .query(
        'SELECT content, capture_kind, version FROM page_revisions WHERE page_id = ? ORDER BY rowid DESC LIMIT 1'
      )
      .get(page.id) as { content: string; capture_kind: string; version: number }
    expect(revision.capture_kind).toBe('before_update')
    expect(revision.content).toBe(fileContent('protected-old-id', 'old.pdf'))
    expect(revision.version).toBe(page.version)

    const operation = db
      .query(
        'SELECT operation_kind, status FROM operation_log WHERE target_page_id = ? ORDER BY rowid DESC LIMIT 1'
      )
      .get(page.id) as { operation_kind: string; status: string }
    expect(operation.operation_kind).toBe('page.update')
    expect(operation.status).toBe('committed')

    // The retained before_update revision still holds the old canonical URL,
    // so the retention sweep must not reclaim the bytes a restore would need.
    expect(attachmentIdsInRetainedRevisions(db).has('protected-old-id')).toBe(true)
  })
})
