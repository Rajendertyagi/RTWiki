import { beforeAll, describe, expect, it } from 'bun:test'
import { findCommentRanges } from '../src/web/features/markdown/markdown-comment-decoration.js'
import { parseFragment, sharedDom } from './utils/dom-harness.js'

/**
 * The editor's `%%comment%%` range finder, and its agreement with the renderer.
 *
 * The finder is a second implementation of the comment rule (the CodeMirror
 * grammar cannot share the micromark tokenizer), so agreement is enforced
 * here by feeding identical inputs to both: for plain inline text, removing
 * the finder's ranges from the source must yield exactly the text the
 * renderer shows. Code spans and fences are deliberately excluded from the
 * agreement cases — the finder is textual and dims `%%…%%` there too, while
 * the renderer keeps it literal; that cosmetic divergence is documented in
 * `markdown-comment-decoration.ts`.
 */
let renderMarkdown: (source: string) => string

beforeAll(async () => {
  sharedDom()
  ;({ renderMarkdown } = await import('../src/web/features/markdown/markdown-render.js'))
})

describe('findCommentRanges', () => {
  it('finds a basic inline comment', () => {
    expect(findCommentRanges('a %%hidden%% b', 0, 14)).toEqual([{ from: 2, to: 12 }])
  })

  it('counts an empty comment (%%%%)', () => {
    expect(findCommentRanges('a %%%% b', 0, 8)).toEqual([{ from: 2, to: 6 }])
  })

  it('ignores an unmatched mid-line opener', () => {
    expect(findCommentRanges('a %%x b', 0, 7)).toEqual([])
  })

  it('reports an unclosed line-start opener as a block span to the range end', () => {
    // M7a2: the finder passes blockComments:true, and a line-start `%%`
    // always opens a block comment in the renderer (unclosed hides to EOF).
    expect(findCommentRanges('%%x', 0, 3)).toEqual([{ from: 0, to: 3 }])
  })

  it('ignores a single %', () => {
    expect(findCommentRanges('%x%', 0, 3)).toEqual([])
  })

  it('finds multiple comments on one line', () => {
    expect(findCommentRanges('%%a%% and %%b%%', 0, 15)).toEqual([
      { from: 0, to: 5 },
      { from: 10, to: 15 }
    ])
  })

  it('keeps a single % inside the content', () => {
    expect(findCommentRanges('%%a%b%%', 0, 7)).toEqual([{ from: 0, to: 7 }])
  })

  it('spans a line ending for a line-start block opener', () => {
    // M7a2: with blockComments:true the finder dims the whole block span,
    // as the renderer hides it.
    expect(findCommentRanges('%%x\ny%%', 0, 7)).toEqual([{ from: 0, to: 7 }])
  })

  it('does not span a line ending for a mid-line inline opener', () => {
    expect(findCommentRanges('a %%x\ny%%', 0, 9)).toEqual([])
  })

  it('does not report an escaped \\%%x%%', () => {
    expect(findCommentRanges('\\%%x%%', 0, 6)).toEqual([])
  })

  it('clips to the [from, to] range: a span cut by either boundary is not reported', () => {
    const text = 'a %%x%% b' // the comment is [2, 7)
    expect(findCommentRanges(text, 2, 7)).toEqual([{ from: 2, to: 7 }])
    // Cut by `to`: the closer is outside the range.
    expect(findCommentRanges(text, 0, 6)).toEqual([])
    // Cut by `from`: the opener is outside the range.
    expect(findCommentRanges(text, 3, 9)).toEqual([])
    // A range that starts after the opener but contains a later whole comment.
    expect(findCommentRanges('%%a%% %%b%%', 6, 11)).toEqual([{ from: 6, to: 11 }])
  })

  it('is total on empty and inverted ranges', () => {
    expect(findCommentRanges('', 0, 0)).toEqual([])
    expect(findCommentRanges('%%x%%', 10, 2)).toEqual([])
    expect(findCommentRanges('%%x%%', 0, 0)).toEqual([])
  })
})

describe('finder/renderer agreement', () => {
  /**
   * For each source, the visible text is the source with the finder's ranges
   * removed — and that must be exactly what the renderer shows. This is the
   * test that keeps the two implementations of the rule from drifting.
   */
  const cases = [
    'a %%hidden%% b',
    'a %%%% b',
    '%%a%% and %%b%%',
    '%%a%b%%',
    '%%x',
    '%x%',
    '%%%x%%%',
    '%%x%%%',
    '%%%%%',
    '%%%%%%',
    '100%% sure',
    'x %%a%b%% y'
  ]

  it('agrees on the escaped \\%%x%%: no range, and the renderer shows the literal', () => {
    // The generic loop below compares against the source with ranges
    // removed, which cannot hold here: the renderer also resolves the
    // escape, so its text is `%%x%%` while the source is `\%%x%%`. What
    // must agree is the comment decision — neither side treats it as a
    // comment.
    const source = '\\%%x%%'
    expect(findCommentRanges(source, 0, source.length)).toEqual([])
    expect(parseFragment(renderMarkdown(source)).body.textContent).toBe('%%x%%')
  })

  for (const source of cases) {
    it(`agrees on ${JSON.stringify(source)}`, () => {
      const ranges = findCommentRanges(source, 0, source.length)
      let visible = ''
      let cursor = 0
      for (const range of ranges) {
        visible += source.slice(cursor, range.from)
        cursor = range.to
      }
      visible += source.slice(cursor)
      const doc = parseFragment(renderMarkdown(source))
      // Leading whitespace is dropped from both sides: for a line-start
      // block comment the renderer drops the separator space after the
      // closing `%%` when it opens the trailing paragraph, while the finder
      // preserves source whitespace (`%%a%% and %%b%%` -> `and ` vs ` and `).
      expect((doc.body.textContent ?? '').replace(/^\s+/, '')).toBe(visible.replace(/^\s+/, ''))
    })
  }
})
