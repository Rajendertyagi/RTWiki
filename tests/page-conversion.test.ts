import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { insertAttachment } from '../src/server/attachments/attachment-repository.js'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import * as repo from '../src/server/repositories/page-repository.js'
import { PageVersionConflictError } from '../src/server/repositories/page-repository.js'
import * as service from '../src/server/services/page-service.js'
import {
  CONVERSION_LOSSY_WARNING,
  canConvertPage,
  convertPage,
  PageValidationError
} from '../src/server/services/page-service.js'
import { MAX_MARKDOWN_SOURCE_CHARS } from '../src/shared/constants/index.js'
import { parseCodeContent, serializeCodeContent } from '../src/shared/schemas/code-content.js'
import { attachmentUrlFor, serializeFileContent } from '../src/shared/schemas/file-content.js'
import { parseHtmlContent } from '../src/shared/schemas/html-content.js'
import { parseMarkdownPageContent } from '../src/shared/schemas/markdown-content.js'
import { parseRenderContent } from '../src/shared/schemas/render-content.js'

const ATTACHMENT_ID = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee'

describe('explicit conversion pairs', () => {
  it('allows only the explicit implemented pairs', () => {
    expect(canConvertPage('file', 'html')).toBe(true)
    expect(canConvertPage('html', 'code')).toBe(true)
    expect(canConvertPage('code', 'markdown')).toBe(true)
    expect(canConvertPage('code', 'render')).toBe(true)

    // No generic matrix: every other direction is refused.
    expect(canConvertPage('rich', 'html')).toBe(false)
    expect(canConvertPage('markdown', 'code')).toBe(false)
    expect(canConvertPage('rich', 'rich')).toBe(false)
    expect(canConvertPage('file', 'markdown')).toBe(false)
    expect(canConvertPage('html', 'markdown')).toBe(false)
    expect(canConvertPage('code', 'html')).toBe(false)
    expect(canConvertPage('render', 'html')).toBe(false)
  })
})

describe('conversion service', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeEach(async () => {
    tempDir = join(
      tmpdir(),
      `rtwiki-convert-phase7-${Date.now()}-${Math.random().toString(36).slice(2)}`
    )
    mkdirSync(tempDir, { recursive: true })
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterEach(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  function seedAttachment(): void {
    const bytes = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31])
    insertAttachment(db, {
      id: ATTACHMENT_ID,
      mimeType: 'application/pdf',
      byteSize: bytes.byteLength,
      kind: 'document',
      extractedText: 'searchable attachment words',
      originalName: 'lecture.pdf',
      checksum: null,
      data: bytes
    })
  }

  function fileNote(): ReturnType<typeof service.createPage> {
    return service.createPage(db, {
      title: 'Lecture',
      pageType: 'file',
      content: serializeFileContent({
        version: 1,
        attachmentUrl: attachmentUrlFor(ATTACHMENT_ID),
        displayName: 'lecture.pdf',
        detectedFormat: 'application/pdf'
      })
    })
  }

  it('converts a File Note to an HTML page, keeps the attachment and warns', () => {
    seedAttachment()
    const source = fileNote()
    const result = convertPage(db, source.id, {
      targetType: 'html',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    if (result === null) return
    expect(result.page.pageType).toBe('html')
    expect(result.page.id).toBe(source.id)
    expect(result.page.title).toBe(source.title)
    expect(result.conversion).toEqual({ from: 'file', to: 'html', lossy: true })
    expect(result.warning).toBe(CONVERSION_LOSSY_WARNING)

    const parsed = parseHtmlContent(result.page.content)
    expect(parsed.ok).toBe(true)
    if (!parsed.ok) return
    expect(parsed.content.html).toContain(attachmentUrlFor(ATTACHMENT_ID))
    // JS is never enabled by a conversion.
    expect('jsEnabled' in parsed.content && parsed.content.jsEnabled).toBe(false)

    // The original attachment is still living and still referenced.
    expect(db.query('SELECT deleted_at FROM attachments WHERE id = ?').get(ATTACHMENT_ID)).toEqual({
      deleted_at: null
    })
    expect(result.page.content).toContain(attachmentUrlFor(ATTACHMENT_ID))
  })

  it('preserves the original File Note in a restorable revision', () => {
    seedAttachment()
    const source = fileNote()
    const result = convertPage(db, source.id, {
      targetType: 'html',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    const revisions = service.listPageRevisions(db, source.id)
    expect(revisions.length).toBeGreaterThan(0)
    const before = revisions[0]
    expect(before?.pageType).toBe('file')
    expect(before?.content).toBe(source.content)

    const restored = service.restorePage(db, source.id, { revisionId: before?.id })
    expect(restored?.pageType).toBe('file')
    expect(restored?.content).toBe(source.content)
  })

  it('refuses file->html when the referenced attachment is gone, leaving the page untouched', () => {
    const source = fileNote()
    expect(() =>
      convertPage(db, source.id, { targetType: 'html', expectedVersion: source.version })
    ).toThrow(PageValidationError)
    const after = service.getPage(db, source.id)
    expect(after?.pageType).toBe('file')
    expect(after?.content).toBe(source.content)
    expect(after?.version).toBe(source.version)
    expect(service.listPageRevisions(db, source.id).length).toBe(0)
  })

  it('converts an HTML page to inert Code Note source and preserves CSS/JS in a revision', () => {
    const source = service.createPage(db, {
      title: 'Page',
      pageType: 'html',
      content: JSON.stringify({
        version: 2,
        html: '<h1>Hello</h1>',
        css: 'h1{color:red}',
        javascript: 'alert(1)',
        jsEnabled: true
      })
    })
    const result = convertPage(db, source.id, {
      targetType: 'code',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    if (result === null) return
    expect(result.page.pageType).toBe('code')
    expect(result.warning).toBe(CONVERSION_LOSSY_WARNING)
    const parsed = parseCodeContent(result.page.content)
    expect(parsed.ok).toBe(true)
    if (!parsed.ok) return
    expect(parsed.content.language).toBe('html')
    expect(parsed.content.source).toBe('<h1>Hello</h1>')
    expect(parsed.content.source).not.toContain('alert(1)')

    const before = service.listPageRevisions(db, source.id)[0]
    expect(before?.pageType).toBe('html')
    expect(before?.content).toContain('alert(1)')
  })

  it('converts a markdown-language Code Note to Markdown without a warning', () => {
    const source = service.createPage(db, {
      title: 'Doc',
      pageType: 'code',
      content: serializeCodeContent({
        version: 1,
        language: 'markdown',
        source: '# Heading\n\nText'
      })
    })
    const result = convertPage(db, source.id, {
      targetType: 'markdown',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    if (result === null) return
    expect(result.conversion.lossy).toBe(false)
    expect(result.warning).toBeUndefined()
    const parsed = parseMarkdownPageContent(result.page.content)
    expect(parsed.ok).toBe(true)
    if (!parsed.ok) return
    expect(parsed.value.markdown).toBe('# Heading\n\nText')
  })

  it('warns and preserves the original when a non-markdown Code Note becomes Markdown', () => {
    const source = service.createPage(db, {
      title: 'Script',
      pageType: 'code',
      content: serializeCodeContent({ version: 1, language: 'python', source: 'print("hi")' })
    })
    const result = convertPage(db, source.id, {
      targetType: 'markdown',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    if (result === null) return
    expect(result.conversion.lossy).toBe(true)
    expect(result.warning).toBe(CONVERSION_LOSSY_WARNING)
    const before = service.listPageRevisions(db, source.id)[0]
    expect(before?.pageType).toBe('code')
    expect(before?.content).toBe(source.content)
  })

  it('rejects a stale expected version before any write or revision', () => {
    const source = service.createPage(db, {
      title: 'Stale',
      pageType: 'code',
      content: serializeCodeContent({ version: 1, language: 'markdown', source: 'text' })
    })
    expect(() =>
      convertPage(db, source.id, {
        targetType: 'markdown',
        expectedVersion: source.version + 1
      })
    ).toThrow(PageVersionConflictError)
    const after = service.getPage(db, source.id)
    expect(after?.pageType).toBe('code')
    expect(after?.version).toBe(source.version)
    expect(service.listPageRevisions(db, source.id).length).toBe(0)
  })

  it('validates the target schema and rolls back when converted content is too long', () => {
    const source = service.createPage(db, {
      title: 'Huge',
      pageType: 'code',
      content: serializeCodeContent({
        version: 1,
        language: 'markdown',
        source: 'x'.repeat(MAX_MARKDOWN_SOURCE_CHARS + 1)
      })
    })
    expect(() =>
      convertPage(db, source.id, { targetType: 'markdown', expectedVersion: source.version })
    ).toThrow(PageValidationError)
    const after = service.getPage(db, source.id)
    expect(after?.pageType).toBe('code')
    expect(after?.content).toBe(source.content)
    expect(after?.version).toBe(source.version)
    expect(service.listPageRevisions(db, source.id).length).toBe(0)
  })

  it('refuses malformed source content without touching the page', () => {
    // Simulate a legacy/corrupt row written before strict code validation existed.
    // The conversion path must refuse it without mutating the stored page.
    const id = crypto.randomUUID()
    repo.createPage(db, id, 'Broken', 'code', 'not canonical json', '')
    const source = service.getPage(db, id)
    if (!source) throw new Error('Expected seeded page')
    expect(() =>
      convertPage(db, source.id, { targetType: 'markdown', expectedVersion: source.version })
    ).toThrow(PageValidationError)
    const after = service.getPage(db, source.id)
    expect(after?.content).toBe('not canonical json')
    expect(service.listPageRevisions(db, source.id).length).toBe(0)
  })

  it('preserves identity, hierarchy, children and search text across a conversion', () => {
    const parent = service.createPage(db, { title: 'Parent', pageType: 'rich', content: '' })
    const source = service.createPage(db, {
      title: 'Child',
      pageType: 'code',
      content: serializeCodeContent({ version: 1, language: 'markdown', source: 'findable words' }),
      parentId: parent.id
    })
    const grandchild = service.createPage(db, {
      title: 'Grandchild',
      pageType: 'rich',
      content: '',
      parentId: source.id
    })
    const result = convertPage(db, source.id, {
      targetType: 'markdown',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    if (result === null) return
    expect(result.page.id).toBe(source.id)
    expect(result.page.title).toBe(source.title)
    expect(result.page.parentId).toBe(parent.id)
    expect(result.page.position).toBe(source.position)
    expect(result.page.createdAt).toBe(source.createdAt)
    expect(result.page.version).toBe(source.version + 1)
    expect(service.getPage(db, grandchild.id)?.parentId).toBe(source.id)
    const searchRow = db
      .query('SELECT content FROM search_index WHERE page_id = ?')
      .get(source.id) as { content: string } | undefined
    expect(searchRow?.content).toContain('findable words')
  })

  it('converts a Code Note to a JSX Note that stores the source directly', () => {
    const source = service.createPage(db, {
      title: 'Widget',
      pageType: 'code',
      content: serializeCodeContent({
        version: 1,
        language: 'jsx',
        source: 'export default function Widget(){ return <div>Hello</div>; }'
      })
    })
    const result = convertPage(db, source.id, {
      targetType: 'render',
      expectedVersion: source.version
    })
    expect(result).not.toBeNull()
    if (result === null) return
    expect(result.page.pageType).toBe('render')
    expect(result.conversion).toEqual({ from: 'code', to: 'render', lossy: false })
    expect(result.warning).toBeUndefined()

    const parsed = parseRenderContent(result.page.content)
    expect(parsed.ok).toBe(true)
    if (!parsed.ok) return
    expect(parsed.content.source).toBe(
      'export default function Widget(){ return <div>Hello</div>; }'
    )
    expect(parsed.content.mode).toBe('component')
    expect(parsed.content.enabled).toBe(false)

    // R-B: no companion Code Note is created — one conversion, one tree row.
    expect(service.listPages(db).pages.some((p) => p.title === 'Widget (source)')).toBe(false)

    const before = service.listPageRevisions(db, source.id)[0]
    expect(before?.pageType).toBe('code')
    expect(before?.content).toBe(source.content)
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
