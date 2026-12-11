import { describe, expect, it } from 'bun:test'
import {
  extractIncludeTarget,
  extractIncludeTargetId
} from '../src/web/features/markdown/markdown-include.js'

/**
 * `extractIncludeTargetId` — recovering the `:::include` target id from the
 * compiled directive body.
 *
 * `directiveHtml` handlers receive only compiled HTML, never the source
 * slice, so the include handler accepts a body only when it is exactly one
 * wiki-link output. These cases pin the two measured shapes (resolved
 * anchor, broken-link span, each with and without a `#fragment`) and the
 * rejections around them: extra text, two links, a non-UUID, and empty or
 * whitespace-only bodies must all return `null` so the handler falls back
 * to rendering the body visibly instead of swallowing it.
 */

const KNOWN_ID = '123e4567-e89b-12d3-a456-426614174000'
const OTHER_ID = '550e8400-e29b-41d4-a716-446655440000'

describe('extractIncludeTargetId', () => {
  it('extracts the id from a resolved anchor', () => {
    expect(extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}">Known Title</a></p>`)).toBe(
      KNOWN_ID
    )
  })

  it('extracts the id from a resolved anchor carrying a fragment, ignoring the fragment', () => {
    expect(
      extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}#section-1">Known Title</a></p>`)
    ).toBe(KNOWN_ID)
  })

  it('extracts the id from a broken-link span', () => {
    expect(
      extractIncludeTargetId(`<p><span class="rtwiki-broken-link">[[${KNOWN_ID}]]</span></p>`)
    ).toBe(KNOWN_ID)
  })

  it('extracts the id from a broken-link span carrying a fragment, ignoring the fragment', () => {
    expect(
      extractIncludeTargetId(
        `<p><span class="rtwiki-broken-link">[[${KNOWN_ID}#section-1]]</span></p>`
      )
    ).toBe(KNOWN_ID)
  })

  it('trims surrounding whitespace and the trailing newline the compiler leaves', () => {
    // Measured: `directive.content` ends with `</p>\n`. Leading blank lines
    // are trimmed the same way.
    expect(extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}">T</a></p>\n`)).toBe(KNOWN_ID)
    expect(extractIncludeTargetId(`\n  <p><a href="#/page/${KNOWN_ID}">T</a></p>\n\n`)).toBe(
      KNOWN_ID
    )
    expect(
      extractIncludeTargetId(`<p><span class="rtwiki-broken-link">[[${KNOWN_ID}]]</span></p>\n`)
    ).toBe(KNOWN_ID)
  })

  it('preserves an uppercase canonical UUID', () => {
    const upper = KNOWN_ID.toUpperCase()
    expect(extractIncludeTargetId(`<p><a href="#/page/${upper}">T</a></p>`)).toBe(upper)
  })

  it('rejects a body with extra text beside the link', () => {
    expect(
      extractIncludeTargetId(`<p>hello <a href="#/page/${KNOWN_ID}">Known Title</a></p>`)
    ).toBeNull()
    expect(
      extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}">Known Title</a> trailing</p>`)
    ).toBeNull()
  })

  it('rejects a body holding two links', () => {
    expect(
      extractIncludeTargetId(
        `<p><a href="#/page/${KNOWN_ID}">One</a> <a href="#/page/${OTHER_ID}">Two</a></p>`
      )
    ).toBeNull()
  })

  it('rejects a non-UUID id in either shape', () => {
    expect(extractIncludeTargetId(`<p><a href="#/page/short">Short</a></p>`)).toBeNull()
    expect(
      extractIncludeTargetId(`<p><span class="rtwiki-broken-link">[[short]]</span></p>`)
    ).toBeNull()
    expect(extractIncludeTargetId(`<p><a href="#/page/12345678">Eight</a></p>`)).toBeNull()
  })

  it('rejects an anchor carrying an extra attribute', () => {
    // The wiki-link serialiser emits exactly one attribute (`href`); anything
    // more is not the measured shape and must not be treated as an include.
    expect(
      extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}" title="x">Known Title</a></p>`)
    ).toBeNull()
  })

  it('rejects empty and whitespace-only bodies', () => {
    expect(extractIncludeTargetId('')).toBeNull()
    expect(extractIncludeTargetId('  \n\n  ')).toBeNull()
  })

  it('rejects plain paragraphs and multiple paragraphs', () => {
    expect(extractIncludeTargetId('<p>hello</p>')).toBeNull()
    expect(
      extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}">T</a></p><p>more</p>`)
    ).toBeNull()
  })
})

describe('extractIncludeTarget', () => {
  /**
   * The fragment-aware extractor behind heading-scoped includes: the id
   * and the `#slug` fragment are both recovered and both validated. A
   * fragment outside the heading-id charset (`[A-Za-z0-9_-]+`) rejects the
   * whole target, so the handler falls back visibly instead of slicing on
   * a slug no heading can carry.
   */

  it('returns the id with no fragment for a whole-page resolved anchor', () => {
    const target = extractIncludeTarget(`<p><a href="#/page/${KNOWN_ID}">Known Title</a></p>`)
    expect(target?.id).toBe(KNOWN_ID)
    expect(target?.fragment).toBeUndefined()
  })

  it('returns id and fragment for a resolved anchor carrying a fragment', () => {
    expect(
      extractIncludeTarget(`<p><a href="#/page/${KNOWN_ID}#section-1">Known Title</a></p>`)
    ).toEqual({ id: KNOWN_ID, fragment: 'section-1' })
  })

  it('returns id and fragment for a broken-link span carrying a fragment', () => {
    expect(
      extractIncludeTarget(
        `<p><span class="rtwiki-broken-link">[[${KNOWN_ID}#my_section-2]]</span></p>`
      )
    ).toEqual({ id: KNOWN_ID, fragment: 'my_section-2' })
  })

  it('returns the id with no fragment for a broken-link span without one', () => {
    const target = extractIncludeTarget(
      `<p><span class="rtwiki-broken-link">[[${KNOWN_ID}]]</span></p>`
    )
    expect(target?.id).toBe(KNOWN_ID)
    expect(target?.fragment).toBeUndefined()
  })

  it.each([
    ['a space', `#bad slug`],
    ['a dot', '#bad.slug'],
    ['a slash', '#bad/slug'],
    ['an empty fragment', '#'],
    ['a second hash', '#a#b']
  ])('rejects a resolved anchor whose fragment contains %s', (_label, fragment) => {
    expect(
      extractIncludeTarget(`<p><a href="#/page/${KNOWN_ID}${fragment}">Known Title</a></p>`)
    ).toBeNull()
  })

  it.each([
    ['a space', '#bad slug'],
    ['a dot', '#bad.slug'],
    ['an empty fragment', '#']
  ])('rejects a broken-link span whose fragment contains %s', (_label, fragment) => {
    expect(
      extractIncludeTarget(
        `<p><span class="rtwiki-broken-link">[[${KNOWN_ID}${fragment}]]</span></p>`
      )
    ).toBeNull()
  })

  it('rejects a fragment on a non-UUID id in either shape', () => {
    expect(extractIncludeTarget(`<p><a href="#/page/short#section-1">Short</a></p>`)).toBeNull()
    expect(
      extractIncludeTarget(`<p><span class="rtwiki-broken-link">[[short#section-1]]</span></p>`)
    ).toBeNull()
  })

  it('keeps extractIncludeTargetId as a wrapper returning only the id', () => {
    expect(
      extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}#section-1">Known Title</a></p>`)
    ).toBe(KNOWN_ID)
    expect(
      extractIncludeTargetId(`<p><a href="#/page/${KNOWN_ID}#bad slug">Known Title</a></p>`)
    ).toBeNull()
  })
})
