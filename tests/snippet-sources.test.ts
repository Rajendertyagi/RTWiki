import { describe, expect, it } from 'bun:test'
import { UI_TEXT } from '../src/web/config/index.js'
import type { LinkablePage } from '../src/web/features/rich-editor/wiki-link.js'
import { listRichSnippets } from '../src/web/features/snippets/snippet-sources.js'

/**
 * `listRichSnippets` (plan F2 / T3): the rich counterpart of
 * `listTextSnippets`, unit-tested directly for its filtering (flag, type,
 * trash) and for its parse guard — a rich snippet's stored content is
 * canonical BlockNote JSON, and anything that is not a non-empty JSON
 * array of blocks is excluded rather than offered as a broken option.
 */

const SNIPPET_ID = '11111111-1111-4111-8111-111111111111'
const OTHER_ID = '22222222-2222-4222-8222-222222222222'

const BLOCKS = [
  { type: 'paragraph', content: [{ type: 'text', text: 'Snippet body', styles: {} }] },
  { type: 'paragraph', content: [{ type: 'text', text: 'Second block', styles: {} }] }
]

function richPage(
  id: string,
  title: string,
  blocks: unknown,
  overrides: Partial<LinkablePage> = {}
): LinkablePage {
  return {
    id,
    title,
    pageType: 'rich',
    isSnippet: true,
    content: JSON.stringify(blocks),
    ...overrides
  }
}

describe('listRichSnippets', () => {
  it('returns the parsed blocks of a living rich snippet page', () => {
    expect(listRichSnippets([richPage(SNIPPET_ID, 'Greeting', BLOCKS)])).toEqual([
      { id: SNIPPET_ID, title: 'Greeting', blocks: BLOCKS }
    ])
  })

  it('excludes invalid JSON, a non-array document, and an empty array', () => {
    const pages: LinkablePage[] = [
      richPage(SNIPPET_ID, 'Not Json', BLOCKS, { content: 'not json' }),
      richPage(OTHER_ID, 'Object', BLOCKS, { content: JSON.stringify({ type: 'paragraph' }) }),
      richPage('33333333-3333-4333-8333-333333333333', 'Empty', [])
    ]
    expect(listRichSnippets(pages)).toEqual([])
  })

  it('excludes unflagged, trashed, other-type, and content-less pages', () => {
    const pages: LinkablePage[] = [
      richPage(SNIPPET_ID, 'Greeting', BLOCKS, { isSnippet: false }),
      richPage(OTHER_ID, 'Trashed', BLOCKS, { deletedAt: '2026-12-11T00:00:00.000Z' }),
      richPage('33333333-3333-4333-8333-333333333333', 'Markdown Snippet', BLOCKS, {
        pageType: 'markdown'
      }),
      richPage('44444444-4444-4444-8444-444444444444', 'No Content', BLOCKS, {
        content: undefined
      })
    ]
    expect(listRichSnippets(pages)).toEqual([])
  })

  it('falls back to the untitled label for a snippet with no title', () => {
    expect(listRichSnippets([richPage(SNIPPET_ID, '', BLOCKS)])[0]?.title).toBe(
      UI_TEXT.untitledPage
    )
  })
})
