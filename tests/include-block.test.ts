import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { mkdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import * as service from '../src/server/services/page-service.js'
import { serializeCodeContent } from '../src/shared/schemas/code-content.js'
import { attachmentUrlFor, serializeFileContent } from '../src/shared/schemas/file-content.js'
import { serializeMarkdownContent } from '../src/shared/schemas/markdown-content.js'
import {
  type IncludePage,
  MAX_INCLUDE_DEPTH,
  resolveInclude
} from '../src/web/features/rich-editor/blocks/include-resolution.js'

function page(overrides: Partial<IncludePage> & { id: string }): IncludePage {
  return {
    title: 'Target',
    pageType: 'rich',
    content: '',
    deletedAt: null,
    ...overrides
  }
}

const RICH = JSON.stringify([
  { type: 'paragraph', content: [{ type: 'text', text: 'Hello from the target', styles: {} }] }
])

describe('include resolution', () => {
  it('produces a read-only preview for each includable page type', () => {
    const pages: IncludePage[] = [
      page({ id: 'rich', pageType: 'rich', content: RICH }),
      page({
        id: 'html',
        pageType: 'html',
        content: JSON.stringify({
          version: 2,
          html: '<h1>Heading</h1><script>alert(1)</script>',
          css: '',
          javascript: 'alert(1)',
          jsEnabled: true
        })
      }),
      page({
        id: 'md',
        pageType: 'markdown',
        content: serializeMarkdownContent({ version: 1, markdown: '# Title\n\nBody text' })
      }),
      page({
        id: 'code',
        pageType: 'code',
        content: serializeCodeContent({ version: 1, language: 'ts', source: 'const x = 1' })
      }),
      page({
        id: 'file',
        pageType: 'file',
        content: serializeFileContent({
          version: 1,
          attachmentUrl: attachmentUrlFor('abc123'),
          displayName: 'notes.pdf',
          detectedFormat: 'application/pdf'
        })
      }),
      page({ id: 'diagram', pageType: 'diagram', content: '' })
    ]

    const rich = resolveInclude('rich', pages, { ancestorIds: ['host'], depth: 1 })
    expect(rich.kind).toBe('ok')
    if (rich.kind === 'ok') {
      expect(rich.preview.kind).toBe('rich')
      expect(rich.preview.text).toContain('Hello from the target')
    }

    const html = resolveInclude('html', pages, { ancestorIds: ['host'], depth: 1 })
    expect(html.kind).toBe('ok')
    if (html.kind === 'ok') {
      expect(html.preview.text).toContain('Heading')
      // No script text and no JS execution path in the preview.
      expect(html.preview.text).not.toContain('alert')
      expect(html.preview.text).not.toContain('<script')
    }

    const md = resolveInclude('md', pages, { ancestorIds: ['host'], depth: 1 })
    expect(md.kind).toBe('ok')
    if (md.kind === 'ok') expect(md.preview.text).toContain('Body text')

    const code = resolveInclude('code', pages, { ancestorIds: ['host'], depth: 1 })
    expect(code.kind).toBe('ok')
    if (code.kind === 'ok') expect(code.preview.text).toContain('const x = 1')

    const file = resolveInclude('file', pages, { ancestorIds: ['host'], depth: 1 })
    expect(file.kind).toBe('ok')
    if (file.kind === 'ok') {
      expect(file.preview.kind).toBe('file')
      expect(file.preview.text).toContain('notes.pdf')
    }

    const diagram = resolveInclude('diagram', pages, { ancestorIds: ['host'], depth: 1 })
    expect(diagram.kind).toBe('ok')
  })

  it('reports a missing target for an unknown id and for a trashed page', () => {
    const pages = [page({ id: 'gone', deletedAt: '2026-01-01T00:00:00.000Z' })]
    expect(resolveInclude('unknown', pages, { ancestorIds: [], depth: 1 }).kind).toBe('missing')
    expect(resolveInclude('gone', pages, { ancestorIds: [], depth: 1 }).kind).toBe('missing')
  })

  it('detects a cycle before resolving the target', () => {
    const pages = [page({ id: 'a', content: RICH }), page({ id: 'b', content: RICH })]
    expect(resolveInclude('a', pages, { ancestorIds: ['host', 'b', 'a'], depth: 3 }).kind).toBe(
      'cycle'
    )
  })

  it('stops at the maximum include depth', () => {
    const pages = [page({ id: 'deep', content: RICH })]
    expect(
      resolveInclude('deep', pages, { ancestorIds: ['host'], depth: MAX_INCLUDE_DEPTH + 1 }).kind
    ).toBe('too-deep')
  })

  it('excludes active Render Notes from inclusion', () => {
    const pages = [page({ id: 'render', pageType: 'render', content: '' })]
    expect(resolveInclude('render', pages, { ancestorIds: [], depth: 1 }).kind).toBe('excluded')
  })

  it('follows nested includes but stops a two-page cycle', () => {
    const a = JSON.stringify([
      { type: 'paragraph', content: [{ type: 'text', text: 'A body', styles: {} }] },
      { type: 'include', props: { targetId: 'b' }, content: [] }
    ])
    const b = JSON.stringify([
      { type: 'paragraph', content: [{ type: 'text', text: 'B body', styles: {} }] },
      { type: 'include', props: { targetId: 'a' }, content: [] }
    ])
    const pages = [page({ id: 'a', content: a }), page({ id: 'b', content: b })]
    const result = resolveInclude('a', pages, { ancestorIds: ['host'], depth: 1 })
    expect(result.kind).toBe('ok')
    if (result.kind === 'ok') {
      expect(result.preview.text).toContain('A body')
      expect(result.preview.text).toContain('B body')
      // The cycle back to 'a' contributed no text and did not recurse forever.
      expect(result.preview.text.match(/A body/g)?.length).toBe(1)
    }
  })

  it('returns metadata text for file notes, including formats with no inline viewer', () => {
    const pages = [
      page({
        id: 'legacy',
        pageType: 'file',
        content: serializeFileContent({
          version: 1,
          attachmentUrl: attachmentUrlFor('abc123'),
          displayName: 'old.doc',
          detectedFormat: 'application/msword'
        })
      })
    ]
    const result = resolveInclude('legacy', pages, { ancestorIds: [], depth: 1 })
    expect(result.kind).toBe('ok')
    if (result.kind === 'ok') {
      expect(result.preview.kind).toBe('file')
      // Include cards show metadata/text only; no inline viewer is mounted.
      expect(result.preview.text).toContain('old.doc')
    }
  })

  it('never mounts a second editor or autosave lifecycle', () => {
    const source = readFileSync(
      join(process.cwd(), 'src/web/features/rich-editor/blocks/include-block.tsx'),
      'utf8'
    )
    expect(source).not.toContain('useCreateBlockNote')
    expect(source).not.toContain('useAutosave')
    expect(source).not.toContain('BlockNoteView')
    expect(source).not.toContain('MarkdownWorkspace')
  })
})

describe('include reference lifecycle', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  beforeEach(async () => {
    tempDir = join(
      tmpdir(),
      `rtwiki-include-lifecycle-${Date.now()}-${Math.random().toString(36).slice(2)}`
    )
    mkdirSync(tempDir, { recursive: true })
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterEach(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  const INCLUDE_DOC = JSON.stringify([
    { type: 'include', props: { targetId: 'target-id' }, content: [] }
  ])

  it('keeps the authoritative target id through duplicate, trash and restore', () => {
    const host = service.createPage(db, {
      title: 'Host',
      pageType: 'rich',
      content: INCLUDE_DOC
    })
    const copy = service.duplicatePage(db, host.id)
    expect(copy?.content).toBe(INCLUDE_DOC)

    expect(service.softDeletePage(db, host.id)).toBe(true)
    expect(service.getPage(db, host.id)).toBeNull()
    const restored = service.restorePage(db, host.id)
    expect(restored?.content).toBe(INCLUDE_DOC)
  })

  it('keeps the target id in revision history and restores it', () => {
    const host = service.createPage(db, {
      title: 'Host',
      pageType: 'rich',
      content: INCLUDE_DOC
    })
    service.updatePage(db, host.id, { title: 'Renamed', version: host.version })
    const revisions = service.listPageRevisions(db, host.id)
    expect(revisions.length).toBeGreaterThan(0)
    const before = revisions[0]
    expect(before?.content).toBe(INCLUDE_DOC)
    const restored = service.restorePage(db, host.id, { revisionId: before?.id })
    expect(restored?.content).toBe(INCLUDE_DOC)
  })
})
