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
 * Augment types, as `micromark-extension-math` does in its entry point.
 *
 * `effects.enter`/`exit` accept only keys of `TokenTypeMap`, so a construct
 * with its own token names must declare them here or it does not typecheck.
 * This is the package's public serialisation contract, written down in the
 * one place the compiler's handler types read it from.
 */
declare module 'micromark-util-types' {
  interface TokenTypeMap {
    highlight: 'highlight'
    highlightSequence: 'highlightSequence'
    highlightText: 'highlightText'
  }
}

/**
 * Inline `==highlight==`, as a hand-rolled micromark text construct.
 *
 * ## Why this is hand-rolled and the package is not used
 *
 * The fit check on `micromark-extension-highlight-mark@1.2.0` (pinned source,
 * `lib/index.js` and `package.json`) found that its **runtime** entry imports
 * `uvu/assert` — a test framework — plus six dependencies
 * (`micromark-util-chunked`, `-classify-character`, `-resolve-all`, `-symbol`,
 * `-types`, `uvu`). Adding it would put a test framework in the client bundle
 * for a construct that is one delimiter pair. So the construct is ours, in this
 * one file, following the precedent of `math-inline-github-rule.ts`: a
 * self-contained text construct with a documented state machine. No new
 * dependency is added.
 *
 * ## The rule implemented
 *
 * Exactly two `=` open and exactly two `=` close, with non-whitespace content
 * between them on one line:
 *
 * | Source        | Result                                  |
 * | ------------- | --------------------------------------- |
 * | `==x==`       | `<mark>x</mark>`                       |
 * | `===x===`     | literal (a run of three is not a pair)  |
 * | `== x==`      | literal (opener followed by whitespace) |
 * | `==x ==`      | literal (closer preceded by whitespace) |
 * | `\==x==`      | literal (the first `=` is escaped)      |
 * | `==x`         | literal (no closer)                     |
 *
 * A construct that never finds a valid closer fails with `nok`, which rewinds
 * the whole attempt, so the `=` characters are re-read as ordinary text and
 * nothing is lost. The construct never consumes across a line ending: a line
 * ending inside a candidate fails it, for the same reason the math rule treats
 * a line ending after `$` as "nothing follows on this line".
 *
 * ## What was kept from the package, and what was not
 *
 * The token names (`highlight`, `highlightSequence`, `highlightText`) are the
 * package's, because they are its public serialisation contract and
 * {@link highlightHtml} below matches on them. The `previous` guard is carried
 * over from the package (and from the math rule, which carried it from
 * `micromark-extension-math`): a `=` directly after another `=` does not open,
 * which is what keeps `===x===` literal instead of becoming `=` plus a
 * highlight starting at the second `=`. A `=` after a backslash escape *does*
 * pass the guard, as in the package; `\==x==` still stays literal because the
 * remaining single `=` is a run of one, and a run of one is not an opener.
 *
 * The package's `resolveAll` pairing is **not** reproduced. It tokenizes each
 * `==` run separately and pairs openers with closers across the whole span
 * afterwards, resolving the content between them through `insideSpan` — which
 * is why the package parses inline markup inside a highlight. This construct
 * resolves its candidate within a single invocation, like the math rule, so
 * the content is `highlightText` data: `==**x**==` renders the asterisks as
 * literal text inside the `<mark>`. That is a deliberate simplification, the
 * same one the math rule makes for TeX, and it is recorded here rather than
 * discovered later.
 *
 * ## Attribution and licence
 *
 * The token names and the overall construct shape follow
 * **`micromark-extension-highlight-mark`**, which is MIT-licensed, by
 * Titus Wormer (<https://github.com/micromark/micromark-extension-highlight-mark>).
 * The tokenizer structure — `start` → `sequenceOpen` → `between` → `data` →
 * `sequenceClose` → `afterClose`, and the `effects.enter`/`consume`/`exit`
 * protocol, including re-typing a mismatched closing run as data so the scan
 * can continue past it — follows this repository's own
 * `math-inline-github-rule.ts`, which documents the same shape for
 * `micromark-extension-math` (also MIT). The delimiter *logic* (exactly two,
 * adjacency to non-whitespace, one line) is ours.
 */
export function highlightTextRule(): Construct {
  return {
    tokenize: tokenizeHighlightText,
    previous,
    name: 'highlight'
  }

  /**
   * @this {TokenizeContext}
   * @type {Tokenizer}
   */
  function tokenizeHighlightText(effects: Effects, ok: State, nok: State): State {
    /**
     * True while the most recent non-marker character was whitespace.
     *
     * A closer preceded by whitespace is not a closer (`==x ==` is literal), and
     * a character-at-a-time state machine cannot look backwards, so adjacency is
     * tracked as it is consumed — the math rule's technique, for the same reason.
     */
    let precededByWhitespace = false

    /**
     * How many `=` opened the candidate, and how many the closing run has.
     *
     * Runs are counted whole rather than assumed to be two, because the verdict
     * differs by length: a run of one or of three-plus is not a delimiter at
     * all. Counting the opener run whole is also what makes `====` literal
     * instead of an empty highlight.
     */
    let sizeOpen = 0
    let size = 0

    /**
     * The token being read as the closing run, so a run-size mismatch can re-type
     * it as data and keep scanning — the math rule's approach, and the only way
     * a mismatched run does not discard the text before it. This is what keeps
     * `==a=b==` a highlight of `a=b` instead of a failed candidate.
     */
    let closingToken: { type: string } | undefined

    /**
     * @type {State}
     *   Start of a candidate, at the first `=`.
     */
    function start(code: Code): State | undefined {
      effects.enter('highlight')
      effects.enter('highlightSequence')
      effects.consume(code)
      sizeOpen = 1
      return sequenceOpen
    }

    /**
     * @type {State}
     *   Just after the opening run. The run must be exactly two, and the next
     *   character must exist, not be whitespace, and not be a line ending.
     */
    function sequenceOpen(code: Code): State | undefined {
      if (code === codes.equalsTo) {
        effects.consume(code)
        sizeOpen++
        return sequenceOpen
      }
      if (isWhitespaceOrEnd(code)) {
        // `== x==` and a bare trailing `==` are not a highlight. `nok` rewinds,
        // so the `=` characters are re-read as ordinary text.
        return nok(code)
      }
      if (sizeOpen !== 2) {
        // A single `=` (`a = b`, or the unescaped half of `\==x==`) and a run of
        // three or more (`===x===`) are not openers. The `previous` guard stops
        // the later `=` characters of a long run from opening instead.
        return nok(code)
      }
      effects.exit('highlightSequence')
      return between(code)
    }

    /**
     * @type {State}
     *   Inside the candidate, between runs of data.
     */
    function between(code: Code): State | undefined {
      if (code === codes.eof || isLineEnding(code)) {
        // No closer on this line. Failing here rewinds the whole candidate, so
        // an unmatched `==x` stays literal and no text is lost.
        return nok(code)
      }

      if (code === codes.equalsTo) {
        if (precededByWhitespace) {
          // `==x ==`: this run is preceded by whitespace, so it is data, not a
          // closer. The scan continues, and with no other candidate the
          // construct fails at the end of the line — which is what makes the
          // sentence literal. The flag stays set, so the second `=` of the run
          // is data too.
          effects.enter('highlightText')
          effects.consume(code)
          effects.exit('highlightText')
          return between
        }
        closingToken = effects.enter('highlightSequence')
        size = 0
        return sequenceClose
      }

      if (isWhitespace(code)) {
        // Whitespace inside the content is `highlightText`, not a `space`
        // token. The compiler writes only tokens that have a handler, it has
        // no default handler for `space`, and a global `space` handler in
        // {@link highlightHtml} would fire for every space token in the
        // document. As `highlightText` it is written by that token's own exit
        // handler, and `==hello world==` keeps its space.
        effects.enter('highlightText')
        effects.consume(code)
        effects.exit('highlightText')
        precededByWhitespace = true
        return between
      }

      effects.enter('highlightText')
      return data(code)
    }

    /**
     * @type {State}
     *   Inside a run of content characters.
     */
    function data(code: Code): State | undefined {
      if (
        code === codes.eof ||
        isWhitespace(code) ||
        code === codes.equalsTo ||
        isLineEnding(code)
      ) {
        effects.exit('highlightText')
        return between(code)
      }
      effects.consume(code)
      precededByWhitespace = false
      return data
    }

    /**
     * @type {State}
     *   At a `=` in the closing run. The run is consumed as it is read; whether
     *   it is a valid closer is decided in {@link afterClose}, once the run has
     *   ended — the math rule's deferral, for the same reason: leaving a `=`
     *   unconsumed would close `highlightSequence` around nothing.
     */
    function sequenceClose(code: Code): State | undefined {
      effects.consume(code)
      size++
      return afterClose
    }

    /**
     * @type {State}
     *   The closing run has ended. A run of a different length than the opening
     *   one is not a closer: it is re-typed as data and the scan continues, so
     *   `==a===b==` highlights `a===b` and nothing before the run is lost.
     */
    function afterClose(code: Code): State | undefined {
      if (code === codes.equalsTo) {
        effects.consume(code)
        size++
        return afterClose
      }

      if (size !== sizeOpen) {
        if (closingToken) closingToken.type = 'highlightText'
        effects.exit('highlightText')
        return between(code)
      }

      effects.exit('highlightSequence')
      effects.exit('highlight')
      return ok(code)
    }

    // The state machine begins here. Omitting this return is silent in a way
    // worth recording: micromark calls `tokenize(...)` and immediately invokes
    // the result, so a missing return makes the construct throw deep inside
    // `create-tokenizer` with a message about `construct.tokenize` rather than
    // about this file. (The math rule records the same failure.)
    return start
  }
}

/**
 * Carried over from `micromark-extension-highlight-mark`, unchanged — the same
 * guard the math rule carries from `micromark-extension-math`.
 *
 * A `=` directly after another `=` does not open a highlight, which is what
 * keeps the second and third `=` of `===x===` from opening one after the first
 * attempt fails. A `=` directly after a backslash escape *does* pass the
 * guard, so `\===x==` is a literal `=` followed by a highlight; `\==x==` still
 * stays literal, because what remains is a run of one.
 *
 * @this {TokenizeContext}
 */
function previous(this: TokenizeContext, code: Code): boolean {
  return (
    code !== codes.equalsTo || this.events[this.events.length - 1][1].type === types.characterEscape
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
 * Whether a code ends the run, for the purpose of "must be followed by
 * something". Line endings count, as in the math rule: a `==` immediately
 * before a line break has nothing after it on that line.
 */
function isWhitespaceOrEnd(code: Code): boolean {
  return code === codes.eof || isWhitespace(code) || isLineEnding(code)
}

/**
 * Serialises `highlight` as `<mark>…</mark>`.
 *
 * The tags are fixed strings written with `this.tag`: no value from the
 * document is interpolated into them, so there is nothing here for a document
 * to inject through. `this.tag` (rather than `this.raw`) also respects the
 * compiler's image alt-text tag suppression, so a highlight inside image alt
 * text contributes its text and no element.
 *
 * `highlightText` needs its own exit handler, and this is the one place the
 * shape differs from the package's `highlightMarkHtml`, which handles only
 * `highlight`. The package's `highlightText` wraps already-resolved inner
 * events whose text tokens are `data`, which the compiler writes by default.
 * This construct's `highlightText` tokens hold the content slices themselves,
 * and micromark's compiler writes **only** tokens that have a handler — so
 * without this handler the content would be dropped and every highlight would
 * render empty. The handler is the compiler's own `onexitdata` for `data`
 * tokens, applied to this token type: the slice is written through
 * `this.encode`, never raw, so content characters such as `<` stay text.
 */
const onenterHighlight: Handle = function () {
  this.tag('<mark>')
}

const onexitHighlight: Handle = function () {
  this.tag('</mark>')
}

const onexitHighlightText: Handle = function (token) {
  this.raw(this.encode(this.sliceSerialize(token)))
}

export function highlightHtml(): HtmlExtension {
  return {
    enter: {
      highlight: onenterHighlight
    },
    exit: {
      highlight: onexitHighlight,
      highlightText: onexitHighlightText
    }
  }
}
