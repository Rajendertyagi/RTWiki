import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { writeAiToolsSettings } from '../src/server/settings/index.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'
import { buildCfbFixture, buildOdtFixture, ODT_TOKEN } from './utils/office-fixtures.js'

/**
 * AI attachment read surface (ADR-057, Phase 1):
 * `GET /api/pages/:id/attachments` and `GET /api/attachments`.
 *
 * Both are metadata-only and living-only; neither leaks bytes or extracted
 * text (text is served by the separate `/text` or `/markdown` tools).
 */

/** A real, valid 1x1 PNG (detection reads the signature). */
const REAL_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64'
)

interface AttachmentSummary {
  id: string
  originalName: string | null
  mimeType: string
  kind: string
  byteSize: number
  hasExtractedText: boolean
}

function makeTempDir(): string {
  const dir = join(tmpdir(), `rtwiki-attachment-ai-${Date.now()}-${randomUUID().slice(0, 8)}`)
  mkdirSync(dir, { recursive: true })
  return dir
}

function makeDeps(tempDir: string, db: ReturnType<typeof initDatabase>): AppDependencies {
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
    dataDir: tempDir,
    debugEventSink: { append: () => {} },
    host: '127.0.0.1'
  }
}

describe('AI attachment read surface', () => {
  let tempDir: string
  let db: ReturnType<typeof initDatabase>
  let app: ReturnType<typeof createApp>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
    writeAiToolsSettings(() => db, {
      enabled: true,
      groups: { pages: true, attachments: true, schedule: true, settings: true, import: true }
    })
    app = createApp(makeDeps(tempDir, db))
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  async function uploadFile(
    name: string,
    mimeType: string,
    buffer: Uint8Array
  ): Promise<AttachmentSummary> {
    const form = new FormData()
    // Copy into a plain ArrayBuffer-backed view: Buffer's ArrayBufferLike is not
    // assignable to BlobPart under strict TS.
    const bytes = new Uint8Array(buffer)
    form.set('file', new File([bytes.buffer], name, { type: mimeType }))
    const res = await app.request('/api/attachments', { method: 'POST', body: form })
    expect(res.status, `${name} upload`).toBe(201)
    const body = (await res.json()) as { attachment: AttachmentSummary }
    return body.attachment
  }

  async function uploadPng(): Promise<AttachmentSummary> {
    return uploadFile('pixel.png', 'image/png', REAL_PNG)
  }

  async function createPageReferencing(attachmentId: string): Promise<string> {
    const res = await app.request('/api/pages', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        title: `AI attachment probe ${randomUUID()}`,
        pageType: 'markdown',
        content: JSON.stringify({
          version: 1,
          markdown: `![probe](/api/attachments/${attachmentId}/view)`
        })
      })
    })
    expect(res.status, 'page create').toBe(201)
    const body = (await res.json()) as { page: { id: string } }
    return body.page.id
  }

  it('lists the living attachments a page references, metadata only', async () => {
    const attachment = await uploadPng()
    const pageId = await createPageReferencing(attachment.id)
    const res = await app.request(`/api/pages/${pageId}/attachments`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as { attachments: AttachmentSummary[]; total: number }
    expect(body.total).toBe(1)
    expect(body.attachments[0]).toEqual({
      id: attachment.id,
      originalName: 'pixel.png',
      mimeType: 'image/png',
      kind: 'image',
      byteSize: attachment.byteSize,
      hasExtractedText: false
    })
    // Metadata only: no bytes, no extracted text field.
    expect(Object.keys(body.attachments[0]).sort()).toEqual([
      'byteSize',
      'hasExtractedText',
      'id',
      'kind',
      'mimeType',
      'originalName'
    ])
  })

  it('returns 404 for an unknown or trashed page', async () => {
    const missing = await app.request(`/api/pages/${randomUUID()}/attachments`)
    expect(missing.status).toBe(404)

    const attachment = await uploadPng()
    const pageId = await createPageReferencing(attachment.id)
    const trash = await app.request(`/api/pages/${pageId}`, { method: 'DELETE' })
    expect(trash.status).toBe(200)
    const trashed = await app.request(`/api/pages/${pageId}/attachments`)
    expect(trashed.status).toBe(404)
  })

  it('paginates the global living list and refuses invalid windows', async () => {
    await uploadPng()
    await uploadPng()
    const first = await app.request('/api/attachments?limit=1&offset=0')
    expect(first.status).toBe(200)
    const firstBody = (await first.json()) as { attachments: AttachmentSummary[]; total: number }
    expect(firstBody.attachments).toHaveLength(1)
    expect(firstBody.total).toBeGreaterThanOrEqual(2)
    const second = await app.request('/api/attachments?limit=1&offset=1')
    const secondBody = (await second.json()) as { attachments: AttachmentSummary[] }
    expect(secondBody.attachments[0]?.id).not.toBe(firstBody.attachments[0]?.id)

    for (const query of ['limit=0', 'limit=101', 'limit=abc', 'offset=-1', 'offset=1.5']) {
      const bad = await app.request(`/api/attachments?${query}`)
      expect(bad.status, query).toBe(400)
    }
  })

  it('converts CSV to a Markdown table', async () => {
    const csv = await uploadFile('table.csv', 'text/csv', Buffer.from('a,b\n1,2\n'))
    const res = await app.request(`/api/attachments/${csv.id}/markdown`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      markdown: string
      truncated: boolean
      images: string[]
      warnings: unknown[]
    }
    expect(body.markdown).toContain('| a | b |')
    expect(body.markdown).toContain('| 1 | 2 |')
    expect(body.truncated).toBe(false)
  })

  it('converts a DOCX through the shared server converter', async () => {
    const docx = readFileSync(resolve('tests/fixtures/office-spike/sample.docx'))
    const attachment = await uploadFile(
      'sample.docx',
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
      docx
    )
    const res = await app.request(`/api/attachments/${attachment.id}/markdown`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as { markdown: string; images: string[] }
    expect(body.markdown.length).toBeGreaterThan(0)
    expect(Array.isArray(body.images)).toBe(true)
  })

  it('converts a PDF through the shared server converter', async () => {
    const pdf = readFileSync(resolve('tests/fixtures/office-spike/sample.pdf'))
    const attachment = await uploadFile('sample.pdf', 'application/pdf', pdf)
    const res = await app.request(`/api/attachments/${attachment.id}/markdown`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      markdown: string
      truncated: boolean
      images: string[]
    }
    expect(body.markdown.length).toBeGreaterThan(0)
    expect(body.truncated).toBe(false)
    expect(Array.isArray(body.images)).toBe(true)
  })

  it('converts an XLSX through the shared server converter', async () => {
    const xlsx = readFileSync(resolve('tests/fixtures/office-spike/sample.xlsx'))
    const attachment = await uploadFile(
      'sample.xlsx',
      'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
      xlsx
    )
    const res = await app.request(`/api/attachments/${attachment.id}/markdown`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      markdown: string
      truncated: boolean
      images: string[]
    }
    expect(body.markdown.length).toBeGreaterThan(0)
    expect(body.truncated).toBe(false)
    expect(Array.isArray(body.images)).toBe(true)
  })

  it('converts a PPTX through the shared server converter', async () => {
    const pptx = readFileSync(resolve('tests/fixtures/office-spike/sample.pptx'))
    const attachment = await uploadFile(
      'sample.pptx',
      'application/vnd.openxmlformats-officedocument.presentationml.presentation',
      pptx
    )
    const res = await app.request(`/api/attachments/${attachment.id}/markdown`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      markdown: string
      truncated: boolean
      images: string[]
    }
    expect(body.markdown.length).toBeGreaterThan(0)
    expect(body.truncated).toBe(false)
    expect(Array.isArray(body.images)).toBe(true)
  })

  it('converts OpenDocument and RTF through the same route', async () => {
    const odt = await uploadFile(
      'sample.odt',
      'application/vnd.oasis.opendocument.text',
      buildOdtFixture()
    )
    const odtRes = await app.request(`/api/attachments/${odt.id}/markdown`)
    expect(odtRes.status).toBe(200)
    expect(((await odtRes.json()) as { markdown: string }).markdown).toContain(ODT_TOKEN)

    const rtf = await uploadFile(
      'sample.rtf',
      'application/rtf',
      Buffer.from('{\\rtf1\\ansi RTF probe text}')
    )
    const rtfRes = await app.request(`/api/attachments/${rtf.id}/markdown`)
    expect(rtfRes.status).toBe(200)
    expect(((await rtfRes.json()) as { markdown: string }).markdown).toContain('RTF probe text')
  })

  it('returns text verbatim and truncates at the shared cap', async () => {
    const attachment = await uploadFile('long.txt', 'text/plain', Buffer.from('x'.repeat(100_001)))
    const res = await app.request(`/api/attachments/${attachment.id}/markdown`)
    const body = (await res.json()) as { markdown: string; truncated: boolean }
    expect(body.truncated).toBe(true)
    expect(body.markdown.length).toBe(100_000)
  })

  it('refuses legacy Office explicitly and non-documents as unconvertible', async () => {
    const legacy = await uploadFile('old.doc', 'application/msword', buildCfbFixture())
    const legacyRes = await app.request(`/api/attachments/${legacy.id}/markdown`)
    expect(legacyRes.status).toBe(422)
    expect(((await legacyRes.json()) as { code: string }).code).toBe('legacy_view_only')

    const image = await uploadPng()
    const imageRes = await app.request(`/api/attachments/${image.id}/markdown`)
    expect(imageRes.status).toBe(415)
  })

  it('answers bytes_unavailable when the stored bytes are gone', async () => {
    const attachment = await uploadFile(
      'probe.txt',
      'text/plain',
      Buffer.from('bytes unavailable probe')
    )
    db.run('UPDATE attachments SET data = NULL WHERE id = ?', [attachment.id])
    const res = await app.request(`/api/attachments/${attachment.id}/markdown`)
    expect(res.status).toBe(422)
    expect(((await res.json()) as { code: string }).code).toBe('bytes_unavailable')
  })

  it('returns 404 for an unknown attachment id', async () => {
    const res = await app.request(`/api/attachments/${randomUUID()}/markdown`)
    expect(res.status).toBe(404)
  })

  it('excludes trashed attachments from both lists', async () => {
    const attachment = await uploadPng()
    const pageId = await createPageReferencing(attachment.id)
    const trash = await app.request(`/api/attachments/${attachment.id}`, { method: 'DELETE' })
    expect(trash.status).toBe(200)
    const pageList = (await (await app.request(`/api/pages/${pageId}/attachments`)).json()) as {
      attachments: AttachmentSummary[]
      total: number
    }
    expect(pageList.total).toBe(0)
    const global = (await (await app.request('/api/attachments?limit=100')).json()) as {
      attachments: AttachmentSummary[]
    }
    expect(global.attachments.some((entry) => entry.id === attachment.id)).toBe(false)
  })
})
