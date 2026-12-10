import { describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { CompletionContext } from '@codemirror/autocomplete'
import { markdown } from '@codemirror/lang-markdown'
import { EditorState } from '@codemirror/state'
import { CODE_LANGUAGES } from '../src/web/features/code/code-registry.js'
import { listFenceLanguages } from '../src/web/features/code/editor-language-loader.js'
import {
  fenceInfoAt,
  fenceLanguageCompletion
} from '../src/web/features/markdown/markdown-fence-completion.js'

/**
 * Fence-language completion context (plan F3 / M1b).
 *
 * `fenceInfoAt` is pure over an `EditorState`, so it is tested headlessly
 * with the real Markdown grammar: the Lezer tree decides what an opening
 * fence line is, and these cases pin the opening/closing/body/tilde/
 * indented/mixed shapes against that tree rather than against fence
 * counting reimplemented in the test.
 */

function stateFor(doc: string): EditorState {
  return EditorState.create({ doc, extensions: [markdown()] })
}

function infoAt(doc: string, pos: number): { from: number; prefix: string } | null {
  return fenceInfoAt(stateFor(doc), pos)
}

describe('fenceInfoAt', () => {
  it('finds the info string on an opening fence', () => {
    expect(infoAt('```jav\ncode\n```', 6)).toEqual({ from: 3, prefix: 'jav' })
    expect(infoAt('```jav\ncode\n```', 4)).toEqual({ from: 3, prefix: 'j' })
  })

  it('finds an empty info string right after the opening fence run', () => {
    expect(infoAt('```\ncode\n```', 3)).toEqual({ from: 3, prefix: '' })
  })

  it('finds an empty prefix at the boundary before existing info', () => {
    // Cursor between the fence run and the info: resolveInner(-1) lands on
    // the CodeMark, so this exercises the first-CodeMark fallback.
    expect(infoAt('```jav\ncode\n```', 3)).toEqual({ from: 3, prefix: '' })
  })

  it('returns null inside the opening fence run itself', () => {
    expect(infoAt('```jav\ncode\n```', 2)).toBeNull()
    expect(infoAt('```jav\ncode\n```', 0)).toBeNull()
  })

  it('returns null on a closing fence', () => {
    // Inside the closing CodeMark, and at its end.
    expect(infoAt('```js\ncode\n```', 12)).toBeNull()
    expect(infoAt('```js\ncode\n```', 14)).toBeNull()
  })

  it('returns null in the fence body', () => {
    expect(infoAt('```js\ncode\n```', 9)).toBeNull()
    // First body character: resolveInner(-1) lands on the FencedCode itself.
    expect(infoAt('```js\ncode\n```', 6)).toBeNull()
  })

  it('finds the info string on a tilde fence', () => {
    expect(infoAt('~~~py\nx\n~~~', 5)).toEqual({ from: 3, prefix: 'py' })
    expect(infoAt('~~~\nx\n~~~', 3)).toEqual({ from: 3, prefix: '' })
  })

  it('finds the info string on an indented fence', () => {
    expect(infoAt('  ```js\nx\n  ```', 7)).toEqual({ from: 5, prefix: 'js' })
    expect(infoAt('- ```js\n  x\n  ```', 7)).toEqual({ from: 5, prefix: 'js' })
  })

  it('handles mixed fences: a second fence, and fences nested in a longer fence', () => {
    const twoFences = '```js\ncode\n```\n\n```py\nx\n```'
    expect(infoAt(twoFences, 21)).toEqual({ from: 19, prefix: 'py' })
    // The inner ``` lines are body text of the outer ```` fence, not openings.
    const nested = '````js\n```\ninner\n```\n````'
    expect(infoAt(nested, 6)).toEqual({ from: 4, prefix: 'js' })
    expect(infoAt(nested, 9)).toBeNull()
  })

  it('returns null when the prefix contains a space', () => {
    // CodeInfo spans "js extra" whole, so the prefix carries the space.
    expect(infoAt('```js extra\nx\n```', 10)).toBeNull()
    expect(infoAt('```js extra\nx\n```', 6)).toBeNull()
  })

  it('returns null outside any fence', () => {
    expect(infoAt('hello', 5)).toBeNull()
    expect(infoAt('```js\ncode\n```\nhello', 20)).toBeNull()
  })
})

describe('fenceLanguageCompletion', () => {
  function complete(doc: string, pos: number) {
    return fenceLanguageCompletion(new CompletionContext(stateFor(doc), pos, true))
  }

  it('offers the canonical id for a typed prefix', () => {
    const result = complete('```jav\nx\n```', 6)
    expect(result?.from).toBe(3)
    expect(result?.options).toContainEqual({ label: 'javascript', detail: 'JavaScript' })
    expect(result?.validFor).toEqual(/^[\w+-]*$/)
  })

  it('matches aliases case-insensitively', () => {
    const byAlias = complete('```JS\nx\n```', 5)
    expect(byAlias?.options).toContainEqual({ label: 'javascript', detail: 'JavaScript' })
    const byPy = complete('```py\nx\n```', 5)
    expect(byPy?.options).toContainEqual({ label: 'python', detail: 'Python' })
  })

  it('offers every language for an empty prefix', () => {
    const result = complete('```\nx\n```', 3)
    expect(result?.options.length).toBe(listFenceLanguages().length)
  })

  it('returns null with no fence context or no match', () => {
    expect(complete('```js\ncode\n```', 9)).toBeNull()
    expect(complete('```zzzz\nx\n```', 7)).toBeNull()
    expect(complete('hello', 5)).toBeNull()
  })
})

describe('listFenceLanguages', () => {
  it('includes javascript with its registry label and aliases', () => {
    const javascript = listFenceLanguages().find((entry) => entry.id === 'javascript')
    expect(javascript).toEqual({
      id: 'javascript',
      label: 'JavaScript',
      aliases: ['javascript', 'js', 'jsx', 'mjs', 'cjs']
    })
  })

  it('includes xml, which has a grammar but no registry entry', () => {
    const xml = listFenceLanguages().find((entry) => entry.id === 'xml')
    expect(xml).toEqual({ id: 'xml', label: 'xml', aliases: [] })
  })

  it('unions the grammar catalogue with the registry, deduped and sorted by id', () => {
    const languages = listFenceLanguages()
    const ids = languages.map((entry) => entry.id)
    expect(new Set(ids).size).toBe(ids.length)
    expect(ids).toEqual([...ids].sort())
    for (const entry of CODE_LANGUAGES) {
      expect(ids).toContain(entry.id)
    }
    // 12 registry ids plus the grammar-only xml.
    expect(ids.length).toBe(CODE_LANGUAGES.length + 1)
  })

  it('loads no grammar: the completion module statically imports none', () => {
    const source = readFileSync(
      new URL('../src/web/features/markdown/markdown-fence-completion.ts', import.meta.url),
      'utf8'
    )
    const staticImports = source.match(/^import .*$/gm) ?? []
    expect(staticImports.some((line) => line.includes('legacy-modes'))).toBe(false)
    expect(staticImports.some((line) => line.includes('lang-javascript'))).toBe(false)
    expect(staticImports.some((line) => line.includes('lang-python'))).toBe(false)
  })
})
