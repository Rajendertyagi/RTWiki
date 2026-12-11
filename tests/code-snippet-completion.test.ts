import { describe, expect, it } from 'bun:test'
import { autocompletion, CompletionContext } from '@codemirror/autocomplete'
import { javascript } from '@codemirror/lang-javascript'
import { EditorState } from '@codemirror/state'
import {
  codeSnippetCompletionExtension,
  codeSnippetCompletionFactory
} from '../src/web/features/code/code-snippet-completion.js'
import type { LinkablePage } from '../src/web/features/rich-editor/wiki-link.js'
import { listTextSnippets } from '../src/web/features/snippets/snippet-sources.js'

/**
 * `/snippet` completion for the Code editor (plan F2 / T3), tested headlessly.
 *
 * The completion source is pure over an `EditorState` plus the snippet list
 * its factory reader returns, so it is exercised with the real JavaScript
 * grammar: the Lezer tree decides what is a string or a comment. The
 * string/comment guard is a documented heuristic (Lezer node names vary by
 * language), pinned here for the JavaScript grammar the Code editor ships.
 * `listTextSnippets` with `'code'` — the source the workspace feeds the
 * factory — is covered in `markdown-snippet-completion.test.ts`.
 */

const GREETING_ID = '11111111-1111-4111-8111-111111111111'
const FAREWELL_ID = '22222222-2222-4222-8222-222222222222'

const GREETING_SOURCE = 'const greeting = "hi"\n'
const FAREWELL_SOURCE = 'const farewell = "bye"\n'

function codePage(
  id: string,
  title: string,
  source: string,
  overrides: Partial<LinkablePage> = {}
): LinkablePage {
  return {
    id,
    title,
    pageType: 'code',
    isSnippet: true,
    content: JSON.stringify({ version: 1, language: 'javascript', source }),
    ...overrides
  }
}

const PAGES: LinkablePage[] = [
  codePage(GREETING_ID, 'Greeting', GREETING_SOURCE),
  codePage(FAREWELL_ID, 'Farewell', FAREWELL_SOURCE)
]

function stateFor(doc: string): EditorState {
  return EditorState.create({ doc, extensions: [javascript()] })
}

function complete(doc: string, pos: number, pages: LinkablePage[] = PAGES) {
  const source = codeSnippetCompletionFactory(() => listTextSnippets(pages, 'code'))
  return source(new CompletionContext(stateFor(doc), pos, true))
}

describe('codeSnippetCompletionFactory', () => {
  it('offers snippets for a /snippet trigger with a query, from the trigger start', () => {
    const result = complete('const x = 1\n/snippet greet', 26)
    expect(result?.from).toBe(12)
    expect(result?.options).toContainEqual({
      label: 'Greeting',
      detail: undefined,
      apply: GREETING_SOURCE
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
      codePage(
        `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
        `Snippet ${index}`,
        `const snippet${index} = ${index}\n`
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
    expect(option?.apply).toBe(GREETING_SOURCE)
    // CodeMirror applies a string option by replacing `from..pos`; simulate
    // that replacement to pin the whole-span semantics.
    const replaced = `${doc.slice(0, result?.from)}${option?.apply ?? ''}${doc.slice(pos)}`
    expect(replaced).toBe(`before ${GREETING_SOURCE} after`)
  })

  it('returns null inside a string literal', () => {
    const doc = 'const s = "/snippet greet"'
    expect(complete(doc, doc.indexOf('greet') + 5)).toBeNull()
  })

  it('returns null inside a comment', () => {
    const doc = '// /snippet greet'
    expect(complete(doc, doc.indexOf('greet') + 5)).toBeNull()
  })

  it('returns null with no trigger, a longer word, or a query matching nothing', () => {
    expect(complete('const x = 1', 11)).toBeNull()
    expect(complete('/snippetfoo', 11)).toBeNull()
    expect(complete('/snippet zzzz', 13)).toBeNull()
  })

  it('reads the snippet list fresh on every invocation, through the factory reader', () => {
    const pages: LinkablePage[] = [codePage(GREETING_ID, 'Greeting', GREETING_SOURCE)]
    const source = codeSnippetCompletionFactory(() => listTextSnippets(pages, 'code'))
    const before = source(new CompletionContext(stateFor('/snippet greet'), 14, true))
    expect(before?.options.map((option) => option.label)).toEqual(['Greeting'])

    pages.push(codePage(FAREWELL_ID, 'Greeting Card', FAREWELL_SOURCE))
    const after = source(new CompletionContext(stateFor('/snippet greet'), 14, true))
    expect(after?.options.map((option) => option.label)).toContain('Greeting Card')
  })
})

describe('codeSnippetCompletionExtension', () => {
  it('installs alongside the base autocompletion extension without a config conflict', () => {
    // The shared editor installs `autocompletion()` with an empty config;
    // the snippet extension's override must merge into the same facet
    // rather than throw a config-merge conflict at state creation.
    const state = EditorState.create({
      doc: '/snippet greet',
      extensions: [
        javascript(),
        autocompletion(),
        codeSnippetCompletionExtension(() => listTextSnippets(PAGES, 'code'))
      ]
    })
    expect(state.doc.toString()).toBe('/snippet greet')
  })
})
