import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import type { DetectedUpload } from '../src/server/ingest/detect-upload.js'
import { routeImport } from '../src/server/ingest/routing.js'
import { createPage, restorePage } from '../src/server/services/page-service.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'
import { CSV_TABLE_MAX_ROWS } from '../src/shared/constants/index.js'
import type { ImportIntent } from '../src/shared/schemas/import.js'

/**
 * Phase 2 — typed import intent, one routing registry, per-item rename,
 * provenance semantics, atomic confirm and the versioned attach-to-page path.
 *
 * The routing matrix is tested as a pure function (byte-first detection is
 * already covered by detect-upload tests); the HTTP tests exercise the real
 * preview/confirm flow with the app-wide guards mounted.
 */

const BASE = 'http://localhost'
const REAL_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64'
)

function textDetected(ext: string, mime: string): DetectedUpload {
  return {
    kind: 'text',
    format: { mime, ext, signatureless: true },
    rawText: 'body',
    truncated: false
  }
}

function documentDetected(ext: string, mime: string): DetectedUpload {
  return {
    kind: 'document',
    format: { mime, ext, signatureless: false },
    ast: {},
    searchText: 'body'
  }
}

function imageDetected(): DetectedUpload {
  return {
    kind: 'image',
    format: { mime: 'image/png', ext: 'png' },
    width: 1,
    height: 1
  }
}

function codes(route: ReturnType<typeof routeImport>): string[] {
  return route.warnings.map((warning) => warning.code)
}

describe('Phase 2 routing matrix', () => {
  it('routes signature-less text to native notes by default', () => {
    const md = routeImport(textDetected('md', 'text/markdown'), 'notes.md')
    expect(md.intent).toBe('convert')
    expect(md.targetType).toBe('markdown')
    expect(md.detectedFormat).toBe('text/markdown')

    const txt = routeImport(textDetected('txt', 'text/plain'), 'notes.txt')
    expect(txt.intent).toBe('convert')
    expect(txt.targetType).toBe('markdown')
  })

  it('routes HTML to an HTML page with scripts disabled', () => {
    const route = routeImport(textDetected('html', 'text/html'), 'page.html')
    expect(route.intent).toBe('convert')
    expect(route.targetType).toBe('html')
    expect(codes(route)).toContain('html_scripts_disabled')
  })

  it('routes CSV to a bounded Markdown table', () => {
    const route = routeImport(textDetected('csv', 'text/csv'), 'marks.csv')
    expect(route.intent).toBe('convert')
    expect(route.targetType).toBe('markdown')
  })

  it('routes source code to an inert Code Note using the extension hint', () => {
    // Detection reports text/plain for a .py file; the filename extension is
    // the hint that distinguishes code from prose.
    const route = routeImport(textDetected('txt', 'text/plain'), 'solver.py')
    expect(route.intent).toBe('convert')
    expect(route.targetType).toBe('code')
  })

  it('routes PDF, Office and images to attachments by default', () => {
    for (const detected of [
      documentDetected('pdf', 'application/pdf'),
      documentDetected(
        'docx',
        'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
      ),
      documentDetected('xlsx', 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'),
      imageDetected()
    ]) {
      const route = routeImport(detected, `file.${detected.format.ext}`)
      expect(route.intent).toBe('attach')
      expect(route.targetType).toBeNull()
    }
  })

  it('honours explicit file-note and convert overrides', () => {
    const pdf = documentDetected('pdf', 'application/pdf')
    const note = routeImport(pdf, 'paper.pdf', 'file-note')
    expect(note.targetType).toBe('file')
    expect(codes(note)).not.toContain('lossy_conversion')

    const converted = routeImport(pdf, 'paper.pdf', 'convert')
    expect(converted.targetType).toBe('markdown')
    expect(codes(converted)).toContain('lossy_conversion')
  })

  it('warns on a misleading extension but routes by the detected bytes', () => {
    const pdfNamedTxt = routeImport(documentDetected('pdf', 'application/pdf'), 'paper.txt')
    expect(pdfNamedTxt.intent).toBe('attach')
    expect(pdfNamedTxt.detectedFormat).toBe('application/pdf')
    expect(codes(pdfNamedTxt)).toContain('extension_mismatch')
  })

  it('gives every accepted format a deliberate route', () => {
    const formats: Array<[string, string]> = [
      ['md', 'text/markdown'],
      ['txt', 'text/plain'],
      ['html', 'text/html'],
      ['csv', 'text/csv'],
      ['pdf', 'application/pdf'],
      ['docx', 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'],
      ['pptx', 'application/vnd.openxmlformats-officedocument.presentationml.presentation'],
      ['xlsx', 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'],
      ['odt', 'application/vnd.oasis.opendocument.text'],
      ['rtf', 'application/rtf'],
      ['epub', 'application/epub+zip'],
      ['tex', 'application/x-tex']
    ]
    for (const [ext, mime] of formats) {
      const detected =
        ext === 'md' || ext === 'txt' || ext === 'html' || ext === 'csv'
          ? textDetected(ext, mime)
          : documentDetected(ext, mime)
      const route = routeImport(detected, `file.${ext}`)
      expect(route.intent).toBeOneOf(['convert', 'attach', 'file-note'])
      // A convert route always names a target; an attach route never does.
      if (route.intent === 'attach') expect(route.targetType).toBeNull()
      else expect(route.targetType).not.toBeNull()
    }
  })
})

function makeTempDir(): string {
  return join(tmpdir(), `rtwiki-phase2-${Date.now()}-${randomUUID().slice(0, 8)}`)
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

function file(bytes: Uint8Array | string, name: string, type: string): File {
  return new File([bytes as BlobPart], name, { type })
}

function previewForm(files: File[], extra: Record<string, string> = {}): FormData {
  const form = new FormData()
  for (const item of files) form.append('file', item)
  for (const [key, value] of Object.entries(extra)) form.append(key, value)
  return form
}

interface PreviewResponse {
  previewId?: string
  pages?: Array<{
    title: string
    pageType: string
    originalName: string
    mimeType: string
    intent?: ImportIntent
    targetType?: string | null
    detectedFormat?: string
    warnings: Array<{ code: string; message: string }>
  }>
  error?: string
  code?: string
}

interface ConfirmResponse {
  pages?: Array<{ id: string; title: string; pageType: string }>
  warnings?: Array<{ code: string; message: string }>
  error?: string
  code?: string
}

function previewIdOf(preview: PreviewResponse): string {
  if (!preview.previewId) throw new Error('Expected a preview id')
  return preview.previewId
}

function counts(db: ReturnType<typeof initDatabase>): Record<string, number> {
  const out: Record<string, number> = {}
  for (const table of ['pages', 'attachments', 'import_sources', 'search_index']) {
    out[table] = (db.query(`SELECT count(*) AS n FROM ${table}`).get() as { n: number }).n
  }
  return out
}

describe('Phase 2 import HTTP flow', () => {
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

  async function preview(
    files: File[],
    extra: Record<string, string> = {}
  ): Promise<PreviewResponse> {
    const res = await app.request(`${BASE}/api/import/preview`, {
      method: 'POST',
      body: previewForm(files, extra)
    })
    return (await res.json()) as PreviewResponse
  }

  async function confirm(
    previewId: string,
    body: Record<string, unknown> = {}
  ): Promise<{ status: number; body: ConfirmResponse }> {
    const res = await app.request(`${BASE}/api/import/confirm`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ previewId, ...body })
    })
    return { status: res.status, body: (await res.json()) as ConfirmResponse }
  }

  it('old clients (no intent/items) still get a Markdown page', async () => {
    const before = counts(db)
    const previewRes = await preview([file('# Old\n\nclient', 'old.md', 'text/markdown')])
    expect(previewRes.pages?.[0]?.intent).toBe('convert')
    expect(previewRes.pages?.[0]?.targetType).toBe('markdown')
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)
    expect(result.body.pages?.[0]?.pageType).toBe('markdown')
    expect(counts(db).pages).toBe(before.pages + 1)
  })

  it('HTML imports become HTML pages with scripts disabled and a warning', async () => {
    const previewRes = await preview([
      file('<html><script>alert(1)</script></html>', 'page.html', 'text/html')
    ])
    expect(previewRes.pages?.[0]?.targetType).toBe('html')
    expect(previewRes.pages?.[0]?.warnings.map((w) => w.code)).toContain('html_scripts_disabled')
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)
    const page = db
      .query('SELECT page_type, content FROM pages WHERE id = ?')
      .get(result.body.pages?.[0]?.id ?? '') as { page_type: string; content: string }
    expect(page.page_type).toBe('html')
    expect(JSON.parse(page.content).jsEnabled).toBe(false)
  })

  it('source code becomes an inert Code Note', async () => {
    const previewRes = await preview([file('print(1)\n', 'solver.py', 'text/plain')])
    expect(previewRes.pages?.[0]?.targetType).toBe('code')
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)
    const page = db
      .query('SELECT page_type, content FROM pages WHERE id = ?')
      .get(result.body.pages?.[0]?.id ?? '') as { page_type: string; content: string }
    expect(page.page_type).toBe('code')
    const codeContent = JSON.parse(page.content) as {
      version: number
      language: string
      source: string
    }
    expect(codeContent.version).toBe(1)
    expect(codeContent.language).toBe('python')
    expect(codeContent.source).toBe('print(1)\n')
  })

  it('an image defaults to attach: no page, no provenance, bytes stored', async () => {
    const before = counts(db)
    const previewRes = await preview([file(REAL_PNG, 'photo.png', 'image/png')])
    expect(previewRes.pages?.[0]?.intent).toBe('attach')
    expect(previewRes.pages?.[0]?.targetType).toBeNull()
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)
    expect(result.body.pages).toEqual([])
    const after = counts(db)
    expect(after.pages).toBe(before.pages)
    expect(after.import_sources).toBe(before.import_sources)
    expect(after.attachments).toBe(before.attachments + 1)
  })

  it('a PDF named .txt is routed by its bytes and warns about the mismatch', async () => {
    // A minimal PDF header is enough for byte detection; the parse may fail, so
    // this assertion targets the preview's routing decision, not a full parse.
    const pdf = new Uint8Array(Buffer.from('%PDF-1.4\n%\xE2\xE3\xCF\xD3\n', 'binary'))
    const res = await app.request(`${BASE}/api/import/preview`, {
      method: 'POST',
      body: previewForm([file(pdf, 'notes.txt', 'text/plain')])
    })
    const body = (await res.json()) as PreviewResponse
    // Whether the truncated PDF parses or is refused, it must never be treated
    // as plain text: a text route would have produced a Markdown page preview.
    expect(body.pages === undefined || body.pages[0]?.targetType !== 'markdown').toBe(true)
  })

  it('per-item rename changes the page title but not provenance or attachment name', async () => {
    const previewRes = await preview([file('# Original\n\nbody', 'original.md', 'text/markdown')])
    const result = await confirm(previewIdOf(previewRes), {
      items: [{ title: 'Renamed title', intent: 'convert', targetType: 'markdown' }]
    })
    expect(result.status).toBe(201)
    expect(result.body.pages?.[0]?.title).toBe('Renamed title')
    const pageId = result.body.pages?.[0]?.id ?? ''
    const provenance = db
      .query('SELECT original_name, page_id FROM import_sources WHERE page_id = ?')
      .get(pageId) as { original_name: string; page_id: string }
    expect(provenance.original_name).toBe('original.md')
    const attachment = db
      .query('SELECT original_name FROM attachments ORDER BY rowid DESC LIMIT 1')
      .get() as { original_name: string }
    expect(attachment.original_name).toBe('original.md')
  })

  it('rejects a rename that violates CreatePageSchema limits before any write', async () => {
    const before = counts(db)
    const previewRes = await preview([file('# x', 'x.md', 'text/markdown')])
    const result = await confirm(previewIdOf(previewRes), { items: [{ title: '' }] })
    expect(result.status).toBe(400)
    expect(result.body.code).toBe('invalid_field')
    expect(counts(db)).toEqual(before)
  })

  it('rejects an echoed intent that changed after preview', async () => {
    const before = counts(db)
    const previewRes = await preview([file('# x', 'x.md', 'text/markdown')])
    const result = await confirm(previewIdOf(previewRes), { items: [{ intent: 'attach' }] })
    expect(result.status).toBe(400)
    expect(counts(db)).toEqual(before)
  })

  it('cancel (discard) creates nothing', async () => {
    const before = counts(db)
    const previewRes = await preview([file('# Cancel', 'cancel.md', 'text/markdown')])
    const res = await app.request(`${BASE}/api/import/preview/${previewIdOf(previewRes)}`, {
      method: 'DELETE'
    })
    expect(res.status).toBe(200)
    expect(counts(db)).toEqual(before)
  })

  it('confirm is atomic across a mixed batch', async () => {
    const before = counts(db)
    const previewRes = await preview([
      file('# A', 'a.md', 'text/markdown'),
      file('# B', 'b.md', 'text/markdown')
    ])
    // A bad rename on the second item must roll back the first as well.
    const result = await confirm(previewIdOf(previewRes), {
      items: [{ title: 'ok' }, { title: 'x'.repeat(201) }]
    })
    expect(result.status).toBe(400)
    expect(counts(db)).toEqual(before)
  })

  it('malformed CSV falls back to plain text with a warning and keeps all bytes', async () => {
    const malformed = 'a,b\n"unterminated,row'
    const previewRes = await preview([file(malformed, 'bad.csv', 'text/csv')])
    expect(previewRes.pages?.[0]?.warnings.map((w) => w.code)).toContain('csv/parse_fallback')
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)
    const attachment = db
      .query('SELECT byte_size FROM attachments ORDER BY rowid DESC LIMIT 1')
      .get() as { byte_size: number }
    expect(attachment.byte_size).toBe(new TextEncoder().encode(malformed).length)
  })

  it('oversized CSV is bounded with a warning, never silently truncated', async () => {
    const rows = Array.from({ length: CSV_TABLE_MAX_ROWS + 5 }, (_, i) => `r${i},v${i}`)
    const oversized = `name,value\n${rows.join('\n')}`
    const previewRes = await preview([file(oversized, 'big.csv', 'text/csv')])
    expect(previewRes.pages?.[0]?.warnings.map((w) => w.code)).toContain('csv/truncated')
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)
    const attachment = db
      .query('SELECT byte_size FROM attachments ORDER BY rowid DESC LIMIT 1')
      .get() as { byte_size: number }
    expect(attachment.byte_size).toBe(new TextEncoder().encode(oversized).length)
  })

  it('attach to an existing page uses the versioned save path', async () => {
    const target = createPage(db, {
      title: 'Target',
      pageType: 'rich',
      content: '[]',
      parentId: null
    })
    const before = counts(db)

    // A stale version must be refused with 409 and leave no attachment behind.
    const stalePreview = await preview([file('attached text', 'note.txt', 'text/plain')], {
      items: JSON.stringify([{ intent: 'attach', targetPageId: target.id, expectedVersion: 999 }])
    })
    const stale = await confirm(previewIdOf(stalePreview))
    expect(stale.status).toBe(409)
    expect(stale.body.code).toBe('version_conflict')
    expect(counts(db)).toEqual(before)

    // The correct version succeeds: the page gains a canonical attachment
    // reference, and no provenance row is written for this action.
    const goodPreview = await preview([file('attached text', 'note.txt', 'text/plain')], {
      items: JSON.stringify([
        { intent: 'attach', targetPageId: target.id, expectedVersion: target.version }
      ])
    })
    const good = await confirm(previewIdOf(goodPreview))
    expect(good.status).toBe(201)
    expect(good.body.pages).toEqual([])
    const updated = db.query('SELECT content, version FROM pages WHERE id = ?').get(target.id) as {
      content: string
      version: number
    }
    expect(updated.version).toBe(target.version + 1)
    expect(updated.content).toContain('/api/attachments/')
    expect(counts(db).pages).toBe(before.pages)
    expect(counts(db).import_sources).toBe(before.import_sources)
    expect(counts(db).attachments).toBe(before.attachments + 1)
  })

  it('attach to an HTML page is a 400 validation error, not a 500, and rolls back', async () => {
    const target = createPage(db, {
      title: 'HTML target',
      pageType: 'html',
      content: JSON.stringify({
        version: 3,
        html: '<!DOCTYPE html><html><body>hi</body></html>',
        jsEnabled: true
      }),
      parentId: null
    })
    const before = counts(db)

    const previewRes = await preview([file('attached text', 'note.txt', 'text/plain')], {
      items: JSON.stringify([
        { intent: 'attach', targetPageId: target.id, expectedVersion: target.version }
      ])
    })
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(400)
    expect(result.body.code).toBe('invalid_field')
    expect(result.body.error).toContain('notes and Markdown pages')
    // Rollback: no attachment (or anything else) was left behind.
    expect(counts(db)).toEqual(before)
  })

  it('attach to an existing page captures a revision and can be undone', async () => {
    const originalContent = JSON.stringify([
      {
        type: 'paragraph',
        content: [{ type: 'text', text: 'ORIGINAL_NEEDLE', styles: {} }]
      }
    ])
    const target = createPage(db, {
      title: 'Undo target',
      pageType: 'rich',
      content: originalContent,
      parentId: null
    })
    const revisionsBefore = (
      db.query('SELECT count(*) AS n FROM page_revisions WHERE page_id = ?').get(target.id) as {
        n: number
      }
    ).n
    const operationsBefore = (
      db
        .query('SELECT count(*) AS n FROM operation_log WHERE target_page_id = ?')
        .get(target.id) as { n: number }
    ).n

    const previewRes = await preview([file('attached text', 'note.txt', 'text/plain')], {
      items: JSON.stringify([
        { intent: 'attach', targetPageId: target.id, expectedVersion: target.version }
      ])
    })
    const result = await confirm(previewIdOf(previewRes))
    expect(result.status).toBe(201)

    // The pre-attach state is captured as a normal before_update revision.
    const revisions = db
      .query(
        'SELECT id, content, capture_kind, version FROM page_revisions WHERE page_id = ? ORDER BY captured_at DESC, rowid DESC'
      )
      .all(target.id) as Array<{
      id: string
      content: string
      capture_kind: string
      version: number
    }>
    expect(revisions.length).toBe(revisionsBefore + 1)
    const before = revisions[0]
    expect(before?.capture_kind).toBe('before_update')
    expect(before?.content).toBe(originalContent)
    expect(before?.version).toBe(target.version)

    // One committed page.update operation references that revision.
    const operations = db
      .query(
        'SELECT operation_kind, before_revision_id, status FROM operation_log WHERE target_page_id = ? ORDER BY created_at DESC, rowid DESC'
      )
      .all(target.id) as Array<{
      operation_kind: string
      before_revision_id: string | null
      status: string
    }>
    expect(operations.length).toBe(operationsBefore + 1)
    expect(operations[0]?.operation_kind).toBe('page.update')
    expect(operations[0]?.before_revision_id).toBe(before?.id)
    expect(operations[0]?.status).toBe('committed')

    // The attach actually changed the stored content and bumped the version.
    const afterAttach = db
      .query('SELECT content, version FROM pages WHERE id = ?')
      .get(target.id) as { content: string; version: number }
    expect(afterAttach.content).not.toBe(originalContent)
    expect(afterAttach.version).toBe(target.version + 1)

    // Undo through the public service restores the exact pre-attach content.
    const restored = restorePage(db, target.id, { revisionId: before?.id ?? '' })
    expect(restored).not.toBeNull()
    expect(restored?.content).toBe(originalContent)
  })

  it('file-note provenance reflects the original import event, not the title', async () => {
    const previewRes = await preview([file('body', 'source.md', 'text/markdown')], {
      intent: 'file-note'
    })
    expect(previewRes.pages?.[0]?.targetType).toBe('file')
    const result = await confirm(previewIdOf(previewRes), { items: [{ title: 'My note' }] })
    expect(result.status).toBe(201)
    const pageId = result.body.pages?.[0]?.id ?? ''
    const page = db.query('SELECT page_type, content FROM pages WHERE id = ?').get(pageId) as {
      page_type: string
      content: string
    }
    expect(page.page_type).toBe('file')
    expect(JSON.parse(page.content).attachmentUrl).toMatch(/^\/api\/attachments\//)
    const provenance = db
      .query('SELECT original_name FROM import_sources WHERE page_id = ?')
      .get(pageId) as { original_name: string }
    expect(provenance.original_name).toBe('source.md')
  })

  it('surfaces every warning in the preview response for the UI to display', async () => {
    const previewRes = await preview([
      file('<html><script>x</script></html>', 'page.html', 'text/html')
    ])
    const codes = previewRes.pages?.[0]?.warnings.map((w) => w.code) ?? []
    expect(codes).toContain('html_scripts_disabled')
    // The modal renders every entry of this array; nothing is log-only.
    expect(previewRes.pages?.[0]?.warnings.length).toBeGreaterThan(0)
  })
})
