import { describe, expect, it } from 'bun:test'
import { extractSearchableContent } from '../src/server/services/search-extraction.js'
import type { Page, PageType } from '../src/shared/contracts/pages.js'
import { PAGE_TYPES } from '../src/shared/schemas/pages.js'
import { pageTypeLabel } from '../src/web/components/page-type-badge.js'
import { UI_TEXT } from '../src/web/config/index.js'
import { hasEditor, PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'
import { pagePlainText, pagePreviewText } from '../src/web/util/page-preview-text.js'

function page(pageType: PageType, content: string): Page {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    title: 'Test',
    content,
    pageType,
    parentId: null,
    position: 0,
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    deletedAt: null,
    version: 1,
    icon: null,
    color: null,
    isTemplate: false,
    isSnippet: false
  }
}

const RICH = JSON.stringify([
  { type: 'paragraph', content: [{ type: 'text', text: 'Hello world', styles: {} }] }
])

describe('page-type registry', () => {
  it('is exhaustive against the shared PageType union', () => {
    expect(Object.keys(PAGE_TYPE_REGISTRY).sort()).toEqual([...PAGE_TYPES].sort())
    // Compile-time exhaustiveness: this assignment fails if a PageType is missing.
    const exhaustive: Record<PageType, unknown> = PAGE_TYPE_REGISTRY
    expect(Object.keys(exhaustive).length).toBe(PAGE_TYPES.length)
  })

  it('uses UI_TEXT as the single label source', () => {
    for (const type of PAGE_TYPES) {
      expect(pageTypeLabel(type)).toBe(UI_TEXT[PAGE_TYPE_REGISTRY[type].labelKey])
    }
    // The four existing labels are unchanged by the refactor.
    expect(pageTypeLabel('rich')).toBe('Rich Note')
    expect(pageTypeLabel('html')).toBe('HTML Page')
    expect(pageTypeLabel('markdown')).toBe('Markdown Note')
    expect(pageTypeLabel('diagram')).toBe('Diagram')
  })

  it('keeps the four existing editors and the Code, File and Render Note editors', () => {
    for (const type of PAGE_TYPES) {
      expect(hasEditor(type)).toBe(true)
      expect(PAGE_TYPE_REGISTRY[type].editor).not.toBeNull()
    }
  })

  it('preserves the existing static flags', () => {
    expect(PAGE_TYPE_REGISTRY.rich.supportsWordCount).toBe(true)
    expect(PAGE_TYPE_REGISTRY.html.supportsWordCount).toBe(true)
    expect(PAGE_TYPE_REGISTRY.markdown.supportsWordCount).toBe(true)
    expect(PAGE_TYPE_REGISTRY.diagram.supportsWordCount).toBe(false)
    expect(PAGE_TYPE_REGISTRY.html.hasSubfiles).toBe(false)
    expect(PAGE_TYPE_REGISTRY.rich.hasSubfiles).toBe(false)
  })
})

describe('registry-backed preview extraction', () => {
  it('renders the four existing types identically to the pre-registry reduction', () => {
    expect(pagePlainText(page('rich', RICH))).toBe('Hello world')
    expect(
      pagePlainText(
        page(
          'html',
          JSON.stringify({ version: 3, html: '<p>Hi <b>there</b></p>', jsEnabled: false })
        )
      )
    ).toBe('Hi there')
    expect(pagePlainText(page('markdown', JSON.stringify({ markdown: '# Title\ntext' })))).toBe(
      'Title text'
    )
    expect(pagePlainText(page('diagram', 'anything'))).toBe('')
    expect(pagePreviewText(page('rich', RICH), 5)).toBe('Hello')
  })

  it('extracts readable text for the three new types', () => {
    expect(pagePlainText(page('code', JSON.stringify({ source: 'const x = 1' })))).toBe(
      'const x = 1'
    )
    expect(
      pagePlainText(
        page('file', JSON.stringify({ displayName: 'report.pdf', detectedFormat: 'pdf' }))
      )
    ).toBe('report.pdf pdf')
    expect(pagePlainText(page('render', JSON.stringify({ source: 'linked-note-id' })))).toBe(
      'linked-note-id'
    )
  })

  it('degrades malformed content to empty text for every type', () => {
    for (const type of PAGE_TYPES) {
      expect(pagePlainText(page(type, '{broken'))).toBe('')
    }
  })
})

describe('server search extraction across all page types', () => {
  it('keeps the four existing branches unchanged', () => {
    expect(extractSearchableContent('diagram', 'anything')).toBe('')
    expect(
      extractSearchableContent(
        'html',
        JSON.stringify({ version: 3, html: '<p>Hi <b>there</b></p>', jsEnabled: false })
      )
    ).toBe('Hi there')
    expect(
      extractSearchableContent('markdown', JSON.stringify({ markdown: '# Title\ntext' }))
    ).toBe('# Title\ntext')
    expect(extractSearchableContent('rich', RICH)).toBe('Hello world')
  })

  it('handles code, file and render content safely', () => {
    expect(
      extractSearchableContent(
        'code',
        JSON.stringify({ version: 1, language: 'ts', source: 'const x = 1' })
      )
    ).toBe('const x = 1')
    expect(
      extractSearchableContent(
        'file',
        JSON.stringify({
          version: 1,
          attachmentUrl: '/api/attachments/opaque',
          displayName: 'report.pdf',
          detectedFormat: 'pdf'
        })
      )
    ).toBe('report.pdf pdf')
    expect(
      extractSearchableContent('render', JSON.stringify({ version: 1, source: 'linked-id' }))
    ).toBe('linked-id')
    expect(extractSearchableContent('code', '{broken')).toBe('')
    expect(extractSearchableContent('file', '{broken')).toBe('')
    expect(extractSearchableContent('render', '{broken')).toBe('')
  })
})
