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
    commentBlock: 'commentBlock'
    commentBlockSequence: 'commentBlockSequence'
    commentBlockText: 'commentBlockText'
  }
}

/**
 * `%%comment%%` hidden text, inline and block forms, as hand-rolled micromark
 * constructs in this one module.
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
 * ## Scope: inline form, plus the block form below
 *
 * The construct above is the inline form: both markers on one line, anywhere
 * inline text is parsed (paragraph, heading, list item, link label).
 *
 * ## The block form (`commentBlockRule`, M7a2)
 *
 * A line beginning with `%%` — after the flow initializer's standard
 * up-to-three-space line prefix — hides everything until the next `%%`,
 * including blank lines and Markdown; text after the closing `%%` on that
 * line stays visible and renders; an unclosed block hides to end of
 * document. Implemented as a `concrete` flow construct keyed on `%` (37) in
 * this same module, so the rule is defined once beside its inline sibling.
 *
 * ### Spike findings that shaped it (measured, then pinned by test)
 *
 * - **A naive mid-line `ok(code)` exit corrupts trailing text.** Micromark's
 *   flow initializer (`initialize/flow.js`, `afterConstruct`) consumes the
 *   code handed to `ok` as a `lineEnding` token, whatever it is. Exiting
 *   right after the closing `%%` therefore eats the first trailing
 *   character: `%% visible` survives (the space is eaten) but `%%visible`
 *   rendered as a stray `v` plus a paragraph reading `isible`, and
 *   `%%x%%tail` as `tt<p>ail</p>`. Silently losing a character is not an
 *   option, so the construct instead exits `commentBlock` at the closing
 *   `%%`, skips separator whitespace, and emits the rest of the line as a
 *   sibling `paragraph` + `chunkText` before calling `ok` at the line
 *   ending — the trailing text is then parsed by the ordinary text
 *   constructs (inline comments included) and wrapped in `<p>`.
 * - **Line endings inside the construct must be `lineEnding` tokens**, and
 *   states must be returned as functions for the tokenizer to call with the
 *   next code — calling a state directly with an already-consumed code
 *   threw inside micromark's event splicing on multi-line input.
 * - **No non-lazy-continuation check.** Fenced code ends at a lazy line
 *   (a container line missing its `>`/indent prefix); a block comment must
 *   not, or a lazy closing line (`> %%` … `%% visible`) would end the
 *   comment early and re-open at the closer. Lazy lines are consumed as
 *   comment content, which the spike verified for blockquote and list.
 * - **Paragraph interruption is refused explicitly.** Content continuation
 *   attempts flow constructs via `effects.interrupt(...)`; without a guard
 *   the block form interrupts a paragraph whose next line starts with
 *   `%%`. `start` returns `nok` when `this.interrupt` is set, so a
 *   mid-paragraph `%%` line stays paragraph text and the inline rules
 *   apply to it — the block form only fires at a genuine block start.
 * - **Indent:** one to three leading spaces fire (the flow initializer's
 *   `linePrefix` space handling); four or more are an indented code block
 *   and the construct is never attempted. Both pinned by test.
 * - **Closing is a substring search, not a run-length rule.** The block
 *   scan closes at the next `%%` characters; a run of three therefore
 *   closes at its first two and the third `%` becomes trailing text
 *   (`%%%x%%%` renders `%`). This diverges from the inline form's
 *   exactly-two run rule, deliberately: the block rule is "hide until the
 *   next `%%`", and the shared scanner mirrors the substring search.
 * - **Trailing text is its own paragraph.** The line after a closing line
 *   starts a fresh paragraph rather than continuing the trailing one, and
 *   a `#` after the closer is paragraph text, not a heading. Both measured
 *   and pinned; neither loses content.
 * - **Unclosed always opens.** Unlike the inline form, whose unmatched
 *   opener rewinds to literal text, a block opener at a block start hides
 *   to end of document (`ok` at EOF). A lone `%%x` line therefore renders
 *   nothing where the inline form alone left it literal.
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
 * Block `%%` comments as a flow construct: a line beginning with `%%` hides
 * everything until the next `%%`, across blank lines, and the rest of the
 * closing line renders as a paragraph. See the module doc for the spike
 * findings behind the trailing-text paragraph, the interrupt guard, the
 * substring closing rule and the unclosed-to-EOF behaviour.
 *
 * Token shape: `commentBlock` wraps `commentBlockSequence` (the opening
 * `%%`), `commentBlockText` (content, re-entered per line around `lineEnding`
 * tokens) and the closing `commentBlockSequence`. The serialiser buffers
 * `commentBlock` whole and discards it; the trailing paragraph is a sibling
 * emitted after `commentBlock` exits, so it is never inside the buffer.
 */
export function commentBlockRule(): Construct {
  return {
    tokenize: tokenizeCommentBlock,
    concrete: true,
    name: 'commentBlock'
  }

  /**
   * @this {TokenizeContext}
   * @type {Tokenizer}
   */
  function tokenizeCommentBlock(
    this: TokenizeContext,
    effects: Effects,
    ok: State,
    nok: State
  ): State {
    const self = this
    let sizeOpen = 0

    /**
     * The token being read as a possible closing run, so a single `%` can be
     * re-typed as content — the inline rule's approach, kept so a lone `%`
     * inside the block does not end the scan early.
     */
    let closingToken: { type: string } | undefined

    /**
     * @type {State}
     *   Start of a candidate, at the first `%` of a block-start line.
     */
    function start(code: Code): State | undefined {
      // Paragraph-interruption guard (see the module doc): content
      // continuation attempts flow constructs with `interrupt` set, and a
      // block comment must never interrupt a paragraph — a mid-paragraph
      // `%%` line stays text for the inline construct to judge.
      if (self.interrupt) {
        return nok(code)
      }
      effects.enter('commentBlock')
      effects.enter('commentBlockSequence')
      effects.consume(code)
      sizeOpen = 1
      return sequenceOpen
    }

    /**
     * @type {State}
     *   Just after the opening `%`(s). Exactly two open a block comment; a
     *   single `%` at a block start (`%x%`, `%20`) fails here and rewinds to
     *   an ordinary paragraph. A third `%` is content, as in the inline rule.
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
      effects.exit('commentBlockSequence')
      effects.enter('commentBlockText')
      return data(code)
    }

    /**
     * @type {State}
     *   Inside the block, scanning content. A line ending is consumed as a
     *   `lineEnding` token between per-line `commentBlockText` tokens — the
     *   protocol multi-line flow constructs (fenced code, math) follow, and
     *   the only way the tokenizer's chunk splicing stays consistent. There
     *   is deliberately no lazy-line check: a lazy continuation line is
     *   comment content, so a lazy closing line still closes. End of input
     *   without a closer ends the block successfully: unclosed hides to EOF.
     */
    function data(code: Code): State | undefined {
      if (code === codes.eof) {
        effects.exit('commentBlockText')
        effects.exit('commentBlock')
        return ok(code)
      }
      if (isLineEnding(code)) {
        effects.exit('commentBlockText')
        effects.enter('lineEnding')
        effects.consume(code)
        effects.exit('lineEnding')
        effects.enter('commentBlockText')
        return data
      }
      if (code === codes.percentSign) {
        effects.exit('commentBlockText')
        return sequenceClose(code)
      }
      effects.consume(code)
      return data
    }

    /**
     * @type {State}
     *   At a `%` that may be the first half of the closing `%%`.
     */
    function sequenceClose(code: Code): State | undefined {
      closingToken = effects.enter('commentBlockSequence')
      effects.consume(code)
      return sequenceCloseAfter
    }

    /**
     * @type {State}
     *   One `%` consumed. A second `%` closes the block — substring
     *   semantics, so a run of three closes at its first two and the third
     *   becomes trailing text. Anything else means the `%` was content: it
     *   is re-typed as `commentBlockText` and the scan continues.
     */
    function sequenceCloseAfter(code: Code): State | undefined {
      if (code === codes.percentSign) {
        effects.consume(code)
        effects.exit('commentBlockSequence')
        effects.exit('commentBlock')
        return afterClose
      }
      if (closingToken) closingToken.type = 'commentBlockText'
      effects.exit('commentBlockText')
      effects.enter('commentBlockText')
      return data(code)
    }

    /**
     * @type {State}
     *   The closing `%%` is consumed and `commentBlock` has exited. Separator
     *   whitespace is skipped as silent `whitespace` tokens; anything else on
     *   the line is trailing text, emitted as a paragraph sibling (see the
     *   module doc for why exiting `ok` here would eat its first character).
     *   At a line ending or end of input the construct simply succeeds.
     */
    function afterClose(code: Code): State | undefined {
      if (code === codes.space || code === codes.horizontalTab) {
        effects.enter('whitespace')
        effects.consume(code)
        effects.exit('whitespace')
        return afterClose
      }
      if (code === codes.eof || isLineEnding(code)) {
        return ok(code)
      }
      effects.enter('paragraph')
      effects.enter('chunkText', { contentType: 'text' })
      return trailing(code)
    }

    /**
     * @type {State}
     *   Inside the trailing paragraph's text chunk: the rest of the closing
     *   line, parsed later by the ordinary text constructs.
     */
    function trailing(code: Code): State | undefined {
      if (code === codes.eof || isLineEnding(code)) {
        effects.exit('chunkText')
        effects.exit('paragraph')
        return ok(code)
      }
      effects.consume(code)
      return trailing
    }

    // The state machine begins here, as in the inline rule above.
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
 * Serialises `comment` and `commentBlock` by swallowing them whole: nothing
 * is emitted for either.
 *
 * The handlers are the frontmatter serialiser's buffer/discard pattern —
 * `enter` buffers everything the construct compiles to and `exit` resumes
 * the buffer and throws the result away. The inner sequence/text tokens have
 * no handlers of their own, so the buffer would collect nothing anyway;
 * buffering keeps the swallow explicit and robust if a future handler is
 * added for them, and it guarantees that even a future inner handler cannot
 * leak comment content into the output. The block form's trailing paragraph
 * is a sibling token emitted after `commentBlock` exits, so it is outside
 * the buffer and renders normally.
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
      comment: onenterComment,
      commentBlock: onenterComment
    },
    exit: {
      comment: onexitComment,
      commentBlock: onexitComment
    }
  }
}
