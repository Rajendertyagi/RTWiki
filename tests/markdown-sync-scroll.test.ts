import { describe, expect, it } from 'bun:test'
import {
  ANCHOR_MAX_CODE_POINTS,
  anchorageRatio,
  buildAnchors,
  findAnchorForOffset,
  MIN_ANCHORAGE_RATIO,
  normalizeAnchor,
  type PreviewBlockInput
} from '../src/web/features/markdown/markdown-sync-scroll.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The pure sync-scroll anchors (plan F4, invariant 5).
 *
 * These helpers are the decidable core of the split Edit view's
 * sync-scroll: normalization, forward-search anchoring and the anchorage
 * floor. The browser spec (`markdown-split-sync.pwspec.ts`) covers the
 * wired path — a real caret moving a real preview — which jsdom cannot
 * decide (no layout, no `scrollIntoView` geometry).
 *
 * Elements are real jsdom elements from the shared harness, because an
 * anchor carries its preview element by identity and the workspace marks
 * and scrolls that exact node.
 */

const doc = sharedDom().window.document

function block(text: string): PreviewBlockInput {
  const element = doc.createElement('p')
  element.textContent = text
  return { element, text }
}

describe('normalizeAnchor', () => {
  it('trims surrounding whitespace', () => {
    expect(normalizeAnchor('  hello world  ')).toBe('hello world')
  })

  it('collapses internal whitespace runs to one space', () => {
    expect(normalizeAnchor('a \n\t  b   c\r\nd')).toBe('a b c d')
  })

  it('strips zero-width characters U+200B–U+200D and U+FEFF', () => {
    expect(normalizeAnchor('a\u200Bb\u200Cc\u200Dd\uFEFFe')).toBe('abcde')
    // A zero-width character between spaces must not leave a double space.
    expect(normalizeAnchor('a \u200B b')).toBe('a b')
  })

  it('takes the first 40 Unicode code points, not UTF-16 units', () => {
    // Each emoji is one code point but two UTF-16 units. Slicing by UTF-16
    // would keep 20 emoji (or split a pair); `Array.from` keeps 40 whole.
    const emojis = '\u{1F600}'.repeat(50)
    const result = normalizeAnchor(emojis)
    expect(Array.from(result)).toHaveLength(ANCHOR_MAX_CODE_POINTS)
    expect(result).toBe('\u{1F600}'.repeat(40))
    expect(result.length).toBe(80)
  })

  it('does not split a surrogate pair at the 40-code-point boundary', () => {
    const text = `${'a'.repeat(39)}\u{1F600}tail`
    const result = normalizeAnchor(text)
    expect(result).toBe(`${'a'.repeat(39)}\u{1F600}`)
    // 39 BMP chars + one astral char = 41 UTF-16 units, ending whole.
    expect(result.length).toBe(41)
  })

  it('returns an empty string for empty or whitespace-only text', () => {
    expect(normalizeAnchor('')).toBe('')
    expect(normalizeAnchor('  \n\t ')).toBe('')
    expect(normalizeAnchor('\u200B\uFEFF')).toBe('')
  })
})

describe('buildAnchors', () => {
  it('anchors blocks in forward order with increasing source offsets', () => {
    const blocks = [block('Alpha one'), block('Beta two'), block('Gamma three')]
    const source = '# Alpha one\n\nBeta two\n\nGamma three'
    const anchors = buildAnchors(blocks, source)
    expect(anchors).toHaveLength(3)
    expect(anchors.map((anchor) => anchor.element)).toEqual(
      blocks.map((candidate) => candidate.element)
    )
    expect(anchors[0]?.sourceOffset).toBe(source.indexOf('Alpha one'))
    expect(anchors[1]?.sourceOffset).toBe(source.indexOf('Beta two'))
    expect(anchors[2]?.sourceOffset).toBe(source.indexOf('Gamma three'))
    expect(anchors[0]?.sourceOffset).toBeLessThan(anchors[1]?.sourceOffset ?? 0)
    expect(anchors[1]?.sourceOffset).toBeLessThan(anchors[2]?.sourceOffset ?? 0)
  })

  it('a miss leaves the block unanchored and does not advance the search', () => {
    const blocks = [block('Missing text here'), block('Beta two')]
    const anchors = buildAnchors(blocks, 'Beta two only')
    expect(anchors).toHaveLength(1)
    expect(anchors[0]?.element).toBe(blocks[1]?.element)
    // Found at 0: the missed first block did not consume any source.
    expect(anchors[0]?.sourceOffset).toBe(0)
  })

  it('a miss in the middle does not advance the search for later blocks', () => {
    const blocks = [block('Alpha'), block('Not in source'), block('Beta')]
    const anchors = buildAnchors(blocks, 'Alpha Beta')
    expect(anchors.map((anchor) => anchor.anchor)).toEqual(['Alpha', 'Beta'])
    expect(anchors[1]?.sourceOffset).toBe('Alpha Beta'.indexOf('Beta'))
  })

  it('repeated identical snippets anchor to successive occurrences', () => {
    const blocks = [block('Same line'), block('Same line'), block('Same line')]
    const source = 'Same line\n\nSame line\n\nSame line'
    const anchors = buildAnchors(blocks, source)
    expect(anchors).toHaveLength(3)
    expect(anchors[0]?.sourceOffset).toBe(0)
    expect(anchors[1]?.sourceOffset).toBe(source.indexOf('Same line', 1))
    expect(anchors[2]?.sourceOffset).toBe(source.lastIndexOf('Same line'))
  })

  it('skips textless blocks without advancing the search', () => {
    const blocks = [block(''), block('   '), block('Alpha')]
    const anchors = buildAnchors(blocks, 'Alpha')
    expect(anchors).toHaveLength(1)
    expect(anchors[0]?.sourceOffset).toBe(0)
  })

  it('searches for the normalized anchor, not the raw block text', () => {
    const blocks = [block('  Alpha   beta\n gamma  ')]
    const anchors = buildAnchors(blocks, 'xx Alpha beta gamma yy')
    expect(anchors).toHaveLength(1)
    expect(anchors[0]?.anchor).toBe('Alpha beta gamma')
    expect(anchors[0]?.sourceOffset).toBe(3)
  })
})

describe('anchorageRatio', () => {
  it('is the fraction of text-bearing blocks that anchored', () => {
    const blocks = [block('Alpha'), block('Beta')]
    expect(anchorageRatio(blocks, buildAnchors(blocks, 'Alpha Beta'))).toBe(1)
    expect(anchorageRatio(blocks, buildAnchors(blocks, 'Alpha'))).toBe(0.5)
    expect(anchorageRatio(blocks, buildAnchors(blocks, 'Neither'))).toBe(0)
  })

  it('excludes textless blocks from both numerator and denominator', () => {
    const blocks = [block('Alpha'), block('Beta'), block(''), block('  \n ')]
    // One of two text-bearing blocks anchored; the two textless blocks must
    // not drag the ratio to 1/4.
    expect(anchorageRatio(blocks, buildAnchors(blocks, 'Alpha'))).toBe(0.5)
  })

  it('is 0 when there are no text-bearing blocks (nothing measured)', () => {
    const blocks = [block(''), block('   ')]
    expect(anchorageRatio(blocks, [])).toBe(0)
    expect(anchorageRatio(blocks, [])).toBeLessThan(MIN_ANCHORAGE_RATIO)
  })

  it('below half disables sync; exactly half does not', () => {
    const three = [block('Alpha'), block('Beta'), block('Gamma')]
    const oneOfThree = anchorageRatio(three, buildAnchors(three, 'Alpha'))
    expect(oneOfThree).toBeCloseTo(1 / 3)
    expect(oneOfThree).toBeLessThan(MIN_ANCHORAGE_RATIO)

    const two = [block('Alpha'), block('Beta')]
    const half = anchorageRatio(two, buildAnchors(two, 'Alpha'))
    expect(half).toBe(MIN_ANCHORAGE_RATIO)
    expect(half < MIN_ANCHORAGE_RATIO).toBe(false)
  })
})

describe('findAnchorForOffset', () => {
  const blocks = [block('Alpha one'), block('Beta two'), block('Gamma three')]
  const source = 'Alpha one\n\nBeta two\n\nGamma three'
  const anchors = buildAnchors(blocks, source)

  it('returns null before the first anchor', () => {
    expect(findAnchorForOffset(anchors, -1)).toBeNull()
    const shifted = buildAnchors([block('Beta two')], 'xx Beta two')
    expect(findAnchorForOffset(shifted, 0)).toBeNull()
  })

  it('returns the anchor at and after its offset, until the next one', () => {
    const betaOffset = anchors[1]?.sourceOffset ?? 0
    expect(findAnchorForOffset(anchors, betaOffset)?.anchor).toBe('Beta two')
    expect(findAnchorForOffset(anchors, betaOffset + 2)?.anchor).toBe('Beta two')
    expect(findAnchorForOffset(anchors, source.length)?.anchor).toBe('Gamma three')
  })
})
