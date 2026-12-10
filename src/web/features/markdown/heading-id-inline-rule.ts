import { codes } from 'micromark-util-symbol'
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
 * Augment types, as `micromark-extension-math`, `highlight-inline-rule.ts` and
 * `wiki-link-inline-rule.ts` do in their entry points.
 *
 * `effects.enter`/`exit` accept only keys of `TokenTypeMap`, so a construct
 * with its own token names must declare them here or it does not typecheck.
 * `CompileData` is augmented for the same reason: the serialiser below keeps
 * two pieces of per-heading state in the compiler's key-value store (the
 * store core micromark itself uses for `headingRank`), and `setData`/
 * `getData` accept only keys of that interface.
 */
declare module 'micromark-util-types' {
  interface TokenTypeMap {
    headingId: 'headingId'
    headingIdMarker: 'headingIdMarker'
    headingIdString: 'headingIdString'
  }

  interface CompileData {
    /** The `{#id}` captured for the ATX heading currently being compiled. */
    rtHeadingId?: string | undefined
    /** True between `atxHeading` enter and exit in the compiler. */
    rtInAtxHeading?: boolean | undefined
  }
}

/**
 * The id charset: letters, digits, underscore and hyphen, one or more.
 *
 * This is the whole validation rule, applied twice — once while tokenizing
 * (a character outside the set fails the candidate) and once while compiling
 * (the slice is re-matched before anything is interpolated into a tag). The
 * set contains no quote, space or angle bracket, which is what makes the id
 * safe to write into an attribute without escaping.
 */
const HEADING_ID_PATTERN = /^[A-Za-z0-9_-]+$/

/** The whole `{#id}` slice, for the compiler-side re-validation. */
const HEADING_ID_SLICE_PATTERN = /^\{#([A-Za-z0-9_-]+)\}$/

/**
 * Stable heading ids: `## Title {#my-id}` → `<h2 id="my-id">Title</h2>`, as a
 * hand-rolled micromark text construct plus its HTML serialiser.
 *
 * ## Why this is hand-rolled and the package is not used
 *
 * The fit check on `micromark-heading-id@2.0.0` (pinned source) found that it
 * is **syntax-only**: one text construct on `{` that tokenizes `{#id}` into
 * id/marker/string tokens, with no HTML serializer at all. Its intended
 * companion is an mdast transform, and RTWiki's pipeline is
 * micromark-compile (source → HTML string), so the package cannot emit an
 * `id` attribute here no matter how it is registered. The construct is
 * therefore ours, in this one file, following the precedent of
 * `math-inline-github-rule.ts`, `highlight-inline-rule.ts` and
 * `wiki-link-inline-rule.ts`: a self-contained text construct with a
 * documented state machine. No new dependency is added. The token names
 * (`headingId`, `headingIdMarker`, `headingIdString`) follow the package's,
 * because they are its public tokenisation contract.
 *
 * ## The rule implemented
 *
 * Exactly `{#`, an id matching {@link HEADING_ID_PATTERN}, then `}`, all on
 * one line, inside an ATX heading:
 *
 * | Source                              | Result                                       |
 * | ----------------------------------- | -------------------------------------------- |
 * | `## Title {#my-id}`                | `<h2 id="my-id">Title</h2>`                  |
 * | `## Title {#bad id}`               | literal (space is outside the id charset)    |
 * | `{#my-id}` in a paragraph          | literal                                      |
 * | `Title {#my-id}` + setext `===`    | literal (setext headings do not fire)        |
 * | `` `{#my-id}` ``, fenced `{#my-id}` | literal (code is never parsed as text)       |
 * | `\{#my-id}`                        | literal (the `{` is escaped)                 |
 *
 * The id may appear anywhere in the heading's inline text, though trailing
 * is the convention (`## Title {#my-id}`); if a heading carries two, the
 * last one wins, because a heading element has exactly one `id` attribute.
 * Two headings carrying the same id both emit it — there is deliberately no
 * de-duplication, so duplicate ids in the output are the author's doing and
 * stay visible rather than being silently renamed.
 *
 * One measured limitation, in the sanitiser rather than here: DOMPurify's
 * `SANITIZE_DOM` anti-clobbering check removes an `id` whose value is a
 * built-in property of `document` or of a form element. In a real browser
 * that includes values like `target` (`HTMLFormElement.target`), `action`
 * and `submit`, so `## Title {#target}` renders as a plain `<h2>` there —
 * the marker is still swallowed, only the attribute is dropped. jsdom does
 * not reproduce it (its form element lacks those IDL attributes), so the
 * unit tests cannot see it; `tests/browser/markdown-heading-link.pwspec.ts`
 * pins the browser behaviour.
 *
 * ## Why the ATX gate lives in the compiler, not the tokenizer
 *
 * The obvious design — the tokenizer walks `TokenizeContext.events` to
 * confirm an open `atxHeading` token, then stamps the id onto the
 * `atxHeadingSequence` token for the compiler to read — was measured and
 * does not work. Heading *text* is tokenized by a separate text tokenizer
 * (the `chunkText` token the ATX resolver splices in is subtokenized later,
 * by `micromark-util-subtokenize`), so inside this construct
 * `self.events` holds only text events (`data` and friends) — never
 * `atxHeading` or `atxHeadingSequence`. There is no reference from the text
 * context back to the flow events that own the heading token.
 *
 * So the gate moves to where the information actually is: the compiler sees
 * `atxHeading` enter/exit in order. The tokenizer therefore recognises the
 * `{#id}` shape anywhere in inline text, and the serialiser decides —
 * inside an ATX heading it swallows the construct and records the id;
 * anywhere else (paragraph, setext heading, emphasis in body text) it
 * writes the literal slice back out, encoded. The observable output is the
 * same as a tokenizer-side gate: `{#id}` outside an ATX heading is literal
 * text, byte for byte.
 *
 * ## Why the heading is buffered and core's sequence logic is replicated
 *
 * Core micromark emits the opening tag at the **exit** of
 * `atxHeadingSequence` (`micromark/lib/compile.js`, `onexitatxheadingsequence`):
 * if `headingRank` data is already set it returns (that is the closing
 * `##` of `## Title ##`); otherwise it stores the rank (the sequence
 * token's slice length), calls `lineEndingIfNeeded()`, and tags
 * `<h${rank}>`. The close tag is emitted at the exit of `atxHeading` from
 * the same `headingRank` data.
 *
 * By the time a `headingId` token compiles, that opening tag has long been
 * written — the sequence precedes the heading text — so the id cannot be
 * added to it after the fact. The serialiser therefore defers the opening
 * tag to the `atxHeading` exit:
 *
 * - `enter.atxHeading` buffers everything the heading compiles to, and
 *   marks the compile-data flag that the heading-id gate reads.
 * - `exit.atxHeadingSequence` replicates core's logic exactly — the
 *   already-set early return, the rank capture, the `lineEndingIfNeeded()`
 *   call — except that it emits no tag. (Inside the fresh heading buffer
 *   that call is a no-op: the buffer is empty, so there is no previous
 *   output to separate from. The real call happens at `atxHeading` exit,
 *   against the outer buffer, where it reproduces core's newline.)
 * - `exit.headingId` records the id in compile data (see the gate above).
 * - `exit.atxHeading` resumes the buffer, emits `lineEndingIfNeeded()`,
 *   then `<h${rank} id="…">` (or plain `<h${rank}>` with no id), the
 *   buffered inline HTML, and `</h${rank}>`, and clears the heading state —
 *   the same clearing core's `onexitatxheading` does for `headingRank`.
 *
 * One consequence needs handling: the space before a trailing `{#id}` is a
 * `data` token, and core's trailing-whitespace trim (`lineSuffix`) only
 * fires for a data token at the end of the text events — with a `headingId`
 * token after it, the space survives into the buffer (`Title `). When an id
 * was captured, the resumed inner HTML has its trailing spaces/tabs trimmed
 * before the opening tag is written, so `## Title {#my-id}` renders
 * `Title`, not `Title `. A heading with no id is never trimmed here: core
 * already dropped its trailing whitespace, so there is nothing to trim.
 *
 * A construct that fails at any point returns `nok`, which rewinds the
 * whole attempt: the `{` is re-read as ordinary text and nothing is lost.
 * The construct never consumes across a line ending — a line ending inside
 * a candidate fails it, for the same reason the math, highlight and
 * wiki-link rules treat a line ending as "nothing follows on this line".
 */
export function headingIdTextRule(): Construct {
  return {
    tokenize: tokenizeHeadingId,
    name: 'headingId'
  }

  /**
   * @this {TokenizeContext}
   * @type {Tokenizer}
   */
  function tokenizeHeadingId(
    this: TokenizeContext,
    effects: Effects,
    ok: State,
    nok: State
  ): State {
    /**
     * The candidate id, accumulated character by character.
     *
     * A character-at-a-time state machine cannot look ahead to the closing
     * `}`, so the id is collected as it is consumed and validated whole once
     * the closer has been read. Validation is deferred to the end rather
     * than checked incrementally because `nok` rewinds the entire attempt
     * either way — an early verdict would buy nothing. (The charset is
     * still enforced per character in {@link idState}, because a character
     * outside it proves the candidate can never validate.)
     */
    let id = ''

    /**
     * @type {State}
     *   Start of a candidate, at the `{`.
     */
    function start(code: Code): State | undefined {
      effects.enter('headingId')
      effects.enter('headingIdMarker')
      effects.consume(code)
      return marker
    }

    /**
     * @type {State}
     *   Just after the `{`. Only `#` can continue a heading id; anything
     *   else (`{foo}`, a trailing `{`) fails here and rewinds, leaving the
     *   `{` for ordinary text.
     */
    function marker(code: Code): State | undefined {
      if (code !== codes.numberSign) return nok(code)
      effects.consume(code)
      effects.exit('headingIdMarker')
      effects.enter('headingIdString')
      return idState
    }

    /**
     * @type {State}
     *   Inside the candidate id.
     *
     * The id ends at the first `}`. A character outside
     * {@link HEADING_ID_PATTERN}, a line ending, or end of input can never
     * become a valid id, so each fails the candidate immediately — `nok`
     * rewinds, and the text is re-read as ordinary content. An immediately
     * empty id (`{#}`) fails at the closer.
     */
    function idState(code: Code): State | undefined {
      if (code === codes.rightCurlyBrace) {
        if (id.length === 0) return nok(code)
        effects.exit('headingIdString')
        effects.enter('headingIdMarker')
        return close
      }
      if (code === codes.eof || isLineEnding(code) || !isHeadingIdCode(code)) {
        return nok(code)
      }
      effects.consume(code)
      id += String.fromCharCode(code)
      return idState
    }

    /**
     * @type {State}
     *   At the closing `}`. The run is consumed as it is read; the candidate
     *   is complete here, because the id was already validated whole in
     *   {@link idState} when the closer was seen.
     */
    function close(code: Code): State | undefined {
      effects.consume(code)
      effects.exit('headingIdMarker')
      effects.exit('headingId')
      return ok(code)
    }

    // The state machine begins here. Omitting this return is silent in a way
    // worth recording: micromark calls `tokenize(...)` and immediately
    // invokes the result, so a missing return makes the construct throw deep
    // inside `create-tokenizer` with a message about `construct.tokenize`
    // rather than about this file. (The math, highlight and wiki-link rules
    // record the same failure.)
    return start
  }
}

/** Whether a code is a letter, digit, underscore or hyphen — the id charset. */
function isHeadingIdCode(code: Code): boolean {
  if (code === null) return false
  return (
    (code >= codes.digit0 && code <= codes.digit9) ||
    (code >= codes.uppercaseA && code <= codes.uppercaseZ) ||
    (code >= codes.lowercaseA && code <= codes.lowercaseZ) ||
    code === codes.underscore ||
    code === codes.dash
  )
}

/** Whether a code ends a line. */
function isLineEnding(code: Code): boolean {
  return code === codes.carriageReturnLineFeed || code === codes.lineFeed
}

/**
 * Serialises `headingId` by swallowing it inside an ATX heading (recording
 * the id for the deferred opening tag) and writing it back as literal text
 * everywhere else, and defers the ATX opening tag to the `atxHeading` exit
 * so the id can be part of it. See the module doc for why both halves exist.
 *
 * ## Safety
 *
 * The id reaches an attribute only after two validations: the tokenizer
 * enforced the charset character by character, and this handler re-matches
 * the whole slice against {@link HEADING_ID_SLICE_PATTERN} before storing
 * it, then re-tests {@link HEADING_ID_PATTERN} before interpolating it into
 * the tag. The charset contains no quote or angle bracket, so the emitted
 * `id="…"` cannot break out of its attribute even if a future tokenizer
 * change let a malformed token through. The literal branch writes the slice
 * through `this.encode`, never raw, so a `{#id}` outside a heading stays
 * text. The opening/closing tags are fixed strings written with `this.tag`,
 * which also respects the compiler's image alt-text tag suppression.
 *
 * The buffered heading content is written back with `this.raw`: it is
 * already-compiled HTML (the same bytes core would have written directly),
 * so encoding it again would double-escape the heading's inline markup.
 */
export function headingIdHtml(): HtmlExtension {
  const onenterAtxHeading: Handle = function () {
    this.buffer()
    this.setData('rtInAtxHeading', true)
    this.setData('rtHeadingId', undefined)
  }

  const onexitAtxHeadingSequence: Handle = function (token) {
    // Core's `onexitatxheadingsequence`, replicated exactly — the early
    // return for a further sequence (`## Title ##`), the rank capture from
    // the sequence slice length, the `lineEndingIfNeeded()` call — except
    // that no tag is emitted here. The opening tag is deferred to the
    // `atxHeading` exit, the first point where a `headingId` token inside
    // the heading has been seen. Inside the fresh heading buffer the
    // `lineEndingIfNeeded()` call writes nothing (empty buffer, no previous
    // output); the effective call is the one at `atxHeading` exit.
    if (this.getData('headingRank')) {
      return
    }
    this.setData('headingRank', this.sliceSerialize(token).length)
    this.lineEndingIfNeeded()
  }

  const onenterHeadingId: Handle = function () {
    this.buffer()
  }

  const onexitHeadingId: Handle = function (token) {
    const literal = this.sliceSerialize(token)
    // Discard whatever the marker/string tokens compiled to (nothing — they
    // have no handlers — but the buffer keeps the swallow explicit and
    // robust if a future handler is added for them).
    this.resume()
    const match = HEADING_ID_SLICE_PATTERN.exec(literal)
    if (this.getData('rtInAtxHeading') && match) {
      this.setData('rtHeadingId', match[1])
      return
    }
    // Outside an ATX heading (paragraph, setext heading, …) the construct
    // is literal text: write the source slice back, encoded.
    this.raw(this.encode(literal))
  }

  const onexitAtxHeading: Handle = function () {
    const rank = this.getData('headingRank') ?? 1
    const id = this.getData('rtHeadingId')
    const validId = id !== undefined && HEADING_ID_PATTERN.test(id) ? id : undefined
    let inner = this.resume()
    if (validId !== undefined) {
      // The space before a trailing `{#id}` survived as a data token (see
      // the module doc); core's line-suffix trim never saw it. Trim it here,
      // and only here — a heading with no id keeps core's output untouched.
      inner = inner.replace(/[ \t]+$/, '')
    }
    this.lineEndingIfNeeded()
    this.tag(validId !== undefined ? `<h${rank} id="${validId}">` : `<h${rank}>`)
    this.raw(inner)
    this.tag(`</h${rank}>`)
    this.setData('headingRank', undefined)
    this.setData('rtHeadingId', undefined)
    this.setData('rtInAtxHeading', undefined)
  }

  return {
    enter: {
      atxHeading: onenterAtxHeading,
      headingId: onenterHeadingId
    },
    exit: {
      atxHeading: onexitAtxHeading,
      atxHeadingSequence: onexitAtxHeadingSequence,
      headingId: onexitHeadingId
    }
  }
}
