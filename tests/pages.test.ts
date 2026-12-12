import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import * as repo from '../src/server/repositories/page-repository.js'
import * as service from '../src/server/services/page-service.js'
import { createEmptyCodeContent, serializeCodeContent } from '../src/shared/schemas/code-content.js'
import {
  createEmptyRenderContent,
  serializeRenderContent
} from '../src/shared/schemas/render-content.js'

function makeTempDir(): string {
  const dir = join(
    tmpdir(),
    `rtwiki-page-test-${Date.now()}-${Math.random().toString(36).slice(2)}`
  )
  mkdirSync(dir, { recursive: true })
  return dir
}

function cleanup(dir: string): void {
  try {
    rmSync(dir, { recursive: true, force: true })
  } catch {}
}

/** Minimal canonical Rich Note content for a single text block. */
function richDoc(text: string): string {
  return JSON.stringify([{ type: 'paragraph', content: [{ type: 'text', text, styles: {} }] }])
}

describe('page CRUD', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterAll(async () => {
    await closeDatabase()
    cleanup(tempDir)
  })

  it('creates a page with default type rich', () => {
    const page = service.createPage(db, { title: 'Test Page', pageType: 'rich', content: '' })
    expect(page.id).toBeDefined()
    expect(page.id.length).toBe(36)
    expect(page.title).toBe('Test Page')
    expect(page.pageType).toBe('rich')
    expect(page.content).toBe('')
    expect(page.version).toBe(1)
    expect(page.deletedAt).toBeNull()
  })

  it('creates a page with type html', () => {
    const canonical = '{"version":3,"html":"<div>hi</div>","jsEnabled":false}'
    const page = service.createPage(db, {
      title: 'HTML Page',
      pageType: 'html',
      content: canonical
    })
    expect(page.pageType).toBe('html')
    expect(page.content).toBe(canonical)
  })

  it('gets a page by id', () => {
    const created = service.createPage(db, {
      title: 'Get Test',
      pageType: 'rich',
      content: richDoc('body')
    })
    const fetched = service.getPage(db, created.id)
    expect(fetched).not.toBeNull()
    expect(fetched?.id).toBe(created.id)
    expect(fetched?.title).toBe('Get Test')
    expect(fetched?.content).toBe(richDoc('body'))
  })

  it('returns null for non-existent page', () => {
    const result = service.getPage(db, '00000000-0000-0000-0000-000000000000')
    expect(result).toBeNull()
  })

  it('updates page title', () => {
    const page = service.createPage(db, { title: 'Original', pageType: 'rich', content: '' })
    const updated = service.updatePage(db, page.id, { title: 'Updated', version: page.version })
    expect(updated).not.toBeNull()
    expect(updated?.title).toBe('Updated')
    expect(updated?.version).toBe(page.version + 1)
  })

  it('updates page content', () => {
    const page = service.createPage(db, {
      title: 'Content Test',
      pageType: 'rich',
      content: richDoc('v1')
    })
    const updated = service.updatePage(db, page.id, {
      content: richDoc('v2'),
      version: page.version
    })
    expect(updated?.content).toBe(richDoc('v2'))
  })

  it('drops pageType from update input (no conversion in Phase 4A)', async () => {
    const { UpdatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    const parsed = UpdatePageSchema.safeParse({ title: 'New Title', pageType: 'html', version: 1 })
    // The schema strips the field silently; the route layer rejects its
    // presence explicitly (see pages-controller API tests).
    expect(parsed.success).toBe(true)
    if (parsed.success) {
      expect('pageType' in parsed.data).toBe(false)
    }
  })

  it('returns null when updating non-existent page', () => {
    const result = service.updatePage(db, '00000000-0000-0000-0000-000000000000', {
      title: 'x',
      version: 1
    })
    expect(result).toBeNull()
  })

  it('lists pages sorted by updated_at desc', async () => {
    const p1 = service.createPage(db, { title: 'First', pageType: 'rich', content: '' })
    await new Promise((r) => setTimeout(r, 10))
    const p2 = service.createPage(db, { title: 'Second', pageType: 'rich', content: '' })

    const result = service.listPages(db)
    expect(result.pages.length).toBeGreaterThanOrEqual(2)
    expect(result.pages[0].id).toBe(p2.id)
    expect(result.pages[1].id).toBe(p1.id)
  })

  it('searches pages by title', () => {
    service.createPage(db, {
      title: 'Quantum Physics Notes',
      pageType: 'rich',
      content: richDoc('quarks')
    })
    service.createPage(db, {
      title: 'History Timeline',
      pageType: 'rich',
      content: richDoc('dates')
    })

    const result = service.listPages(db, { search: 'Physics' })
    expect(result.pages.some((p) => p.title === 'Quantum Physics Notes')).toBe(true)
    expect(result.pages.some((p) => p.title === 'History Timeline')).toBe(false)
  })

  it('searches pages by content', () => {
    service.createPage(db, {
      title: 'Notes',
      pageType: 'rich',
      content: JSON.stringify([
        {
          type: 'paragraph',
          content: [{ type: 'text', text: 'The mitochondria is the powerhouse' }]
        }
      ])
    })
    const result = service.listPages(db, { search: 'mitochondria' })
    expect(result.pages.some((p) => p.title === 'Notes')).toBe(true)
  })

  it('treats LIKE wildcards in search as literal characters', () => {
    service.createPage(db, {
      title: '100% done',
      pageType: 'rich',
      content: richDoc('percent')
    })
    service.createPage(db, {
      title: '100X done',
      pageType: 'rich',
      content: richDoc('other')
    })
    service.createPage(db, {
      title: 'a_b',
      pageType: 'rich',
      content: richDoc('underscore')
    })
    service.createPage(db, {
      title: 'axb',
      pageType: 'rich',
      content: richDoc('other2')
    })

    const percent = service.listPages(db, { search: '100%' })
    expect(percent.pages.some((p) => p.title === '100% done')).toBe(true)
    expect(percent.pages.some((p) => p.title === '100X done')).toBe(false)

    const underscore = service.listPages(db, { search: 'a_b' })
    expect(underscore.pages.some((p) => p.title === 'a_b')).toBe(true)
    expect(underscore.pages.some((p) => p.title === 'axb')).toBe(false)
  })

  it('duplicates a page with new id and copy suffix', () => {
    const original = service.createPage(db, {
      title: 'Original Page',
      pageType: 'rich',
      content: richDoc('content here')
    })
    const copy = service.duplicatePage(db, original.id)
    expect(copy).not.toBeNull()
    expect(copy?.id).not.toBe(original.id)
    expect(copy?.title).toBe('Original Page - Copy')
    expect(copy?.content).toBe(richDoc('content here'))
    expect(copy?.pageType).toBe('rich')
  })

  it('returns null when duplicating non-existent page', () => {
    const result = service.duplicatePage(db, '00000000-0000-0000-0000-000000000000')
    expect(result).toBeNull()
  })

  it('soft-deletes a page', () => {
    const page = service.createPage(db, { title: 'Delete Me', pageType: 'rich', content: '' })
    const deleted = service.softDeletePage(db, page.id)
    expect(deleted).toBe(true)
    const fetched = service.getPage(db, page.id)
    expect(fetched).toBeNull()
  })

  it('returns false when soft-deleting non-existent page', () => {
    const result = service.softDeletePage(db, '00000000-0000-0000-0000-000000000000')
    expect(result).toBe(false)
  })

  it('does not list soft-deleted pages', () => {
    const page = service.createPage(db, { title: 'Gone Soon', pageType: 'rich', content: '' })
    service.softDeletePage(db, page.id)
    const result = service.listPages(db)
    expect(result.pages.some((p) => p.id === page.id)).toBe(false)
  })
})

describe('rich-content JSON round trip', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterAll(async () => {
    await closeDatabase()
    cleanup(tempDir)
  })

  it('stores and retrieves BlockNote JSON content', () => {
    const blockNoteJson = JSON.stringify([
      {
        type: 'heading',
        props: { level: 1 },
        content: [{ type: 'text', text: 'Hello', styles: {} }]
      },
      {
        type: 'paragraph',
        content: [{ type: 'text', text: 'World', styles: { bold: true } }]
      }
    ])
    const page = service.createPage(db, {
      title: 'JSON Test',
      pageType: 'rich',
      content: blockNoteJson
    })
    const fetched = service.getPage(db, page.id)
    expect(fetched?.content).toBe(blockNoteJson)
    const parsed = JSON.parse(fetched?.content as string)
    expect(parsed[0].type).toBe('heading')
    expect(parsed[0].content[0].text).toBe('Hello')
  })

  it('preserves content through update cycle', () => {
    const original = richDoc('v1')
    const page = service.createPage(db, {
      title: 'Update Test',
      pageType: 'rich',
      content: original
    })
    const updatedContent = richDoc('v2')
    service.updatePage(db, page.id, { content: updatedContent, version: page.version })
    const fetched = service.getPage(db, page.id)
    expect(fetched?.content).toBe(updatedContent)
  })
})

describe('HTML-page canonical content lifecycle', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterAll(async () => {
    await closeDatabase()
    cleanup(tempDir)
  })

  it('lenient create: omitted content becomes the canonical empty document', () => {
    const page = service.createPage(db, { title: 'Empty HTML', pageType: 'html', content: '' })
    expect(page.pageType).toBe('html')
    const parsed = JSON.parse(page.content) as { version: number; html: string; jsEnabled: boolean }
    expect(parsed.version).toBe(3)
    // ADR-048: new HTML pages start enabled; jsEnabled is the disable switch.
    expect(parsed.jsEnabled).toBe(true)
    expect(parsed.html).toContain('<!DOCTYPE html>')
    expect(parsed.html).toContain('</html>')
  })

  it('stores and retrieves populated canonical content verbatim', () => {
    // Key order and formatting are preserved exactly as submitted.
    const canonical =
      '{"version":3,"html":"<h1>Title</h1><style>h1{color:red}</style>","jsEnabled":false}'
    const page = service.createPage(db, {
      title: 'HTML Test',
      pageType: 'html',
      content: canonical
    })
    const fetched = service.getPage(db, page.id)
    expect(fetched?.pageType).toBe('html')
    expect(fetched?.content).toBe(canonical)
  })

  it('rejects malformed non-empty content on create', () => {
    expect(() =>
      service.createPage(db, {
        title: 'Bad HTML',
        pageType: 'html',
        content: '<div>not json</div>'
      })
    ).toThrow(service.PageValidationError)
  })

  it('rejects non-canonical JSON shapes on create (wrong version, unknown keys)', () => {
    expect(() =>
      service.createPage(db, {
        title: 'Wrong Version',
        pageType: 'html',
        content: '{"version":2,"html":"","jsEnabled":false}'
      })
    ).toThrow(service.PageValidationError)
    expect(() =>
      service.createPage(db, {
        title: 'Unknown Keys',
        pageType: 'html',
        content: '{"version":3,"html":"","jsEnabled":false,"schemaVersion":1}'
      })
    ).toThrow(service.PageValidationError)
  })

  it('validates strictly on update and stores valid content verbatim', () => {
    const page = service.createPage(db, { title: 'Update HTML', pageType: 'html', content: '' })
    expect(() =>
      service.updatePage(db, page.id, {
        content: '{"version":9,"html":"","jsEnabled":false}',
        version: page.version
      })
    ).toThrow(service.PageValidationError)

    const next = '{"version":3,"html":"<p>v2</p><script>console.log(2)</script>","jsEnabled":true}'
    const updated = service.updatePage(db, page.id, { content: next, version: page.version })
    expect(updated?.content).toBe(next)
  })

  it('validates rich-page content on write while leaving other page types alone', () => {
    // Rich Notes now reject structurally invalid content on both write paths.
    expect(() =>
      service.createPage(db, { title: 'Rich Bad', pageType: 'rich', content: '<raw>' })
    ).toThrow(service.PageValidationError)

    const page = service.createPage(db, {
      title: 'Rich Valid',
      pageType: 'rich',
      content: richDoc('accepted')
    })
    expect(page.content).toBe(richDoc('accepted'))
    expect(() =>
      service.updatePage(db, page.id, { content: 'still anything', version: page.version })
    ).toThrow(service.PageValidationError)
    const updated = service.updatePage(db, page.id, {
      content: richDoc('updated'),
      version: page.version
    })
    expect(updated?.content).toBe(richDoc('updated'))
  })

  it('validates code-page content on create and update', () => {
    // Empty create content maps to the canonical starter, mirroring html/markdown.
    const created = service.createPage(db, { title: 'Code', pageType: 'code', content: '' })
    expect(created.content).toBe(serializeCodeContent(createEmptyCodeContent()))

    const invalidCases = [
      '{"version":2,"language":"js","source":"x"}',
      '{"version":1,"language":"js","source":"x","extra":1}',
      '{"version":1,"language":"js","source":123}'
    ]
    for (const content of invalidCases) {
      expect(() =>
        service.createPage(db, { title: 'Bad Code', pageType: 'code', content })
      ).toThrow(service.PageValidationError)
    }

    const page = service.createPage(db, {
      title: 'Code Update',
      pageType: 'code',
      content: serializeCodeContent({ version: 1, language: 'javascript', source: 'const x = 1' })
    })
    for (const content of invalidCases) {
      expect(() => service.updatePage(db, page.id, { content, version: page.version })).toThrow(
        service.PageValidationError
      )
    }
    const next = serializeCodeContent({ version: 1, language: 'python', source: 'print(1)' })
    const updated = service.updatePage(db, page.id, { content: next, version: page.version })
    expect(updated?.content).toBe(next)
  })

  it('validates render-page content on create and update', () => {
    // Empty create content maps to the canonical starter, mirroring html/markdown/code.
    // R-B: a JSX Note stores its own source and creates exactly one tree row.
    const created = service.createPage(db, { title: 'Render', pageType: 'render', content: '' })
    const parsed = JSON.parse(created.content) as {
      version: number
      source: string
      mode: string
      enabled: boolean
      language: string
    }
    expect(parsed.version).toBe(2)
    expect(parsed.mode).toBe('component')
    // ADR-048: new Render Notes start enabled; enabled is the disable switch.
    expect(parsed.enabled).toBe(true)
    expect(parsed.source).toBe('')
    expect(parsed.language).toBe('jsx')
    expect(service.listPages(db).pages.some((p) => p.title === 'Render (source)')).toBe(false)

    const invalidCases = [
      '{"version":2,"source":"","mode":"component","enabled":false}',
      '{"version":2,"source":"","mode":"component","enabled":false,"language":"python"}',
      '{"version":1,"source":"","mode":"component","enabled":false,"extra":1}',
      '{"version":1,"source":123,"mode":"component","enabled":false}',
      '{"version":1,"source":"","mode":"bogus","enabled":false}',
      'not json'
    ]
    for (const content of invalidCases) {
      expect(() =>
        service.createPage(db, { title: 'Bad Render', pageType: 'render', content })
      ).toThrow(service.PageValidationError)
    }

    const page = service.createPage(db, {
      title: 'Render Update',
      pageType: 'render',
      content: serializeRenderContent({
        version: 2,
        source: 'page-1',
        mode: 'component',
        enabled: false,
        language: 'jsx'
      })
    })
    for (const content of invalidCases) {
      expect(() => service.updatePage(db, page.id, { content, version: page.version })).toThrow(
        service.PageValidationError
      )
    }
    const next = serializeRenderContent({
      version: 2,
      source: 'page-2',
      mode: 'script',
      enabled: true,
      language: 'tsx'
    })
    const updated = service.updatePage(db, page.id, { content: next, version: page.version })
    expect(updated?.content).toBe(next)
  })

  it('preserves stored legacy/malformed content verbatim (validate-on-write only)', () => {
    // Simulate legacy rows written before canonical validation existed by
    // inserting through the repository directly. Legacy garbage indexes as
    // empty search text, matching extractSearchableContent's contract.
    const legacy = service.createPage(db, { title: 'Legacy', pageType: 'rich', content: '' })
    repo.createPage(
      db,
      crypto.randomUUID(),
      'Legacy HTML',
      'html',
      '<p>pre-canonical garbage</p>',
      ''
    )

    // Read returns the stored bytes untouched.
    const listed = service.listPages(db, { search: 'Legacy HTML' })
    const legacyPage = listed.pages.find((p) => p.title === 'Legacy HTML')
    if (!legacyPage) {
      throw new Error('legacy page should be listed')
    }
    expect(legacyPage.content).toBe('<p>pre-canonical garbage</p>')

    // Title-only updates succeed without rewriting content.
    const renamed = service.updatePage(db, legacyPage.id, {
      title: 'Legacy Renamed',
      version: legacyPage.version
    })
    expect(renamed?.content).toBe('<p>pre-canonical garbage</p>')

    // Duplicates copy the malformed content verbatim.
    const copy = service.duplicatePage(db, legacyPage.id)
    expect(copy?.content).toBe('<p>pre-canonical garbage</p>')

    void legacy
  })

  it('duplicates and deletes html pages unchanged', () => {
    const canonical = '{"version":3,"html":"<b>x</b>","jsEnabled":false}'
    const page = service.createPage(db, {
      title: 'Dup Delete',
      pageType: 'html',
      content: canonical
    })
    const copy = service.duplicatePage(db, page.id)
    expect(copy?.content).toBe(canonical)
    expect(copy?.pageType).toBe('html')
    expect(service.softDeletePage(db, page.id)).toBe(true)
    expect(service.getPage(db, page.id)).toBeNull()
  })
})

describe('HTML-page search indexing', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterAll(async () => {
    await closeDatabase()
    cleanup(tempDir)
  })

  it('indexes readable HTML text, not markup, CSS or JavaScript', () => {
    const canonical = JSON.stringify({
      version: 3,
      html: '<h1>Photosynthesis Overview</h1><p>Chloroplasts convert light energy.</p><style>.cssOnlyMarker { color: red; }</style><script>var jsOnlyMarker = 1;</script>',
      jsEnabled: false
    })
    const page = service.createPage(db, {
      title: 'Biology Notes',
      pageType: 'html',
      content: canonical
    })

    const found = service.listPages(db, { search: 'Chloroplasts' })
    expect(found.pages.some((p) => p.id === page.id)).toBe(true)

    // Markup/CSS/JS source must not match.
    expect(service.listPages(db, { search: 'cssOnlyMarker' }).pages).toHaveLength(0)
    expect(service.listPages(db, { search: 'jsOnlyMarker' }).pages).toHaveLength(0)
    expect(service.listPages(db, { search: '<h1>' }).pages).toHaveLength(0)
  })

  it('refreshes the index when html content is updated', () => {
    const v1 = JSON.stringify({
      version: 3,
      html: '<p>OriginalSearchTerm lives here</p>',
      jsEnabled: false
    })
    const page = service.createPage(db, { title: 'Refresh Test', pageType: 'html', content: v1 })
    expect(service.listPages(db, { search: 'OriginalSearchTerm' }).pages).toHaveLength(1)

    const v2 = JSON.stringify({
      version: 3,
      html: '<p>ReplacementSearchTerm lives here</p>',
      jsEnabled: false
    })
    service.updatePage(db, page.id, { content: v2, version: page.version })

    expect(service.listPages(db, { search: 'OriginalSearchTerm' }).pages).toHaveLength(0)
    expect(service.listPages(db, { search: 'ReplacementSearchTerm' }).pages).toHaveLength(1)
  })

  it('removes the search entry on deletion', () => {
    const canonical = JSON.stringify({
      version: 3,
      html: '<p>DeleteableSearchTerm</p>',
      jsEnabled: false
    })
    const page = service.createPage(db, {
      title: 'Delete Search',
      pageType: 'html',
      content: canonical
    })
    expect(service.listPages(db, { search: 'DeleteableSearchTerm' }).pages).toHaveLength(1)

    service.softDeletePage(db, page.id)
    expect(service.listPages(db, { search: 'DeleteableSearchTerm' }).pages).toHaveLength(0)
  })

  it('keeps rich-page search behavior unchanged (raw JSON indexed)', () => {
    const richJson = '[{"type":"paragraph","content":[{"type":"text","text":"RichRawIndexTerm"}]}]'
    const page = service.createPage(db, {
      title: 'Rich Search',
      pageType: 'rich',
      content: richJson
    })
    // Rich content continues to be indexed verbatim — searching a term that
    // only exists inside the stored JSON still finds the page, exactly as
    // before this phase.
    expect(
      service.listPages(db, { search: 'RichRawIndexTerm' }).pages.some((p) => p.id === page.id)
    ).toBe(true)
  })

  it('duplicates refresh the index for html copies', () => {
    const canonical = JSON.stringify({
      version: 3,
      html: '<p>DuplicateIndexTerm</p>',
      jsEnabled: false
    })
    const page = service.createPage(db, {
      title: 'Dup Search',
      pageType: 'html',
      content: canonical
    })
    const copy = service.duplicatePage(db, page.id)
    expect(copy).not.toBeNull()
    expect(service.listPages(db, { search: 'DuplicateIndexTerm' }).pages).toHaveLength(2)
  })
})

describe('API validation', () => {
  it('CreatePageSchema rejects empty title', async () => {
    const { CreatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    const result = CreatePageSchema.safeParse({ title: '' })
    expect(result.success).toBe(false)
  })

  it('CreatePageSchema rejects title over 200 chars', async () => {
    const { CreatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    const result = CreatePageSchema.safeParse({ title: 'x'.repeat(201) })
    expect(result.success).toBe(false)
  })

  it('CreatePageSchema accepts valid input', async () => {
    const { CreatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    const result = CreatePageSchema.safeParse({ title: 'Valid Title' })
    expect(result.success).toBe(true)
  })

  it('UpdatePageSchema accepts partial updates', async () => {
    const { UpdatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    const result = UpdatePageSchema.safeParse({ title: 'New Title', version: 3 })
    expect(result.success).toBe(true)
  })

  it('UpdatePageSchema rejects empty title', async () => {
    const { UpdatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    const result = UpdatePageSchema.safeParse({ title: '', version: 1 })
    expect(result.success).toBe(false)
  })

  it('UpdatePageSchema requires the write version', async () => {
    const { UpdatePageSchema } = await import('@rtwiki/shared/schemas/pages')
    expect(UpdatePageSchema.safeParse({ title: 'New Title' }).success).toBe(false)
    expect(UpdatePageSchema.safeParse({ content: 'x' }).success).toBe(false)
  })
})
