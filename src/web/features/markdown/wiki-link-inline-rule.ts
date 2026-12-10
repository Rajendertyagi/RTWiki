import { buildInternalLinkHref, isUuid } from '@rtwiki/shared/schemas/page-links'
import { codes, types } from 'micromark-util-symbol'
import type {
  Code,
  Construct,
  Effects,
  Handle,
  HtmlExtension,
  State,
  TokenizeContext
} from 'micromark-util-types'

/**
 * Augment types, as `micromark-extension-math` and `highlight-inline-rule.ts`
 * do in their entry points.
 *
 * `effects.enter`/`exit` accept only keys of `TokenTypeMap`, so a construct
 * with its own token names must declare them here or it does not typecheck.
 * This is the package's public serialisation contract, written down in the
 * one place the compiler's handler types read it from.
 */
declare module 'micromark-util-types' {
  interface TokenTypeMap {
    wikiLink: 'wikiLink'
    wikiLinkId: 'wikiLinkId'
    wikiLinkSequence: 'wikiLinkSequence'
  }
}

/**
 * The longest heading fragment a note link may carry after the `#`.
 *
 * The bound exists so a candidate scan stays bounded: a 65th fragment
 * character proves the candidate cannot validate, and failing there is the
 * same idea as the 36-character UUID bound in the tokenizer — `nok` rewinds
 * either way, so scanning to the end of the line would buy nothing.
 */
const MAX_FRAGMENT_LENGTH = 64

/**
 * The fragment charset: letters, digits, underscore and hyphen, one or more.
 *
 * This is the same charset a heading id accepts (`heading-id-inline-rule.ts`),
 * which is what makes the two halves compose: every id a heading can carry
 * is a fragment a note link can name. The set contains no quote, space or
 * `]`, which is what makes the fragment safe to append to an href.
 */
const FRAGMENT_PATTERN = /^[A-Za-z0-9_-]+$/

/**
 * Inline `[[page-id]]` note links, as a hand-rolled micromark text construct.
 *
 * ## Why this is hand-rolled and the package is not used
 *
 * The fit check on `micromark-extension-wiki-link@0.0.4` found that it targets
 * micromark ^2 and dates from 2021, so it cannot compose with the micromark
 * version this pipeline pins. The construct is therefore ours, in this one
 * file, following the precedent of `math-inline-github-rule.ts` and
 * `highlight-inline-rule.ts`: a self-contained text construct with a
 * documented state machine. No new dependency is added.
 *
 * ## The rule implemented
 *
 * Exactly `[[`, a canonical UUID, an optional `#fragment`, then `]]`, all on
 * one line. The fragment names a heading id (`{#my-id}` — see
 * `heading-id-inline-rule.ts`) on the target page:
 *
 * | Source                                  | Result                                   |
 * | --------------------------------------- | ---------------------------------------- |
 * | `[[<uuid>]]` (resolver knows the id)    | `<a href="#/page/<uuid>">Title</a>`      |
 * | `[[<uuid>]]` (resolver does not)        | `<span class="rtwiki-broken-link">[[<uuid>]]</span>` |
 * | `[[<uuid>#slug]]` (resolver knows)      | `<a href="#/page/<uuid>#slug">Title</a>` |
 * | `[[<uuid>#slug]]` (resolver does not)   | broken-link span, whole `[[<uuid>#slug]]` literal |
 * | `[[<uuid>#]]`, `[[<uuid>#bad slug]]`, `[[#slug]]` | literal text (empty/bad fragment, or no UUID) |
 * | `[[short]]`, `[[12345678]]`             | literal text (not a canonical UUID)      |
 * | `[[<uuid>]`, `[[`, `[[x`                | literal text (no complete `[[uuid]]`)    |
 * | `\[[<uuid>]]`                           | literal text (the first `[` is escaped)  |
 * | `` `[[<uuid>]]` ``, fenced `[[<uuid>]]` | literal (code is never parsed as text)   |
 *
 * "Resolver does not know the id" is one case covering both an id that never
 * existed and a deleted page: the resolver only knows living pages, so the
 * two are indistinguishable by design and render identically.
 *
 * ## `[` precedence against ordinary Markdown links
 *
 * `[` is the one key code in this composition that core micromark also
 * claims (`labelStartLink`, for `[text](url)`). Extension constructs are
 * spliced *before* the core constructs for a code (measured in
 * `micromark-util-combine-extensions`: new constructs are inserted at the
 * head of the existing list), so this construct is attempted first at every
 * `[`. That ordering is safe only because of the failure contract below:
 *
 * - `[text](url)` — the second character is not `[`, so the construct fails
 *   immediately and core link parsing handles the link unchanged.
 * - `[[a]](url)` — `a` is not a canonical UUID, so the construct fails and
 *   rewinds; core parsing then yields the ordinary link with text `[a]`.
 * - `[[<uuid>]](url)` — a complete `[[uuid]]` wins over the ordinary-link
 *   reading (`[<uuid>]` as link text). The wiki form is the more specific
 *   construct — double bracket, canonical UUID, double close — so it takes
 *   precedence, and `(url)` remains literal text.
 *
 * A construct that fails at any point returns `nok`, which rewinds the whole
 * attempt: the `[` characters are re-read by whatever construct handles them
 * next, no following content is swallowed, and nothing is lost. The
 * construct never consumes across a line ending — a line ending inside a
 * candidate fails it, for the same reason the math and highlight rules treat
 * a line ending as "nothing follows on this line".
 *
 * A `[` directly after another `[` does not open a wiki link, which is what
 * keeps `[[[<uuid>]]]` literal instead of becoming a literal `[` followed by
 * a wiki link starting at the second bracket. This cannot be the math and
 * highlight rules' `previous` guard, and the reason is measured:
 * `previous` is consulted only by micromark's `atBreak` to decide whether a
 * character is worth attempting constructs for, and core `labelStartLink`
 * has no `previous`, so `[` always breaks and the attempt machinery then
 * tries this construct regardless of its guard. The gate is therefore
 * enforced in the tokenizer's first state instead (see {@link start} inside
 * `tokenizeWikiLink`): a `[` whose predecessor is also `[` fails the
 * candidate immediately, unless that predecessor was a backslash escape —
 * `\[[<uuid>]]` reaches the tokenizer and still stays literal, because the
 * escape consumed the first `[` and the remaining single `[` is not followed
 * by another `[`.
 *
 * One known limitation, recorded rather than hidden: inside ordinary link
 * *text* (`[a [[<uuid>]] b](url)`) this construct still fires, because link
 * text is ordinary inline text — the same reason maths render inside link
 * text. The result nests one anchor inside another, which the sanitiser's
 * parser repairs by splitting the outer link (measured: the outer anchor
 * closes before the wiki anchor and the trailing text falls outside both).
 * Guarding against it would need label-stack awareness this small construct
 * deliberately does not carry.
 *
 * ## Attribution and licence
 *
 * The tokenizer structure — `start` → `sequenceOpen` → `id` → `sequenceClose`
 * → `afterClose`, and the `effects.enter`/`consume`/`exit` protocol — follows
 * this repository's own `math-inline-github-rule.ts` and
 * `highlight-inline-rule.ts`, which document the same shape for
 * `micromark-extension-math` and `micromark-extension-highlight-mark` (both
 * MIT, by Titus Wormer). No package code is copied: the wiki-link package was
 * rejected above, and the delimiter logic (exactly `[[`, canonical UUID,
 * exactly `]]`, one line) is ours.
 */
export function wikiLinkTextRule(): Construct {
  return {
    tokenize: tokenizeWikiLink,
    name: 'wikiLink'
  }

  /**
   * @this {TokenizeContext}
   * @type {Tokenizer}
   */
  function tokenizeWikiLink(this: TokenizeContext, effects: Effects, ok: State, nok: State): State {
    // The tokenizer context, captured because the state functions below are
    // invoked by micromark's main loop as plain functions — `this` inside
    // them is not the context. The first state needs it for the
    // preceding-bracket gate.
    const self = this
    /**
     * The candidate id, accumulated character by character.
     *
     * A character-at-a-time state machine cannot look ahead to the closing
     * `]]`, so the id is collected as it is consumed and validated whole by
     * {@link isUuid} once the closer has been read. Validation is deferred
     * to the end rather than checked incrementally because `nok` rewinds the
     * entire attempt either way — an early verdict would buy nothing.
     */
    let id = ''

    /**
     * The candidate fragment after `#`, and whether the scan is past it.
     *
     * Collected separately from the id for the same reason the id is
     * collected at all: a character-at-a-time state machine cannot look
     * ahead to the closing `]]`, so both halves are accumulated as they are
     * consumed and validated whole once the closer has been read. The `#`
     * itself belongs to neither accumulator — it is consumed into the
     * `wikiLinkId` token (so the token slice still reads `uuid#fragment`)
     * and only flips the phase.
     */
    let fragment = ''
    let inFragment = false

    /**
     * @type {State}
     *   Start of a candidate, at the first `[`.
     *
     * The preceding-bracket gate lives here, before any token is entered:
     * a `[` directly after another `[` does not open (see the module doc for
     * why `previous` cannot enforce this for `[`). The exception is a
     * backslash escape — `\[[<uuid>]]` passes the gate and then fails in
     * {@link sequenceOpen}, because the escape consumed the first `[` and
     * what remains is a single `[`. Failing here, before `enter`, means the
     * rewind has nothing to undo and core label parsing proceeds untouched.
     */
    function start(code: Code): State | undefined {
      if (
        self.previous === codes.leftSquareBracket &&
        self.events[self.events.length - 1][1].type !== types.characterEscape
      ) {
        return nok(code)
      }
      effects.enter('wikiLink')
      effects.enter('wikiLinkSequence')
      effects.consume(code)
      return sequenceOpen
    }

    /**
     * @type {State}
     *   Just after the first `[`. Only a second `[` can continue a wiki
     *   link; anything else (`[text](url)`, a trailing `[`) fails here and
     *   rewinds, leaving the `[` for core link parsing.
     */
    function sequenceOpen(code: Code): State | undefined {
      if (code !== codes.leftSquareBracket) return nok(code)
      effects.consume(code)
      effects.exit('wikiLinkSequence')
      effects.enter('wikiLinkId')
      return idState
    }

    /**
     * @type {State}
     *   Inside the candidate id, then inside its fragment.
     *
     * The id ends at the first `]` or at `#`, which flips the scan into the
     * fragment phase. A `[`, a line ending, end of input, or whitespace
     * inside the brackets can never become a canonical UUID, so each fails
     * the candidate immediately — `nok` rewinds, and the text is re-read as
     * ordinary content. The length bounds are the same idea: a canonical
     * UUID is 36 characters and a fragment is at most
     * {@link MAX_FRAGMENT_LENGTH}, so a character past either bound proves
     * the candidate cannot validate, and failing there bounds the scan
     * instead of consuming to the end of the line looking for a `]]` that
     * would only be rewound anyway.
     *
     * The `#` transition fails immediately when there is no UUID part yet
     * (`[[#slug]]`) or when a second `#` appears — `#` is outside the
     * fragment charset, so neither can ever validate. Whether the fragment
     * is non-empty (`[[<uuid>#]]`) is decided in {@link afterClose}, once
     * the closer has been read, like the UUID check itself.
     */
    function idState(code: Code): State | undefined {
      if (code === codes.rightSquareBracket) {
        effects.exit('wikiLinkId')
        effects.enter('wikiLinkSequence')
        return sequenceClose(code)
      }
      if (code === codes.numberSign) {
        if (inFragment || id.length === 0) return nok(code)
        inFragment = true
        effects.consume(code)
        return idState
      }
      if (inFragment) {
        if (
          code === codes.eof ||
          code === codes.leftSquareBracket ||
          isWhitespace(code) ||
          isLineEnding(code) ||
          !isFragmentCode(code) ||
          fragment.length >= MAX_FRAGMENT_LENGTH
        ) {
          return nok(code)
        }
        effects.consume(code)
        fragment += String.fromCharCode(code)
        return idState
      }
      if (
        code === codes.eof ||
        code === codes.leftSquareBracket ||
        isWhitespace(code) ||
        isLineEnding(code) ||
        id.length >= 36
      ) {
        return nok(code)
      }
      effects.consume(code)
      id += String.fromCharCode(code)
      return idState
    }

    /**
     * @type {State}
     *   At the first `]` of the closing pair. The run is consumed as it is
     *   read; whether the pair is complete is decided in {@link afterClose},
     *   once the second character is known — the math rule's deferral, for
     *   the same reason: leaving a `]` unconsumed would close
     *   `wikiLinkSequence` around nothing.
     */
    function sequenceClose(code: Code): State | undefined {
      effects.consume(code)
      return afterClose
    }

    /**
     * @type {State}
     *   The closing pair has ended. Exactly two `]` close the candidate —
     *   a single `]` (`[[<uuid>]`) is not a wiki link — the accumulated id
     *   must be a canonical UUID, and a fragment, when the `#` phase was
     *   entered, must be non-empty and within the charset and length bound
     *   (`[[<uuid>#]]` is not a wiki link). Any failure returns `nok`, which
     *   rewinds the whole candidate so core parsing re-reads it as ordinary
     *   text or as an ordinary link (`[[a]](url)`).
     */
    function afterClose(code: Code): State | undefined {
      if (code !== codes.rightSquareBracket) return nok(code)
      effects.consume(code)
      effects.exit('wikiLinkSequence')
      if (!isUuid(id)) return nok(code)
      if (
        inFragment &&
        (fragment.length === 0 ||
          fragment.length > MAX_FRAGMENT_LENGTH ||
          !FRAGMENT_PATTERN.test(fragment))
      ) {
        return nok(code)
      }
      effects.exit('wikiLink')
      return ok(code)
    }

    // The state machine begins here. Omitting this return is silent in a way
    // worth recording: micromark calls `tokenize(...)` and immediately
    // invokes the result, so a missing return makes the construct throw deep
    // inside `create-tokenizer` with a message about `construct.tokenize`
    // rather than about this file. (The math and highlight rules record the
    // same failure.)
    return start
  }
}

/** Whether a code is a letter, digit, underscore or hyphen — the fragment charset. */
function isFragmentCode(code: Code): boolean {
  if (code === null) return false
  return (
    (code >= codes.digit0 && code <= codes.digit9) ||
    (code >= codes.uppercaseA && code <= codes.uppercaseZ) ||
    (code >= codes.lowercaseA && code <= codes.lowercaseZ) ||
    code === codes.underscore ||
    code === codes.dash
  )
}

/** Whether a code is a space or a tab. */
function isWhitespace(code: Code): boolean {
  return code === codes.space || code === codes.horizontalTab
}

/** Whether a code ends a line. */
function isLineEnding(code: Code): boolean {
  return code === codes.carriageReturnLineFeed || code === codes.lineFeed
}

/**
 * Serialises `wikiLink` as an internal-link anchor, or as a broken-link span.
 *
 * The factory receives the title resolver because the title is not in the
 * source: `[[<uuid>]]` carries only the id, and the displayed text is the
 * target page's current title. The resolver returns `undefined` for every
 * id it does not know — an id that never existed and a deleted page are the
 * same case here, because the resolver only knows living pages.
 *
 * ## Safety: two facts, both load-bearing
 *
 * 1. **No user data reaches an attribute except a validated UUID and a
 *    validated fragment.** `buildInternalLinkHref` only concatenates
 *    (`#/page/` + id), so it is safe exactly when the id cannot contain a
 *    quote, a space, or a `]`. The tokenizer already validated the id with
 *    {@link isUuid} before emitting the token, and this handler validates
 *    again before concatenating — the href is built from a canonical UUID
 *    or not at all, even if a future tokenizer change let a non-UUID token
 *    through. The optional `#fragment` is appended the same way: split from
 *    the slice at the first `#`, re-matched against the fragment charset
 *    and length bound here, and only then concatenated — the charset
 *    contains no quote, so the fragment cannot break out of the attribute.
 * 2. **The title is text, never markup.** It is written through
 *    `this.encode` (the compiler's escaper) via `this.raw`, never
 *    interpolated unescaped into a tag string. A title may contain `[`,
 *    `]`, `==`, `<`, or quotes — it is emitted as encoded text and never
 *    re-parsed, so it stays literal inside the anchor. The element tags
 *    themselves are fixed strings written with `this.tag`, which also
 *    respects the compiler's image alt-text tag suppression: inside image
 *    alt text the anchor tags vanish and the title text remains, which is
 *    what alt text is for.
 *
 * The unresolved branch emits the literal source — `[[<id>]]`, or the whole
 * `[[<id>#slug]]` when a fragment was written — recovered from the token
 * slice, encoded the same way, inside the broken-link span, so the reader
 * sees exactly what was written and the id survives for repair.
 * The span carries no attribute derived from the document beyond its fixed
 * class.
 *
 * Only the `wikiLink` exit is handled. The inner `wikiLinkSequence` and
 * `wikiLinkId` tokens have no handlers, so the compiler writes nothing for
 * them — the whole construct is serialised here, once, from its slice and
 * the resolver. That is the highlight rule's shape with the roles swapped:
 * there the content slice *is* the output; here the slice supplies the id
 * and the resolver supplies the text.
 */
export function wikiLinkHtml(resolvePageTitle: (id: string) => string | undefined): HtmlExtension {
  const onexitWikiLink: Handle = function (token) {
    const literal = this.sliceSerialize(token)
    const inner = literal.slice(2, -2)
    // Split at the first `#`: everything before it is the page id, everything
    // after it is the heading fragment. A second `#` lands inside the
    // fragment half and fails the charset re-validation below, so the whole
    // candidate falls to the broken-link span rather than anchoring.
    const hashIndex = inner.indexOf('#')
    const id = hashIndex === -1 ? inner : inner.slice(0, hashIndex)
    const fragment = hashIndex === -1 ? '' : inner.slice(hashIndex + 1)
    const validFragment =
      hashIndex === -1 ||
      (fragment.length <= MAX_FRAGMENT_LENGTH && FRAGMENT_PATTERN.test(fragment))
    const title = isUuid(id) && validFragment ? resolvePageTitle(id) : undefined
    if (title !== undefined) {
      const href = buildInternalLinkHref(id) + (fragment ? `#${fragment}` : '')
      this.tag(`<a href="${href}">`)
      this.raw(this.encode(title))
      this.tag('</a>')
      return
    }
    this.tag('<span class="rtwiki-broken-link">')
    this.raw(this.encode(literal))
    this.tag('</span>')
  }

  return {
    exit: {
      wikiLink: onexitWikiLink
    }
  }
}
