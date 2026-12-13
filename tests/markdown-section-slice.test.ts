import { describe, expect, it } from 'bun:test'
import { sliceMarkdownSection } from '../src/web/features/markdown/markdown-include.js'

/**
 * `sliceMarkdownSection` — cutting one heading-scoped section out of a
 * Markdown source for a `[[<uuid>#<slug>]]` include.
 *
 * The section starts at the first ATX heading carrying `{#<slug>}` and
 * ends before the next ATX heading of the same or a higher level. Fenced
 * code blocks are tracked line-by-line (backtick and tilde runs), so a
 * heading-like line inside a fence is neither the target nor a boundary,
 * and a fence inside the section is kept whole. These cases pin that
 * contract directly, without going through the renderer.
 */

const TWO_SECTIONS = [
  '# Title',
  'intro text',
  '',
  '## Alpha {#alpha}',
  'alpha body',
  '',
  '## Beta {#beta}',
  'beta body'
].join('\n')

describe('sliceMarkdownSection', () => {
  it('slices a basic section from its heading to the next same-level heading', () => {
    expect(sliceMarkdownSection(TWO_SECTIONS, 'alpha')).toBe('## Alpha {#alpha}\nalpha body\n')
  })

  it('slices the last section to end of input', () => {
    expect(sliceMarkdownSection(TWO_SECTIONS, 'beta')).toBe('## Beta {#beta}\nbeta body')
  })

  it('includes deeper subsections inside the section', () => {
    const source = [
      '## Alpha {#alpha}',
      'alpha body',
      '',
      '### Alpha detail',
      'detail body',
      '',
      '#### Deep detail',
      'deep body',
      '',
      '## Beta {#beta}',
      'beta body'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(
      [
        '## Alpha {#alpha}',
        'alpha body',
        '',
        '### Alpha detail',
        'detail body',
        '',
        '#### Deep detail',
        'deep body',
        ''
      ].join('\n')
    )
  })

  it('stops at a higher-level heading', () => {
    const source = ['### Deep {#deep}', 'deep body', '', '## Higher', 'higher body'].join('\n')
    expect(sliceMarkdownSection(source, 'deep')).toBe('### Deep {#deep}\ndeep body\n')
  })

  it('stops at a top-level heading after a nested target', () => {
    const source = ['## Sub {#sub}', 'sub body', '', '# Top', 'top body'].join('\n')
    expect(sliceMarkdownSection(source, 'sub')).toBe('## Sub {#sub}\nsub body\n')
  })

  it('returns null when no heading carries the slug', () => {
    expect(sliceMarkdownSection(TWO_SECTIONS, 'missing')).toBeNull()
    expect(sliceMarkdownSection('', 'alpha')).toBeNull()
    expect(sliceMarkdownSection('no headings here', 'alpha')).toBeNull()
  })

  it('does not match a slug that is only a prefix of the heading id', () => {
    expect(sliceMarkdownSection(TWO_SECTIONS, 'alph')).toBeNull()
    expect(sliceMarkdownSection(TWO_SECTIONS, 'alpha-1')).toBeNull()
  })

  it('ignores a heading-like line inside a backtick fence when searching for the target', () => {
    const source = [
      '```markdown',
      '## Fake {#alpha}',
      '```',
      '',
      '## Real {#alpha}',
      'real body'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe('## Real {#alpha}\nreal body')
  })

  it('returns null when the only matching heading is inside a fence', () => {
    const source = ['```', '## Fake {#alpha}', '```', '', 'plain text'].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBeNull()
  })

  it('keeps a fence inside the section whole, ignoring heading-like lines in it', () => {
    const source = [
      '## Alpha {#alpha}',
      'before fence',
      '',
      '```',
      '## Not a heading',
      '# Also not a heading',
      '```',
      '',
      'after fence',
      '',
      '## Beta {#beta}',
      'beta body'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(
      [
        '## Alpha {#alpha}',
        'before fence',
        '',
        '```',
        '## Not a heading',
        '# Also not a heading',
        '```',
        '',
        'after fence',
        ''
      ].join('\n')
    )
  })

  it('tracks tilde fences the same way', () => {
    const source = [
      '~~~',
      '## Fake {#alpha}',
      '~~~',
      '',
      '## Alpha {#alpha}',
      'alpha body',
      '',
      '~~~',
      '## Still fenced',
      '~~~',
      '',
      '## Beta {#beta}'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(
      ['## Alpha {#alpha}', 'alpha body', '', '~~~', '## Still fenced', '~~~', ''].join('\n')
    )
  })

  it('does not close a backtick fence on a tilde run (and vice versa)', () => {
    const source = [
      '## Alpha {#alpha}',
      '```',
      '~~~',
      '## Inside the backtick fence',
      '```',
      'after fence',
      '',
      '## Beta {#beta}'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(
      [
        '## Alpha {#alpha}',
        '```',
        '~~~',
        '## Inside the backtick fence',
        '```',
        'after fence',
        ''
      ].join('\n')
    )
  })

  it('does not close a fence on an interior fence run carrying an info string (regression)', () => {
    // Iceman audit repro: a closing fence must be a bare run (optional
    // trailing whitespace only). The interior ```js line is content, so
    // the fence stays open, ## C inside it is not a boundary, and the
    // slice runs through the real closer to the next real boundary.
    const source = [
      '## A {#a}',
      'before',
      '```',
      'code',
      '```js',
      '## C {#c}',
      'still inside',
      '```',
      'after fence',
      '## D {#d}',
      'd body'
    ].join('\n')
    const sliced = sliceMarkdownSection(source, 'a')
    expect(sliced).toBe(
      [
        '## A {#a}',
        'before',
        '```',
        'code',
        '```js',
        '## C {#c}',
        'still inside',
        '```',
        'after fence'
      ].join('\n')
    )
    expect(sliced).toContain('## C {#c}')
    expect(sliced).not.toContain('d body')
  })

  it('still closes a fence whose closing run has trailing spaces', () => {
    const source = [
      '## Alpha {#alpha}',
      '```',
      '## Inside fence',
      '```   ',
      'after fence',
      '',
      '## Beta {#beta}',
      'beta body'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(
      ['## Alpha {#alpha}', '```', '## Inside fence', '```   ', 'after fence', ''].join('\n')
    )
  })

  it('swallows to EOF when a fence is never closed', () => {
    // Conservative by design: headings inside an unclosed fence do not
    // stop the section, so the slice extends to end of input.
    const source = [
      '## Alpha {#alpha}',
      '```',
      '## Inside unclosed fence',
      '## Beta {#beta}',
      'beta body'
    ].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(source)
  })

  it('handles CRLF sources, joining the slice with LF', () => {
    const source = '## Alpha {#alpha}\r\nalpha body\r\n\r\n## Beta {#beta}\r\nbeta body'
    expect(sliceMarkdownSection(source, 'alpha')).toBe('## Alpha {#alpha}\nalpha body\n')
    expect(sliceMarkdownSection(source, 'beta')).toBe('## Beta {#beta}\nbeta body')
  })

  it('matches a slug containing regex characters literally', () => {
    const source = [
      '## Wildcard bait {#axb}',
      'bait body',
      '',
      '## Dotted {#a.b}',
      'dotted body',
      '',
      '## Plus {#a+b}',
      'plus body'
    ].join('\n')
    // `.` must not act as a wildcard: `a.b` names only the dotted heading.
    expect(sliceMarkdownSection(source, 'a.b')).toBe('## Dotted {#a.b}\ndotted body\n')
    expect(sliceMarkdownSection(source, 'a+b')).toBe('## Plus {#a+b}\nplus body')
  })

  it('takes the first match when two headings carry the same id', () => {
    const source = ['## First {#dup}', 'first body', '', '## Second {#dup}', 'second body'].join(
      '\n'
    )
    // The second heading is a same-level boundary, so the slice is the
    // first section only.
    expect(sliceMarkdownSection(source, 'dup')).toBe('## First {#dup}\nfirst body\n')
  })

  it('requires the {#slug} marker at the end of the heading line', () => {
    const source = ['## Alpha {#alpha} trailing', 'alpha body'].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBeNull()
  })

  it('does not treat seven hashes as a heading boundary', () => {
    const source = ['## Alpha {#alpha}', '####### not a heading', 'alpha body'].join('\n')
    expect(sliceMarkdownSection(source, 'alpha')).toBe(source)
  })
})
