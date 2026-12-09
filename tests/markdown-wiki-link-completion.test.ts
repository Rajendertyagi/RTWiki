import { describe, expect, it } from 'bun:test'
import { CompletionContext } from '@codemirror/autocomplete'
import { markdown } from '@codemirror/lang-markdown'
import { EditorState } from '@codemirror/state'
import { UI_TEXT } from '../src/web/config/index.js'
import { wikiLinkCompletionFactory } from '../src/web/features/markdown/markdown-wiki-link-completion.js'
import type { LinkablePage } from '../src/web/features/rich-editor/wiki-link.js'

/**
 * `[[ ]]` note-link completion (plan F2 / M2b), tested headlessly.
 *
 * The source is pure over an `EditorState` plus the page list its factory
 * reader returns, so it is exercised with the real Markdown grammar: the
 * Lezer tree decides what is code, and these cases pin the `[[`/`@`
 * triggers, the 8-option cap inherited from `filterLinkablePages`, the
 * canonical `[[<id>]]` insertion, and inertness inside code spans and
 * fences against that tree rather than against a reimplemented guard.
 */

const TARGET_ID = '11111111-1111-4111-8111-111111111111'
const OTHER_ID = '22222222-2222-4222-8222-222222222222'

const PAGES: LinkablePage[] = [
  { id: TARGET_ID, title: 'Target Page' },
  { id: OTHER_ID, title: 'Other Note' }
]

function stateFor(doc: string): EditorState {
  return EditorState.create({ doc, extensions: [markdown()] })
}

function complete(doc: string, pos: number, pages: LinkablePage[] = PAGES) {
  const source = wikiLinkCompletionFactory(() => pages)
  return source(new CompletionContext(stateFor(doc), pos, true))
}

describe('wikiLinkCompletionFactory', () => {
  it('offers filtered pages for a [[ trigger, inserting the canonical [[id]]', () => {
    const result = complete('hello [[tar', 11)
    expect(result?.from).toBe(6)
    expect(result?.options).toContainEqual({
      label: 'Target Page',
      detail: TARGET_ID,
      apply: `[[${TARGET_ID}]]`
    })
    // The non-matching page is filtered out by the query.
    expect(result?.options.map((option) => option.label)).not.toContain('Other Note')
    // The source filters itself, so CodeMirror's label filtering — which
    // would match titles against the `[[` trigger text — must stay off.
    expect(result?.filter).toBe(false)
  })

  it('offers filtered pages for an @ trigger, inserting the canonical [[id]]', () => {
    const result = complete('hello @tar', 10)
    expect(result?.from).toBe(6)
    expect(result?.options).toContainEqual({
      label: 'Target Page',
      detail: TARGET_ID,
      apply: `[[${TARGET_ID}]]`
    })
  })

  it('offers pages for an empty [[ query', () => {
    const result = complete('[[', 2)
    expect(result?.from).toBe(0)
    expect(result?.options.length).toBe(2)
  })

  it('caps the options at 8, via filterLinkablePages', () => {
    const many: LinkablePage[] = Array.from({ length: 12 }, (_, index) => ({
      id: `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
      title: `Target ${index}`
    }))
    const result = complete('[[target', 8, many)
    expect(result?.options.length).toBe(8)
  })

  it('labels an untitled page with the untitled fallback', () => {
    const untitled: LinkablePage[] = [{ id: TARGET_ID, title: '' }]
    const result = complete('[[', 2, untitled)
    expect(result?.options).toContainEqual({
      label: UI_TEXT.untitledPage,
      detail: TARGET_ID,
      apply: `[[${TARGET_ID}]]`
    })
  })

  it('reads the page list fresh on every invocation, through the factory reader', () => {
    // The workspace hands the factory a ref reader so the extension identity
    // stays stable while the list changes; pin that the source never caches
    // the list it was first called with.
    const pages: LinkablePage[] = [{ id: TARGET_ID, title: 'Target Page' }]
    const source = wikiLinkCompletionFactory(() => pages)
    const before = source(new CompletionContext(stateFor('[[tar'), 5, true))
    expect(before?.options.map((option) => option.label)).toEqual(['Target Page'])

    pages.push({ id: OTHER_ID, title: 'Target Practice' })
    const after = source(new CompletionContext(stateFor('[[tar'), 5, true))
    expect(after?.options.map((option) => option.label)).toContain('Target Practice')
  })

  it('returns null inside a fenced code block', () => {
    expect(complete('```js\n[[tar\n```', 11)).toBeNull()
    expect(complete('```\n@tar\n```', 8)).toBeNull()
  })

  it('returns null inside an inline code span', () => {
    expect(complete('`[[tar`', 6)).toBeNull()
    expect(complete('`@tar`', 5)).toBeNull()
  })

  it('returns null with no trigger, or with a query that matches nothing', () => {
    expect(complete('hello', 5)).toBeNull()
    expect(complete('[[zzzz', 6)).toBeNull()
    expect(complete('@zzzz', 5)).toBeNull()
  })

  it('offers again once the cursor has left the code span', () => {
    const result = complete('a `code` [[tar', 14)
    expect(result?.options).toContainEqual({
      label: 'Target Page',
      detail: TARGET_ID,
      apply: `[[${TARGET_ID}]]`
    })
  })
})
