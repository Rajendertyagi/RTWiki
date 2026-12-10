/**
 * Shared linear-time scanner for `%%comment%%` spans, inline and (opt-in)
 * block.
 *
 * One implementation for every textual consumer of the comment rule — the
 * editor decoration finder, the heading-outline strip and the server search
 * extractor — so the rule is defined once and cannot drift between them. The
 * renderer itself (`comment-inline-rule.ts`, micromark constructs) is
 * not shared code: it tokenizes, these consumers scan plain text. Agreement
 * between the scanner and the renderer is therefore enforced by tests feeding
 * identical inputs to both (`tests/inline-comments.test.ts`), not assumed.
 *
 * ## The rule mirrored
 *
 * Exactly `%%` opens, a closing run of exactly two `%` closes (a run of any
 * other length inside is content the scan continues past), the first close
 * wins, empty `%%%%` counts, an unmatched opener is literal text, and a
 * candidate never crosses a line ending (`\n` or `\r` fails it). An opener
 * immediately after another `%` is not attempted — the renderer's `previous`
 * guard — except right after a backslash escape pair, where that preceding
 * `%` was the escaped character.
 *
 * ## The block form (opt-in, `blockComments`)
 *
 * With `blockComments: true`, a line whose first non-space content (at most
 * three leading spaces) starts with `%%` opens a block span instead: it ends
 * at the next `%%` substring (inclusive) or at the end of the range, across
 * line endings, and text after the closing `%%` on that line is outside the
 * span. This mirrors the renderer's flow construct, including its substring
 * closing rule (a run of three closes at its first two) — which is why the
 * block scan is a plain substring search, not the inline run-length scan.
 * An unclosed block opener always opens (to the end of the range), unlike an
 * unmatched inline opener, which is literal. The option defaults to `false`
 * so existing inline-only callers keep their behaviour; the decoration
 * finder and the search extractor opt in, the heading outline does not
 * (heading text is single-line, so a block span cannot occur inside it).
 *
 * ## Why this scan is linear
 *
 * A naive scan rescans the rest of the line for every opener, which is
 * quadratic on a pathological line such as `%%%a ` repeated (each `%%` fails
 * only at end-of-line, after scanning everything after it). This scanner
 * keeps a per-line `deadUntil` horizon instead: when an opener's closing
 * scan reaches a line ending (or the end of the range) without an exact-two
 * run, every later opener on that line is known to fail too — the closing
 * scan just proved there is no maximal run of exactly two `%` left on the
 * line — so later openers fail immediately. The one exception is a run of
 * exactly four (`%%%%`): split as opener plus closer it is an empty comment,
 * which is how `%%a %%%%b` yields a literal `%%a`, an empty comment and `b`.
 * The horizon resets at each line ending. Every character is therefore
 * visited a bounded number of times: once by the main pass, and at most once
 * by a closing scan that either closes (and is jumped over) or fails the
 * line (and is never repeated).
 *
 * ## Escapes
 *
 * With `honorEscapes` (the default), a backslash followed by ASCII
 * punctuation outside a comment is an escape pair: both characters are
 * skipped and the following position may open despite a preceding `%`. That
 * keeps `\%%x%%` literal while `\\%%x%%` (an escaped backslash) still opens
 * a real comment. With `honorEscapes: false` a backslash is an ordinary
 * character — for text that has already been through a Markdown parser,
 * where escapes are resolved and no backslash remains to honour.
 *
 * This module is dependency-free by design: it is imported by both the web
 * and server bundles and must not pull either side's dependencies in.
 */

/** A comment span in string offsets: `from` at the opening `%%`, `to` just past the closing `%%`. */
export interface InlineCommentSpan {
  from: number
  to: number
}

/** Options for {@link findInlineCommentSpans}. */
export interface FindInlineCommentSpansOptions {
  /** Start of the range to scan, inclusive. Defaults to `0`. */
  from?: number
  /** End of the range to scan, exclusive. Defaults to the text length. */
  to?: number
  /**
   * Whether a backslash escape before an opener prevents it. Defaults to
   * `true`; pass `false` for already-parsed text (see the module doc).
   */
  honorEscapes?: boolean
  /**
   * Whether a line beginning with `%%` (after at most three spaces) opens a
   * multi-line block span ending at the next `%%` or the range end. Defaults
   * to `false` (inline spans only); see the module doc.
   */
  blockComments?: boolean
}

/** Options for {@link stripInlineComments}. */
export interface StripInlineCommentsOptions {
  /** Whether a backslash escape before an opener prevents it. Defaults to `true`. */
  honorEscapes?: boolean
  /** Whether line-start `%%` opens a multi-line block span. Defaults to `false`. */
  blockComments?: boolean
}

/**
 * Finds the `%%…%%` comment spans wholly inside `[from, to]`.
 *
 * Pure and total: out-of-range or inverted bounds yield no spans rather than
 * throwing, and an inline span cut by either boundary is not reported (and
 * not clipped), because a clipped half-span would hide text the renderer does
 * not treat as a comment. Scanning is confined to the range. The one
 * exception is a block span (with `blockComments`) whose closer lies beyond
 * `to`: a line-start `%%` opens a block comment in the renderer whether or
 * not its closer is in range, so the span is reported to the range end —
 * exactly the part a visible-range consumer should dim or strip.
 */
export function findInlineCommentSpans(
  text: string,
  options?: FindInlineCommentSpansOptions
): InlineCommentSpan[] {
  const honorEscapes = options?.honorEscapes ?? true
  const blockComments = options?.blockComments ?? false
  const start = Math.max(0, options?.from ?? 0)
  const end = Math.min(text.length, options?.to ?? text.length)
  const spans: InlineCommentSpan[] = []
  if (end <= start) return spans

  let i = start
  // True only at the position right after an escape pair, where the
  // renderer's `previous` guard lets a `%` be attempted despite a preceding
  // `%` (that `%` was the escaped character).
  let afterEscape = false
  // Per-line horizon: openers before this index are known to fail (see the
  // module doc). Reset at every line ending.
  let deadUntil = start
  // Block-form line-start state: true while only spaces have been seen on
  // the current line. Initialised from the character before the range (and
  // a short look-back over spaces) so a range starting mid-line does not
  // mistake its first characters for a line start.
  let atLineStart = start === 0 || text[start - 1] === '\n' || text[start - 1] === '\r'
  let spacesAtLineStart = 0
  if (!atLineStart) {
    let k = start
    while (k > 0 && text[k - 1] === ' ') k++
    if (k === 0 || text[k - 1] === '\n' || text[k - 1] === '\r') {
      atLineStart = true
      spacesAtLineStart = start - k
    }
  }
  while (i < end) {
    const ch = text[i]
    if (ch === '\n' || ch === '\r') {
      deadUntil = start
      afterEscape = false
      atLineStart = true
      spacesAtLineStart = 0
      i++
      continue
    }
    if (atLineStart && ch === ' ') {
      spacesAtLineStart++
      i++
      continue
    }
    if (
      blockComments &&
      atLineStart &&
      spacesAtLineStart <= 3 &&
      ch === '%' &&
      i + 1 < end &&
      text[i + 1] === '%'
    ) {
      // Block opener at i..i+1: single forward substring search for the
      // closing `%%`, across line endings. No closer in range means the
      // span runs to the range end (unclosed hides to EOF in the renderer;
      // for a visible-range slice that is exactly the part to dim/strip).
      let j = i + 2
      let closeEnd = end
      while (j + 1 < end) {
        if (text[j] === '%' && text[j + 1] === '%') {
          closeEnd = j + 2
          break
        }
        j++
      }
      spans.push({ from: i, to: closeEnd })
      i = closeEnd
      atLineStart = false
      spacesAtLineStart = 0
      deadUntil = start
      afterEscape = false
      continue
    }
    // Any other content ends the line-start state.
    atLineStart = false
    if (honorEscapes && ch === '\\' && i + 1 < end && isAsciiPunctuation(text[i + 1])) {
      // An escape outside a comment: the escaped character cannot open one.
      i += 2
      afterEscape = true
      continue
    }
    const canOpen = !(i > 0 && text[i - 1] === '%' && !afterEscape)
    afterEscape = false
    if (!canOpen || ch !== '%' || i + 1 >= end || text[i + 1] !== '%') {
      i++
      continue
    }

    if (i < deadUntil) {
      // This line already failed a closing scan, so no maximal run of
      // exactly two remains on it. The only opener that can still succeed
      // is a run of exactly four: its first two open and its last two close
      // an empty comment. Any other run length fails immediately.
      let k = i
      while (k < end && text[k] === '%') k++
      if (k - i === 4) {
        spans.push({ from: i, to: k })
        i = k
      } else {
        i++
      }
      continue
    }

    // Opener at i..i+1. Scan the content for a closing run of exactly two.
    let j = i + 2
    let closeEnd = -1
    let lineEnd = end
    while (j < end) {
      const c = text[j]
      if (c === '\n' || c === '\r') {
        lineEnd = j
        break
      }
      if (c === '%') {
        let k = j
        while (k < end && text[k] === '%') k++
        if (k - j === 2) {
          closeEnd = k
          break
        }
        // A mismatched run is content; the scan continues past it.
        j = k
        continue
      }
      j++
    }

    if (closeEnd !== -1) {
      spans.push({ from: i, to: closeEnd })
      i = closeEnd
    } else {
      // Unmatched on this line: record the horizon so no later opener on
      // the line rescans it, then rewind one character, as the renderer's
      // `nok` does, and re-read from there. The `%`s survive as text.
      deadUntil = lineEnd
      i++
    }
  }
  return spans
}

/**
 * Returns `text` with every inline `%%…%%` comment span removed.
 *
 * Built on {@link findInlineCommentSpans}, so it inherits its semantics and
 * its linear running time exactly.
 */
export function stripInlineComments(text: string, options?: StripInlineCommentsOptions): string {
  const spans = findInlineCommentSpans(text, {
    honorEscapes: options?.honorEscapes ?? true,
    blockComments: options?.blockComments ?? false
  })
  if (spans.length === 0) return text
  let out = ''
  let cursor = 0
  for (const span of spans) {
    out += text.slice(cursor, span.from)
    cursor = span.to
  }
  out += text.slice(cursor)
  return out
}

/** Whether a character is ASCII punctuation — the set a backslash can escape. */
function isAsciiPunctuation(ch: string): boolean {
  const code = ch.charCodeAt(0)
  return (
    (code >= 33 && code <= 47) ||
    (code >= 58 && code <= 64) ||
    (code >= 91 && code <= 96) ||
    (code >= 123 && code <= 126)
  )
}
