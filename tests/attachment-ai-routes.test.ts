import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { writeAiToolsSettings } from '../src/server/settings/index.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'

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
  let app: ReturnType<typeof createApp>

  beforeAll(async () => {
    tempDir = makeTempDir()
    const db = initDatabase(tempDir)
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

  async function uploadPng(): Promise<AttachmentSummary> {
    const form = new FormData()
    form.set('file', new File([REAL_PNG], 'pixel.png', { type: 'image/png' }))
    const res = await app.request('/api/attachments', { method: 'POST', body: form })
    expect(res.status, 'PNG upload').toBe(201)
    const body = (await res.json()) as { attachment: AttachmentSummary }
    return body.attachment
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
