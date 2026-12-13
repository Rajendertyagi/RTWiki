import { beforeAll, describe, expect, it } from 'bun:test'
import {
  findInlineCommentSpans,
  stripInlineComments
} from '../src/shared/markdown/inline-comments.js'
import { parseFragment, sharedDom } from './utils/dom-harness.js'

/**
 * The shared textual scanner for inline `%%comment%%` spans, and its
 * agreement with the renderer.
 *
 * The scanner (`src/shared/markdown/inline-comments.ts`) is the one textual
 * implementation shared by the editor decoration finder, the heading
 * outline and the server search extractor. The renderer
 * (`comment-inline-rule.ts`) is a micromark tokenizer, not the same code, so
 * agreement is enforced here by feeding identical inputs to both: for plain
 * inline text, stripping the scanner's spans from the source must yield
 * exactly the text the renderer shows. Code spans and fences are excluded
 * from the agreement cases — the scanner is textual and also matches
 * `%%…%%` there, while the renderer keeps code literal; that divergence is
 * documented in `markdown-comment-decoration.ts` and, for search, in
 * `search-extraction.ts`.
 */
let renderMarkdown: (source: string) => string

beforeAll(async () => {
  sharedDom()
  ;({ renderMarkdown } = await import('../src/web/features/markdown/markdown-render.js'))
})

describe('findInlineCommentSpans', () => {
  it('finds a basic inline comment', () => {
    expect(findInlineCommentSpans('a %%hidden%% b')).toEqual([{ from: 2, to: 12 }])
  })

  it('counts an empty comment (%%%%)', () => {
    expect(findInlineCommentSpans('a %%%% b')).toEqual([{ from: 2, to: 6 }])
    expect(findInlineCommentSpans('%%%%')).toEqual([{ from: 0, to: 4 }])
    expect(findInlineCommentSpans('%%%%a')).toEqual([{ from: 0, to: 4 }])
  })

  it('ignores an unmatched opener', () => {
    expect(findInlineCommentSpans('%%x')).toEqual([])
    expect(findInlineCommentSpans('a %%x b')).toEqual([])
  })

  it('ignores a single %', () => {
    expect(findInlineCommentSpans('%x%')).toEqual([])
    expect(findInlineCommentSpans('50% off')).toEqual([])
    expect(findInlineCommentSpans('%20')).toEqual([])
  })

  it('finds multiple comments on one line', () => {
    expect(findInlineCommentSpans('%%a%% and %%b%%')).toEqual([
      { from: 0, to: 5 },
      { from: 10, to: 15 }
    ])
  })

  it('finds comments on separate lines', () => {
    expect(findInlineCommentSpans('%%a%%\n%%b%%')).toEqual([
      { from: 0, to: 5 },
      { from: 6, to: 11 }
    ])
  })

  it('keeps a single % inside the content', () => {
    expect(findInlineCommentSpans('%%a%b%%')).toEqual([{ from: 0, to: 7 }])
  })

  it('does not span a line ending', () => {
    expect(findInlineCommentSpans('%%x\ny%%')).toEqual([])
    expect(findInlineCommentSpans('%%x\n%%')).toEqual([])
  })

  it('treats CRLF as a line boundary', () => {
    expect(findInlineCommentSpans('%%x\r\n%%')).toEqual([])
    expect(findInlineCommentSpans('%%x\r%%')).toEqual([])
    expect(findInlineCommentSpans('%%a%%\r\n%%b%%')).toEqual([
      { from: 0, to: 5 },
      { from: 7, to: 12 }
    ])
  })

  it('clips to the [from, to] range: a span cut by either boundary is not reported', () => {
    const text = 'a %%x%% b' // the comment is [2, 7)
    expect(findInlineCommentSpans(text, { from: 2, to: 7 })).toEqual([{ from: 2, to: 7 }])
    // Cut by `to`: the closer is outside the range.
    expect(findInlineCommentSpans(text, { from: 0, to: 6 })).toEqual([])
    // Cut by `from`: the opener is outside the range.
    expect(findInlineCommentSpans(text, { from: 3, to: 9 })).toEqual([])
    // A range that starts after the opener but contains a later whole comment.
    expect(findInlineCommentSpans('%%a%% %%b%%', { from: 6, to: 11 })).toEqual([
      { from: 6, to: 11 }
    ])
    // Defaults are the whole text, and out-of-range bounds clamp.
    expect(findInlineCommentSpans(text)).toEqual([{ from: 2, to: 7 }])
    expect(findInlineCommentSpans(text, { from: -10, to: 100 })).toEqual([{ from: 2, to: 7 }])
  })

  it('is total on empty and inverted ranges', () => {
    expect(findInlineCommentSpans('')).toEqual([])
    expect(findInlineCommentSpans('%%x%%', { from: 10, to: 2 })).toEqual([])
    expect(findInlineCommentSpans('%%x%%', { from: 0, to: 0 })).toEqual([])
  })

  it('honours escapes by default: \\%%x%% is literal, \\\\%%x%% opens', () => {
    // `\%%x%%`: the escape consumes `\` + the first `%`, leaving a lone `%`
    // that cannot open.
    expect(findInlineCommentSpans('\\%%x%%')).toEqual([])
    // `\\%%x%%`: the first backslash escapes the second, so the `%%` that
    // follows is a real opener.
    expect(findInlineCommentSpans('\\\\%%x%%')).toEqual([{ from: 2, to: 7 }])
  })

  it('does not honour escapes when honorEscapes is false', () => {
    // With escapes off a backslash is an ordinary character, so the `%%`
    // after it opens — the outline's post-mdast case, where escapes are
    // already resolved and no backslash remains.
    expect(findInlineCommentSpans('\\%%x%%', { honorEscapes: false })).toEqual([{ from: 1, to: 6 }])
    expect(findInlineCommentSpans('\\\\%%x%%', { honorEscapes: false })).toEqual([
      { from: 2, to: 7 }
    ])
  })

  it('stays faithful on the run-length cases', () => {
    // `%%%%%a`: the opener's closing scan meets a run of three (content),
    // never closes, and the tail `%`s are preceded by `%` so none reopens.
    expect(findInlineCommentSpans('%%%%%a')).toEqual([])
    // `%%%x%%%`: the closing run is three long, so it never closes.
    expect(findInlineCommentSpans('%%%x%%%')).toEqual([])
    // `%%x%%%`: likewise, a closing run of three is content, not a closer.
    expect(findInlineCommentSpans('%%x%%%')).toEqual([])
    // `%%%%%%`: a run of six is content to the first candidate and its tail
    // cannot reopen (previous-guard), so it stays literal.
    expect(findInlineCommentSpans('%%%%%%')).toEqual([])
    // `100%% sure`: an opener with no closer on the line is literal.
    expect(findInlineCommentSpans('100%% sure')).toEqual([])
  })

  it('finds an empty comment inside a failed candidate: %%a %%%%b', () => {
    // The first candidate fails at end-of-line (its only later run is four
    // long, which is content to it), rewinds to literal `%%a `, and the run
    // of four then opens and closes an empty comment. This is the case the
    // linear scan's dead-line horizon must not lose.
    expect(findInlineCommentSpans('%%a %%%%b')).toEqual([{ from: 4, to: 8 }])
  })
})

describe('stripInlineComments', () => {
  it('removes comment spans and keeps everything else', () => {
    expect(stripInlineComments('a %%hidden%% b')).toBe('a  b')
    expect(stripInlineComments('%%a%% and %%b%%')).toBe(' and ')
    expect(stripInlineComments('no comments here')).toBe('no comments here')
    expect(stripInlineComments('%%x')).toBe('%%x')
  })

  it('honours escapes by default and ignores them when asked not to', () => {
    expect(stripInlineComments('\\%%x%%')).toBe('\\%%x%%')
    expect(stripInlineComments('\\%%x%%', { honorEscapes: false })).toBe('\\')
    expect(stripInlineComments('Q %%a%%', { honorEscapes: false })).toBe('Q ')
  })
})

describe('scanner/renderer agreement', () => {
  /**
   * For each source, the visible text is the source with the scanner's spans
   * removed — and that must be exactly what the renderer shows. This is the
   * test that keeps the textual scanner and the micromark tokenizer from
   * drifting apart.
   *
   * Normalization: the renderer normalizes CRLF/CR line endings to LF in
   * its text output, while the scanner preserves the source's line endings,
   * so both sides are compared after normalizing line endings to LF. No
   * other whitespace is collapsed: paragraph text preserves internal
   * spaces, which is part of what is being agreed on. Backslash escapes are
   * excluded from this loop (handled separately below) because the renderer
   * resolves them — its text drops the backslash — while the scanner
   * correctly leaves the source characters in place.
   */
  const cases = [
    'a %%hidden%% b',
    'a %%%% b',
    '%%%%',
    '%%%%a',
    '%%%%%a',
    '%%a%% and %%b%%',
    '%%a%b%%',
    '%%x',
    '%x%',
    '%%%x%%%',
    '%%x%%%',
    '%%%%%',
    '%%%%%%',
    '100%% sure',
    'x %%a%b%% y',
    '%%a %%%%b',
    '%%x\ny%%',
    'a %%x%%\nb %%y%%',
    '%%x\r\ny%%',
    'a %%x%%\r\nb %%y%%'
  ]

  function normalizeLineEndings(text: string): string {
    return text.replace(/\r\n?/g, '\n')
  }

  for (const source of cases) {
    it(`agrees on ${JSON.stringify(source)}`, () => {
      // M7a2: the loop now strips with `blockComments: true` because the
      // renderer claims line-start `%%` lines with the block form; the
      // inline-only strip would disagree on exactly those cases. Leading
      // whitespace is dropped from both sides: the renderer drops the
      // separator space after a closing block `%%` when it opens the
      // trailing paragraph (a silent `whitespace` token), while the scanner
      // preserves source whitespace.
      const visible = normalizeLineEndings(
        stripInlineComments(source, { blockComments: true })
      ).replace(/^\s+/, '')
      const rendered = normalizeLineEndings(
        parseFragment(renderMarkdown(source)).body.textContent ?? ''
      ).replace(/^\s+/, '')
      expect(rendered).toBe(visible)
    })
  }

  it('agrees on the escaped \\%%x%%: no span, and the renderer shows the literal', () => {
    // The generic loop above cannot hold here: the renderer also resolves
    // the escape, so its text is `%%x%%` while the source is `\%%x%%`. What
    // must agree is the comment decision — neither side treats it as a
    // comment.
    const source = '\\%%x%%'
    expect(findInlineCommentSpans(source)).toEqual([])
    expect(parseFragment(renderMarkdown(source)).body.textContent).toBe('%%x%%')
  })

  it('agrees on \\\\%%x%%: an escaped backslash, then a real comment', () => {
    // The scanner finds the comment after the escaped backslash; the
    // renderer resolves `\\` to a single literal backslash and swallows the
    // comment, leaving exactly that backslash.
    const source = '\\\\%%x%%'
    expect(findInlineCommentSpans(source)).toEqual([{ from: 2, to: 7 }])
    expect(parseFragment(renderMarkdown(source)).body.textContent).toBe('\\')
  })
})

describe('block spans (blockComments: true)', () => {
  const block = { blockComments: true } as const

  it('is off by default: a multi-line line-start %% is not a span', () => {
    expect(findInlineCommentSpans('%%\nhidden\n%% visible')).toEqual([])
    expect(stripInlineComments('%%\nhidden\n%% visible')).toBe('%%\nhidden\n%% visible')
  })

  it('finds a basic block span ending at the closing %%', () => {
    // '%%\n' (3) + 'hidden\n' (7) + '%%' -> to = 12; trailing text excluded.
    expect(findInlineCommentSpans('%%\nhidden\n%% visible', block)).toEqual([{ from: 0, to: 12 }])
    expect(stripInlineComments('%%\nhidden\n%% visible', block)).toBe(' visible')
  })

  it('closes on the opening line itself', () => {
    expect(findInlineCommentSpans('%%x%% tail', block)).toEqual([{ from: 0, to: 5 }])
    expect(stripInlineComments('%%x%% tail', block)).toBe(' tail')
  })

  it('runs to end of input when unclosed', () => {
    expect(findInlineCommentSpans('%%\nhidden', block)).toEqual([{ from: 0, to: 9 }])
    expect(stripInlineComments('%%\nhidden', block)).toBe('')
    expect(findInlineCommentSpans('%%x', block)).toEqual([{ from: 0, to: 3 }])
  })

  it('allows up to three leading spaces, reported from the %%', () => {
    expect(findInlineCommentSpans('  %%\nhidden\n%%', block)).toEqual([{ from: 2, to: 14 }])
    expect(findInlineCommentSpans('   %%x%% y', block)).toEqual([{ from: 3, to: 8 }])
  })

  it('does not open a block span with four leading spaces', () => {
    expect(findInlineCommentSpans('    %%\nhidden', block)).toEqual([])
  })

  it('does not treat a 4-space indented %% at a mid-line range start as a block comment', () => {
    // Range starts at the %% after four leading spaces: the look-back
    // over spaces must find the line start and count all four, so the
    // >3-space rule refuses the block form.
    const text = '    %%\nhidden\nvisible'
    expect(findInlineCommentSpans(text, { ...block, from: 4 })).toEqual([])
    // The same range start after two spaces *is* a block opener — the
    // look-back must not walk forwards past the opener.
    const indented = '  %%\nhidden\n%% visible'
    expect(findInlineCommentSpans(indented, { ...block, from: 2 })).toEqual([{ from: 2, to: 14 }])
  })

  it('does not open a block span mid-line', () => {
    expect(findInlineCommentSpans('a %%\nhidden', block)).toEqual([])
  })

  it('mixes inline and block spans on one pass', () => {
    const source = 'a %%x%%\n%%\nhidden\n%% b %%y%%'
    expect(findInlineCommentSpans(source, block)).toEqual([
      { from: 2, to: 7 },
      { from: 8, to: 20 },
      { from: 23, to: 28 }
    ])
    expect(stripInlineComments(source, block)).toBe('a \n b ')
  })

  it('closes at the next %% substring, not an exactly-two run', () => {
    // Mirrors the renderer's block scan: a run of three closes at its first
    // two and the third % is outside the span.
    expect(findInlineCommentSpans('%%\nhidden\n%%% tail', block)).toEqual([{ from: 0, to: 12 }])
    expect(stripInlineComments('%%\nhidden\n%%% tail', block)).toBe('% tail')
  })

  it('keeps a single % inside the block content', () => {
    expect(findInlineCommentSpans('%%\na%b\n%% visible', block)).toEqual([{ from: 0, to: 9 }])
  })
})

describe('scanner/renderer agreement (block form)', () => {
  /**
   * The block corpus: which words survive must match the renderer exactly.
   * Comparison is by word sequence, not raw text — the renderer reflows
   * paragraphs (its own `<p>` boundaries and inter-block newlines) while
   * the scanner preserves source whitespace, so layout whitespace is not
   * part of what is being agreed on here. The scanner's own whitespace
   * behaviour is pinned exactly in the block-spans describe above.
   */
  const cases = [
    '%%\nhidden\n%% visible',
    '%% hidden\nmore\n%%',
    '%%x%% tail',
    '%%x%%tail',
    '%%\nhidden forever',
    'a\n\n%%\nhidden\n\nmore\n%%\n\nb',
    '  %%\nhidden\n%%\nvisible',
    '%%x\ny%%',
    '%%\na%b\n%% visible',
    'before\n\n%%\nhidden\n%% visible\nafter'
  ]

  function words(text: string): string {
    return text.split(/\s+/).filter(Boolean).join(' ')
  }

  for (const source of cases) {
    it(`agrees on ${JSON.stringify(source)}`, () => {
      const visible = words(stripInlineComments(source, { blockComments: true }))
      const rendered = words(parseFragment(renderMarkdown(source)).body.textContent ?? '')
      expect(rendered).toBe(visible)
    })
  }
})

describe('linear-time scan', () => {
  it('handles a 200k pathological line in well under 100ms', () => {
    // `%%%a ` repeated: every `%%` opener fails only at end-of-line, so a
    // rescanning implementation is quadratic here (measured ≈5.5s for the
    // old per-consumer loops). The dead-line horizon makes it one pass.
    const text = '%%%a '.repeat(Math.ceil(200_000 / '%%%a '.length))
    expect(text.length).toBeGreaterThanOrEqual(200_000)
    const start = performance.now()
    const spans = findInlineCommentSpans(text)
    const elapsed = performance.now() - start
    expect(spans).toEqual([])
    expect(elapsed).toBeLessThan(100)
  })

  it('handles a 200k unclosed block opener in well under 100ms', () => {
    // One block scan to end of input: a single forward substring search,
    // never rescanned per line or per `%`.
    const text = `%%${'a'.repeat(200_000)}`
    const start = performance.now()
    const spans = findInlineCommentSpans(text, { blockComments: true })
    const elapsed = performance.now() - start
    expect(spans).toEqual([{ from: 0, to: text.length }])
    expect(elapsed).toBeLessThan(100)
  })

  it('handles many block-opener lines in well under 100ms', () => {
    const text = '%%a\n'.repeat(50_000)
    const start = performance.now()
    const spans = findInlineCommentSpans(text, { blockComments: true })
    const elapsed = performance.now() - start
    expect(spans.length).toBeGreaterThan(0)
    expect(elapsed).toBeLessThan(100)
  })
})
