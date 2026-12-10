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
 * Augment types, as `micromark-extension-math`, `highlight-inline-rule.ts` and
 * `wiki-link-inline-rule.ts` do in their entry points.
 *
 * `effects.enter`/`exit` accept only keys of `TokenTypeMap`, so a construct
 * with its own token names must declare them here or it does not typecheck.
 * This is the package's public serialisation contract, written down in the
 * one place the compiler's handler types read it from.
 */
declare module 'micromark-util-types' {
  interface TokenTypeMap {
    comment: 'comment'
    commentSequence: 'commentSequence'
    commentText: 'commentText'
  }
}

/**
 * Inline `%%comment%%` hidden text, as a hand-rolled micromark text construct.
 *
 * ## Why this is hand-rolled and the package is not used
 *
 * No clean standalone micromark `%%comment%%` package exists: the fit check
 * recorded in the Markdown extensions plan found only bundles carrying
 * unrelated syntax. The construct is therefore ours, in this one file,
 * following the precedent of `math-inline-github-rule.ts`,
 * `highlight-inline-rule.ts` and `wiki-link-inline-rule.ts`: a
 * self-contained text construct with a documented state machine. No new
 * dependency is added.
 *
 * ## The rule implemented
 *
 * Exactly `%%`, content, then `%%`, all on one line. The content may be
 * empty, may contain spaces and single `%` characters, and the first closing
 * `%%` wins — there is no nesting:
 *
 * | Source              | Result                                       |
 * | ------------------- | -------------------------------------------- |
 * | `a %%hidden%% b`    | `a  b` (the comment is swallowed)            |
 * | `%%%%`              | nothing (an empty comment)                   |
 * | `%%a%b%%`           | nothing (a single `%` inside is content)     |
 * | `%%x`               | literal (no closer on this line)             |
 * | `%x%`               | literal (a single `%` cannot open)           |
 * | `%%%x%%%`           | literal (see "Runs" below)                   |
 * | `\%%x%%`            | literal `%%x%%` (see "Escape" below)         |
 * | `` `%%x%%` ``       | literal (code is never parsed as text)       |
 * | fenced `%%x%%`      | literal (code is never parsed as text)       |
 *
 * A construct that never finds a valid closer fails with `nok`, which rewinds
 * the whole attempt, so the `%` characters are re-read as ordinary text and
 * nothing is lost. The construct never consumes across a line ending: a line
 * ending inside a candidate fails it, for the same reason the math and
 * highlight rules treat a line ending as "nothing follows on this line".
 *
 * ## Runs, and why the opener is exactly two characters
 *
 * The opener is the first two `%` characters, not a whole run counted and
 * then required to be exactly two as the highlight rule requires. Counting
 * the run whole would make `%%%%` a run of four and therefore literal, but
 * an empty comment is a required case. So {@link sequenceOpen} consumes at
 * most two `%` and hands any third `%` to the content scan, where it begins
 * a closing-run attempt.
 *
 * A closing run must be exactly two `%` to close. A run of any other length
 * is re-typed as `commentText` data and the scan continues — the highlight
 * and math rules' approach, and the only way a mismatched run does not
 * discard the text before it. That is what keeps `%%a%b%%` a comment whose
 * content is `a%b`. It also decides the triple-percent cases, measured and
 * pinned by test: `%%%x%%%` is literal, because its closing run is three
 * long, is re-typed as data, and no valid closer follows on the line, so the
 * candidate fails and rewinds whole. No text is lost in either direction —
 * a mismatched run inside a comment that does close is swallowed with the
 * comment, and a candidate that never closes is re-read as literal text.
 *
 * ## Escape
 *
 * `\%%x%%` renders the literal text `%%x%%`, with no special-casing here.
 * Micromark's character-escape construct consumes the `\` and the first `%`
 * as an escaped character, leaving a lone `%` followed by `x`, which cannot
 * open a comment (an opener needs two), so the candidate rewinds to literal
 * text by the ordinary mechanism. The `previous` guard below is what lets
 * that lone `%` be attempted at all — a `%` after a backslash escape passes
 * the guard, as in the highlight and math rules — and it then fails in
 * {@link sequenceOpen} because only one `%` remains.
 *
 * ## Scope: inline only
 *
 * This is the inline form only: both markers on one line, anywhere inline
 * text is parsed (paragraph, heading, list item, link label). The block
 * form — a line beginning with `%%` hiding everything until the next `%%`,
 * across blank lines — is deliberately not implemented here; it is deferred
 * to a later phase (M7a2) with its own design, because a flow construct
 * cannot leave the text after a closing `%%` visible the way the block form
 * requires. Until then a `%%` at the start of a line is simply an inline
 * comment opener like any other.
 *
 * ## Why the HTML half emits nothing
 *
 * {@link commentHtml} buffers on `comment` enter and discards on exit — the
 * frontmatter serialiser's pattern — so the construct produces no HTML node
 * at all: no span, no text. Preview, export and screen readers therefore
 * cannot leak the content, and raw HTML written inside a comment never
 * reaches the output (it is tokenized as `commentText` data and discarded
 * with the buffer, before DOMPurify ever sees it). The editor still shows
 * the source, dimmed by `markdown-comment-decoration.ts`; only the rendered
 * output hides it.
 *
 * ## Attribution and licence
 *
 * The tokenizer structure — `start` → `sequenceOpen` → `between` → `data` →
 * `sequenceClose` → `afterClose`, and the `effects.enter`/`consume`/`exit`
 * protocol, including re-typing a mismatched closing run as data so the scan
 * can continue past it — follows this repository's own
 * `highlight-inline-rule.ts` and `math-inline-github-rule.ts`, which document
 * the same shape for `micromark-extension-highlight-mark` and
 * `micromark-extension-math` (both MIT, by Titus Wormer). The delimiter
 * logic (exactly two to open, exactly two to close, one line, empty content
 * allowed) is ours.
 */
export function commentTextRule(): Construct {
  return {
    tokenize: tokenizeComment,
    previous,
    name: 'comment'
  }

  /**
   * @this {TokenizeContext}
   * @type {Tokenizer}
   */
  function tokenizeComment(effects: Effects, ok: State, nok: State): State {
    /**
     * How many `%` the opening sequence has consumed, and how many the
     * closing run has.
     *
     * The opener is capped at two (see the module doc): a third `%` belongs
     * to the content scan, which is what makes `%%%%` an empty comment
     * rather than a run of four. The closing run is counted whole, because
     * its verdict depends on its length — exactly two closes, anything else
     * is re-typed as data.
     */
    let sizeOpen = 0
    let size = 0

    /**
     * The token being read as the closing run, so a run-size mismatch can
     * re-type it as data and keep scanning — the highlight and math rules'
     * approach, and the only way a mismatched run does not discard the text
     * before it.
     */
    let closingToken: { type: string } | undefined

    /**
     * @type {State}
     *   Start of a candidate, at the first `%`.
     */
    function start(code: Code): State | undefined {
      effects.enter('comment')
      effects.enter('commentSequence')
      effects.consume(code)
      sizeOpen = 1
      return sequenceOpen
    }

    /**
     * @type {State}
     *   Just after the opening `%`(s). At most two open a comment: a single
     *   `%` (`%x%`, or the unescaped half of `\%%x%%`) fails here and rewinds
     *   to literal text, and a third `%` is handed to {@link between} as the
     *   start of the content — which is what makes `%%%%` an empty comment.
     */
    function sequenceOpen(code: Code): State | undefined {
      if (code === codes.percentSign && sizeOpen < 2) {
        effects.consume(code)
        sizeOpen++
        return sequenceOpen
      }
      if (sizeOpen !== 2) {
        return nok(code)
      }
      effects.exit('commentSequence')
      return between(code)
    }

    /**
     * @type {State}
     *   Inside the candidate, between runs of data.
     */
    function between(code: Code): State | undefined {
      if (code === codes.eof || isLineEnding(code)) {
        // No closer on this line. Failing here rewinds the whole candidate,
        // so an unmatched `%%x` stays literal and no text is lost.
        return nok(code)
      }

      if (code === codes.percentSign) {
        closingToken = effects.enter('commentSequence')
        size = 0
        return sequenceClose
      }

      effects.enter('commentText')
      return data(code)
    }

    /**
     * @type {State}
     *   Inside a run of content characters. Everything that is not `%`, a
     *   line ending or end of input is content — spaces included, so a
     *   comment may hold whole sentences and markup-looking text, all of it
     *   `commentText` data that the serialiser discards.
     */
    function data(code: Code): State | undefined {
      if (code === codes.eof || code === codes.percentSign || isLineEnding(code)) {
        effects.exit('commentText')
        return between(code)
      }
      effects.consume(code)
      return data
    }

    /**
     * @type {State}
     *   At a `%` in the closing run. The run is consumed as it is read;
     *   whether it is a valid closer is decided in {@link afterClose}, once
     *   the run has ended — the highlight and math rules' deferral, for the
     *   same reason: leaving a `%` unconsumed would close `commentSequence`
     *   around nothing.
     */
    function sequenceClose(code: Code): State | undefined {
      effects.consume(code)
      size++
      return afterClose
    }

    /**
     * @type {State}
     *   The closing run has ended. Exactly two `%` close the candidate — the
     *   first closing `%%` wins, so nothing after it is part of the comment.
     *   A run of a different length is not a closer: it is re-typed as data
     *   and the scan continues, so `%%a%b%%` is a comment holding `a%b`, and
     *   `%%%x%%%` (whose closing run is three) never closes and rewinds to
     *   literal text at the end of the line.
     */
    function afterClose(code: Code): State | undefined {
      if (code === codes.percentSign) {
        effects.consume(code)
        size++
        return afterClose
      }

      if (size !== 2) {
        if (closingToken) closingToken.type = 'commentText'
        effects.exit('commentText')
        return between(code)
      }

      effects.exit('commentSequence')
      effects.exit('comment')
      return ok(code)
    }

    // The state machine begins here. Omitting this return is silent in a way
    // worth recording: micromark calls `tokenize(...)` and immediately
    // invokes the result, so a missing return makes the construct throw deep
    // inside `create-tokenizer` with a message about `construct.tokenize`
    // rather than about this file. (The highlight, math and wiki-link rules
    // record the same failure.)
    return start
  }
}

/**
 * Carried over from `highlight-inline-rule.ts` and `math-inline-github-rule.ts`,
 * unchanged in shape.
 *
 * A `%` directly after another `%` does not open a comment, which is what
 * keeps the later `%` characters of a failed candidate (the second and third
 * of `%%%x%%%`) from opening one after the first attempt rewinds. A `%`
 * directly after a backslash escape *does* pass the guard, so `\%%x%%`
 * reaches the tokenizer — and still stays literal, because the escape
 * consumed the first `%` and what remains is a run of one.
 *
 * @this {TokenizeContext}
 */
function previous(this: TokenizeContext, code: Code): boolean {
  return (
    code !== codes.percentSign ||
    this.events[this.events.length - 1][1].type === types.characterEscape
  )
}

/** Whether a code ends a line. */
function isLineEnding(code: Code): boolean {
  return code === codes.carriageReturnLineFeed || code === codes.lineFeed
}

/**
 * Serialises `comment` by swallowing it whole: nothing is emitted.
 *
 * The handlers are the frontmatter serialiser's buffer/discard pattern —
 * `enter` buffers everything the construct compiles to and `exit` resumes
 * the buffer and throws the result away. The inner `commentSequence` and
 * `commentText` tokens have no handlers of their own, so the buffer would
 * collect nothing anyway; buffering keeps the swallow explicit and robust
 * if a future handler is added for them, and it guarantees that even a
 * future inner handler cannot leak comment content into the output.
 */
const onenterComment: Handle = function () {
  this.buffer()
}

const onexitComment: Handle = function () {
  this.resume()
}

export function commentHtml(): HtmlExtension {
  return {
    enter: {
      comment: onenterComment
    },
    exit: {
      comment: onexitComment
    }
  }
}
