import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'
import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '../src/shared/constants/index.js'
import { parseMarkdownPageContent } from '../src/shared/schemas/markdown-content.js'

/**
 * `POST /api/import` over real HTTP, with the app-wide guards mounted.
 *
 * The route is a thin consumer of the one ingest pipeline, so these tests check
 * the envelope it owns — media type, field validation, structured refusals,
 * cross-origin and Host guards, cache headers — and that a real Markdown file
 * lands in `pages.content` with its line breaks intact.
 */

const BASE = 'http://localhost'
const FENCED = '# H\n\n- a\n- b\n\n```js\ncode\n```'

function makeTempDir(): string {
  return join(tmpdir(), `rtwiki-import-api-${Date.now()}-${randomUUID().slice(0, 8)}`)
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

function mdFile(body = '# Note\n\nBody', name = 'note.md'): File {
  return new File([body], name, { type: 'text/markdown' })
}

function formWith(file: File, extra: Record<string, string> = {}): FormData {
  const form = new FormData()
  form.append('file', file)
  for (const [key, value] of Object.entries(extra)) form.append(key, value)
  return form
}

interface ImportResponse {
  page: { id: string; title: string; pageType: string; content: string } | null
  attachment: { id: string; mimeType: string; byteSize: number }
  provenance: { id: string; pageId: string; sourceKind: string; originalName: string } | null
  warnings: Array<{ code: string; message: string }>
  error?: string
  code?: string
}

describe('POST /api/import', () => {
  let tempDir: string
  let app: ReturnType<typeof createApp>
  let db: ReturnType<typeof initDatabase>

  beforeAll(async () => {
    tempDir = makeTempDir()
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

  it('returns 201 with page, attachment, provenance and warnings', async () => {
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(mdFile('# Photosynthesis\n\nLight becomes sugar.'))
    })
    expect(res.status).toBe(201)
    const body = (await res.json()) as ImportResponse
    expect(body.page).toBeDefined()
    expect(body.attachment).toBeDefined()
    expect(body.provenance).toBeDefined()
    expect(Array.isArray(body.warnings)).toBe(true)
    expect(body.page!.title).toBe('note')
    expect(body.page!.pageType).toBe('markdown')
    expect(body.provenance!.sourceKind).toBe('file')
    expect(body.provenance!.originalName).toBe('note.md')
    expect(body.provenance!.pageId).toBe(body.page!.id)
    expect(body.attachment.mimeType).toBe('text/markdown')

    // The page is real, not just a response shape.
    const stored = db.query('SELECT content FROM pages WHERE id = ?').get(body.page!.id) as {
      content: string
    }
    expect(stored.content).toBe(body.page!.content)
  })

  it('refuses a non-multipart body with 415 wrong_media_type', async () => {
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ file: 'not a file' })
    })
    expect(res.status).toBe(415)
    const body = (await res.json()) as ImportResponse
    expect(body.code).toBe('wrong_media_type')
    expect(body.error).toBeTruthy()
  })

  it('refuses an oversized body with 413 before reading it', async () => {
    // bodyLimit checks the declared Content-Length first, so an honest
    // oversized request is refused without buffering 100 MB in the test.
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      headers: { 'content-length': String(PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES + 1) },
      body: formWith(mdFile())
    })
    expect(res.status).toBe(413)
    const body = (await res.json()) as ImportResponse
    expect(body.code).toBe('too_large')
  })

  it.each(['paste', 'api'])('refuses source.kind %s with 400 unsupported_source', async (kind) => {
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(mdFile(), { source: JSON.stringify({ kind }) })
    })
    expect(res.status).toBe(400)
    const body = (await res.json()) as ImportResponse
    expect(body.code).toBe('unsupported_source')
  })

  it('refuses a missing parent with 404 parent_not_found', async () => {
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(mdFile(), { parentId: '00000000-0000-0000-0000-000000000000' })
    })
    expect(res.status).toBe(404)
    const body = (await res.json()) as ImportResponse
    expect(body.code).toBe('parent_not_found')
  })

  it('marks the response no-store', async () => {
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(mdFile())
    })
    expect(res.status).toBe(201)
    expect(res.headers.get('cache-control')).toBe('no-store')
  })

  it('refuses a cross-origin POST with 403', async () => {
    const res = await app.fetch(
      new Request(`${BASE}/api/import`, {
        method: 'POST',
        headers: { Origin: 'https://attacker.example' },
        body: formWith(mdFile())
      })
    )
    // The app-wide guard answers before the route; it now emits the same
    // structured `forbidden` code so the contract holds end-to-end.
    expect(res.status).toBe(403)
    const body = (await res.json()) as ImportResponse
    expect(body.code).toBe('forbidden')
  })

  it('refuses a rebound Host with 403', async () => {
    const res = await app.fetch(
      new Request(`${BASE}/api/import`, {
        method: 'POST',
        headers: { Host: 'attacker.example' },
        body: formWith(mdFile())
      })
    )
    expect(res.status).toBe(403)
  })

  it('preserves a fenced code block byte-for-byte in page.content', async () => {
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(mdFile(FENCED, 'fenced.md'))
    })
    expect(res.status).toBe(201)
    const body = (await res.json()) as ImportResponse
    const parsed = parseMarkdownPageContent(body.page!.content)
    expect(parsed.ok).toBe(true)
    if (parsed.ok) expect(parsed.value.markdown).toBe(FENCED)
  })

  it('refuses signature-less text past the character limit instead of truncating it', async () => {
    // The old client refused this before reading; the old detector silently
    // sliced it to 100,000 chars. The one ingest path must refuse it and lose
    // nothing (AGENTS.md §4).
    const overLimit = `# Long\n\n${'x'.repeat(100_001)}`
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(mdFile(overLimit, 'huge.md'))
    })
    expect(res.status).toBe(413)
    const body = (await res.json()) as ImportResponse
    expect(body.code).toBe('text_too_long')
    expect(body.error).toContain('100,000')

    const pages = db.query('SELECT count(*) AS n FROM pages WHERE title = ?').get('huge') as {
      n: number
    }
    expect(pages.n).toBe(0)
  })

  function makePdf(body: string): Uint8Array {
    const content = `BT /F1 18 Tf 60 700 Td (${body}) Tj ET`
    const objects = [
      '<< /Type /Catalog /Pages 2 0 R >>',
      '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
      '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>',
      `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
      '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'
    ]
    let pdf = '%PDF-1.4\n'
    const offsets: number[] = []
    objects.forEach((object, index) => {
      offsets.push(pdf.length)
      pdf += `${index + 1} 0 obj\n${object}\nendobj\n`
    })
    const xref = pdf.length
    pdf += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`
    for (const offset of offsets) pdf += `${String(offset).padStart(10, '0')} 00000 n \n`
    pdf += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF`
    return new Uint8Array(Buffer.from(pdf, 'latin1'))
  }

  it('defaults PDF with omitted intent to attachment-only (no page)', async () => {
    const pdf = makePdf('Quarterly report')
    const file = new File([pdf as BlobPart], 'report.pdf', { type: 'application/pdf' })
    const beforePages = (db.query('SELECT count(*) AS n FROM pages').get() as { n: number }).n
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(file)
    })
    expect(res.status).toBe(201)
    const body = (await res.json()) as ImportResponse
    expect(body.page).toBeNull()
    expect(body.provenance).toBeNull()
    expect(body.attachment.mimeType).toBe('application/pdf')
    const afterPages = (db.query('SELECT count(*) AS n FROM pages').get() as { n: number }).n
    expect(afterPages).toBe(beforePages)
  })

  it('clamps a long file name to the title ceiling, consistently in preview and confirm', async () => {
    const longName = `${'a'.repeat(250)}.md`
    const previewRes = await app.request(`${BASE}/api/import/preview`, {
      method: 'POST',
      body: formWith(mdFile('# Long name\n\nBody', longName))
    })
    expect(previewRes.status).toBe(200)
    const preview = (await previewRes.json()) as {
      previewId: string
      pages: Array<{ title: string }>
    }
    expect(preview.pages[0]?.title.length).toBeLessThanOrEqual(200)

    const confirmRes = await app.request(`${BASE}/api/import/confirm`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ previewId: preview.previewId })
    })
    expect(confirmRes.status).toBe(201)
    const confirmed = (await confirmRes.json()) as {
      pages: Array<{ id: string; title: string }>
    }
    expect(confirmed.pages[0]?.title).toBe(preview.pages[0]?.title)
    expect(confirmed.pages[0]?.title.length).toBeLessThanOrEqual(200)

    const stored = db.query('SELECT title FROM pages WHERE id = ?').get(confirmed.pages[0]?.id) as {
      title: string
    }
    expect(stored.title.length).toBeLessThanOrEqual(200)
    expect(stored.title).toBe(preview.pages[0]?.title)
  })

  it('converts PDF on explicit convert intent and surfaces lossy_conversion warning', async () => {
    const pdf = makePdf('Quarterly report')
    const file = new File([pdf as BlobPart], 'report.pdf', { type: 'application/pdf' })
    const res = await app.request(`${BASE}/api/import`, {
      method: 'POST',
      body: formWith(file, { intent: 'convert' })
    })
    expect(res.status).toBe(201)
    const body = (await res.json()) as ImportResponse
    expect(body.page).not.toBeNull()
    expect(body.page?.pageType).toBe('markdown')
    expect(body.warnings.some((w) => w.code === 'lossy_conversion')).toBe(true)
  })
})
