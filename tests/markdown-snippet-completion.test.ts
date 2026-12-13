import { describe, expect, it } from 'bun:test'
import { CompletionContext } from '@codemirror/autocomplete'
import { markdown } from '@codemirror/lang-markdown'
import { EditorState } from '@codemirror/state'
import { UI_TEXT } from '../src/web/config/index.js'
import { snippetCompletionFactory } from '../src/web/features/markdown/markdown-snippet-completion.js'
import type { LinkablePage } from '../src/web/features/rich-editor/wiki-link.js'
import { listTextSnippets } from '../src/web/features/snippets/snippet-sources.js'

/**
 * `/snippet` completion (plan F2 / T2), tested headlessly.
 *
 * The completion source is pure over an `EditorState` plus the snippet list
 * its factory reader returns, so it is exercised with the real Markdown
 * grammar: the Lezer tree decides what is code. `listTextSnippets` — the
 * shared source the workspace feeds the factory — is unit-tested directly
 * for its filtering (flag, type, trash, parseability) and for the stored
 * shapes it extracts text from: the Markdown envelope `{version, markdown}`
 * and the Code envelope `{version, language, source}`.
 */

const GREETING_ID = '11111111-1111-4111-8111-111111111111'
const FAREWELL_ID = '22222222-2222-4222-8222-222222222222'

const GREETING_MARKDOWN = 'Hello there.\n'
const FAREWELL_MARKDOWN = '---\ndescription: "A reusable sign-off"\n---\nBye now.\n'

function markdownPage(
  id: string,
  title: string,
  markdown: string,
  overrides: Partial<LinkablePage> = {}
): LinkablePage {
  return {
    id,
    title,
    pageType: 'markdown',
    isSnippet: true,
    content: JSON.stringify({ version: 1, markdown }),
    ...overrides
  }
}

function codePage(id: string, title: string, source: string): LinkablePage {
  return {
    id,
    title,
    pageType: 'code',
    isSnippet: true,
    content: JSON.stringify({ version: 1, language: 'plaintext', source })
  }
}

const PAGES: LinkablePage[] = [
  markdownPage(GREETING_ID, 'Greeting', GREETING_MARKDOWN),
  markdownPage(FAREWELL_ID, 'Farewell', FAREWELL_MARKDOWN)
]

function stateFor(doc: string): EditorState {
  return EditorState.create({ doc, extensions: [markdown()] })
}

function complete(doc: string, pos: number, pages: LinkablePage[] = PAGES) {
  const source = snippetCompletionFactory(() => listTextSnippets(pages, 'markdown'))
  return source(new CompletionContext(stateFor(doc), pos, true))
}

describe('snippetCompletionFactory', () => {
  it('offers snippets for a /snippet trigger with a query, from the trigger start', () => {
    const result = complete('hello /snippet greet', 20)
    expect(result?.from).toBe(6)
    expect(result?.options).toContainEqual({
      label: 'Greeting',
      detail: undefined,
      apply: GREETING_MARKDOWN
    })
    // The non-matching snippet is filtered out by the query.
    expect(result?.options.map((option) => option.label)).not.toContain('Farewell')
    // The source filters itself, so CodeMirror's label filtering — which
    // would match titles against the `/snippet` trigger text — must stay off.
    expect(result?.filter).toBe(false)
  })

  it('filters case-insensitively by title', () => {
    const result = complete('/snippet GREET', 14)
    expect(result?.options.map((option) => option.label)).toEqual(['Greeting'])
  })

  it('lists every snippet for an empty query, capped at 8', () => {
    const many: LinkablePage[] = Array.from({ length: 10 }, (_, index) =>
      markdownPage(
        `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
        `Snippet ${index}`,
        `body ${index}\n`
      )
    )
    const bare = complete('/snippet', 8, many)
    expect(bare?.from).toBe(0)
    expect(bare?.options.length).toBe(8)

    const queried = complete('/snippet snippet', 16, many)
    expect(queried?.options.length).toBe(8)
  })

  it('replaces the whole /snippet-plus-query span with the snippet text on apply', () => {
    const doc = 'before /snippet greet after'
    const pos = doc.indexOf('greet') + 'greet'.length
    const result = complete(doc, pos)
    expect(result?.from).toBe(7)
    const option = result?.options.find((candidate) => candidate.label === 'Greeting')
    expect(option?.apply).toBe(GREETING_MARKDOWN)
    // CodeMirror applies a string option by replacing `from..pos`; simulate
    // that replacement to pin the whole-span semantics.
    const replaced = `${doc.slice(0, result?.from)}${option?.apply ?? ''}${doc.slice(pos)}`
    expect(replaced).toBe(`before ${GREETING_MARKDOWN} after`)
  })

  it('shows the frontmatter description as detail, and no detail without one', () => {
    const withDescription = complete('/snippet fare', 13)
    expect(withDescription?.options).toContainEqual({
      label: 'Farewell',
      detail: 'A reusable sign-off',
      apply: FAREWELL_MARKDOWN
    })

    const without = complete('/snippet greet', 14)
    const greeting = without?.options.find((option) => option.label === 'Greeting')
    expect(greeting?.detail).toBeUndefined()
  })

  it('returns null inside a fenced code block', () => {
    const doc = '```js\n/snippet greet\n```'
    expect(complete(doc, doc.indexOf('greet') + 5)).toBeNull()
  })

  it('returns null inside an inline code span', () => {
    const doc = '`/snippet greet`'
    expect(complete(doc, doc.indexOf('greet') + 5)).toBeNull()
  })

  it('returns null with no trigger, a longer word, or a query matching nothing', () => {
    expect(complete('hello', 5)).toBeNull()
    expect(complete('/snippetfoo', 11)).toBeNull()
    expect(complete('/snippet zzzz', 13)).toBeNull()
  })

  it('reads the snippet list fresh on every invocation, through the factory reader', () => {
    const pages: LinkablePage[] = [markdownPage(GREETING_ID, 'Greeting', GREETING_MARKDOWN)]
    const source = snippetCompletionFactory(() => listTextSnippets(pages, 'markdown'))
    const before = source(new CompletionContext(stateFor('/snippet greet'), 14, true))
    expect(before?.options.map((option) => option.label)).toEqual(['Greeting'])

    pages.push(markdownPage(FAREWELL_ID, 'Greeting Card', FAREWELL_MARKDOWN))
    const after = source(new CompletionContext(stateFor('/snippet greet'), 14, true))
    expect(after?.options.map((option) => option.label)).toContain('Greeting Card')
  })
})

describe('listTextSnippets', () => {
  it('extracts Markdown source from the stored envelope', () => {
    expect(listTextSnippets(PAGES, 'markdown')).toEqual([
      { id: GREETING_ID, title: 'Greeting', detail: undefined, text: GREETING_MARKDOWN },
      { id: FAREWELL_ID, title: 'Farewell', detail: 'A reusable sign-off', text: FAREWELL_MARKDOWN }
    ])
  })

  it('excludes unflagged, trashed, and other-type pages', () => {
    const pages: LinkablePage[] = [
      markdownPage(GREETING_ID, 'Greeting', GREETING_MARKDOWN, { isSnippet: false }),
      markdownPage(FAREWELL_ID, 'Farewell', FAREWELL_MARKDOWN, {
        deletedAt: '2026-12-11T00:00:00.000Z'
      }),
      markdownPage('33333333-3333-4333-8333-333333333333', 'Rich Snippet', '[]', {
        pageType: 'rich'
      }),
      codePage('44444444-4444-4444-8444-444444444444', 'Code Snippet', 'const x = 1\n')
    ]
    expect(listTextSnippets(pages, 'markdown')).toEqual([])
  })

  it('excludes Markdown pages whose stored content does not parse, or is empty', () => {
    const pages: LinkablePage[] = [
      markdownPage(GREETING_ID, 'Not Json', GREETING_MARKDOWN, { content: 'not json' }),
      markdownPage(FAREWELL_ID, 'Wrong Version', FAREWELL_MARKDOWN, {
        content: JSON.stringify({ version: 2, markdown: FAREWELL_MARKDOWN })
      }),
      markdownPage('55555555-5555-4555-8555-555555555555', 'Empty', ''),
      markdownPage('66666666-6666-4666-8666-666666666666', 'No Content', GREETING_MARKDOWN, {
        content: undefined
      })
    ]
    expect(listTextSnippets(pages, 'markdown')).toEqual([])
  })

  it('falls back to the untitled label for a snippet with no title', () => {
    const pages = [markdownPage(GREETING_ID, '', GREETING_MARKDOWN)]
    expect(listTextSnippets(pages, 'markdown')[0]?.title).toBe(UI_TEXT.untitledPage)
  })

  it('reads a description only from a top-level frontmatter line', () => {
    const bodyOnly = markdownPage(GREETING_ID, 'Body', 'description: not metadata\n\nBody text.\n')
    const nested = markdownPage(
      FAREWELL_ID,
      'Nested',
      '---\nmeta:\n  description: nested value\n---\nBody text.\n'
    )
    const unquoted = markdownPage(
      '77777777-7777-4777-8777-777777777777',
      'Unquoted',
      "---\ndescription: 'single quoted'\n---\nBody text.\n"
    )
    const options = listTextSnippets([bodyOnly, nested, unquoted], 'markdown')
    expect(options.find((option) => option.title === 'Body')?.detail).toBeUndefined()
    expect(options.find((option) => option.title === 'Nested')?.detail).toBeUndefined()
    expect(options.find((option) => option.title === 'Unquoted')?.detail).toBe('single quoted')
  })

  it('extracts Code source from its stored envelope, for the code editor (T3)', () => {
    const pages: LinkablePage[] = [
      codePage(GREETING_ID, 'Code Greeting', 'const greeting = "hi"\n'),
      codePage(FAREWELL_ID, 'Broken Code', 'const greeting = "hi"\n'),
      codePage('88888888-8888-4888-8888-888888888888', 'Empty Code', '')
    ]
    pages[1] = { ...pages[1], content: 'not json' }
    expect(listTextSnippets(pages, 'code')).toEqual([
      {
        id: GREETING_ID,
        title: 'Code Greeting',
        detail: undefined,
        text: 'const greeting = "hi"\n'
      }
    ])
    // The same pages offer nothing to the Markdown editor.
    expect(listTextSnippets(pages, 'markdown')).toEqual([])
  })
})
