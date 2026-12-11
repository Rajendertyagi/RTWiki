import { type Extension, type RangeSet, RangeSetBuilder } from '@codemirror/state'
import { Decoration, type EditorView, ViewPlugin, type ViewUpdate } from '@codemirror/view'
import { findInlineCommentSpans } from '@rtwiki/shared/markdown/inline-comments'

/**
 * Editor dimming for inline `%%comment%%` spans in the Markdown source editor.
 *
 * ## Why a regex-free range finder, and why it cannot share the tokenizer
 *
 * The renderer (`comment-inline-rule.ts`) is a micromark text construct; the
 * CodeMirror Lezer grammar knows nothing about `%%`, so the editor cannot ask
 * the syntax tree where the comments are. This module therefore finds the
 * spans itself, over the visible slice only, and marks them with a
 * `Decoration.mark` the stylesheet dims (`.rt-md-comment` in
 * `markdown-content.css`).
 *
 * The finder delegates to the shared textual scanner
 * (`src/shared/markdown/inline-comments.ts`), which mirrors the renderer's
 * semantics — exactly two `%` open, a closing run of exactly two `%` closes,
 * a run of any other length inside is content, first close wins, one line
 * only, empty `%%%%` counts, and a backslash escape before the opener
 * (`\%%x%%`) is not a comment. It passes `blockComments: true`, so a
 * line-start `%%` block comment is dimmed across all its lines (to its
 * closing `%%`, or to the end of the visible slice when the closer is off
 * screen — a block opener is a comment in the renderer either way). That
 * scanner is still a second implementation of the rule rather than the
 * renderer's tokenizer, so agreement between the two is enforced by tests
 * feeding identical inputs to both
 * (`tests/markdown-comment-decoration.test.ts`,
 * `tests/inline-comments.test.ts`), not assumed.
 *
 * ## Why a ViewPlugin over the visible ranges
 *
 * Recomputing over the whole document on every keystroke would make a large
 * note pay for text nobody can see. The plugin rebuilds only from
 * `view.visibleRanges` — the slices actually on screen — on `docChanged` and
 * `viewportChanged`, which is the standard CodeMirror shape for this. A
 * comment that crosses a viewport boundary is not dimmed until both markers
 * are in the same visible slice; that is the accepted cost of scanning only
 * what is visible, and it self-heals on scroll.
 *
 * The extension is static — it reads no changing state — so it fits the
 * workspace's `[]`-memoized `extraExtensions` exactly as the image-paste
 * extension does.
 */

/** A comment span in document offsets: `from` at the opening `%%`, `to` just past the closing `%%`. */
export interface CommentRange {
  from: number
  to: number
}

/** The class the stylesheet dims. Defined once here because this module emits the element. */
const COMMENT_CLASS = 'rt-md-comment'

/** The mark applied to every comment span. One instance, shared by every range. */
const commentMark = Decoration.mark({ class: COMMENT_CLASS })

/**
 * Finds the inline `%%…%%` comment spans in `text[from..to]`.
 *
 * Pure and total: out-of-range or inverted bounds yield no ranges rather than
 * throwing, and only spans lying wholly inside `[from, to]` are returned — a
 * span cut by either boundary is not reported (and not clipped), because a
 * clipped half-span would dim text the renderer does not treat as a comment.
 * Scanning is confined to the range, so a caller passing a visible slice
 * pays only for that slice.
 *
 * Delegates to the shared scanner (`findInlineCommentSpans`) with
 * `blockComments: true`, which mirrors `comment-inline-rule.ts`: an opener
 * is exactly the first two `%` of a candidate; inside an inline candidate, a
 * `%` run of exactly two closes and a run of any other length is content the
 * scan continues past; a line ending or the end of the range fails the
 * inline candidate, which then rewinds by one character so its `%`s are
 * re-read as ordinary text — while a line-start `%%` opens a block span to
 * the next `%%` or the range end instead. A backslash followed by ASCII
 * punctuation outside a comment is an escape — both characters are skipped
 * — which is what keeps `\%%x%%` from being reported, matching the
 * renderer's character-escape handling. An opener immediately after another
 * `%` is not attempted, mirroring the renderer's `previous` guard — that is
 * what keeps `%%%%%%` literal here as it is in the preview, instead of
 * re-reading its tail as an empty comment. (The one thing this textual scan
 * cannot mirror is code context: a `%%…%%` inside a code span or fence is
 * dimmed in the editor even though the renderer keeps it literal. That is
 * cosmetic only — the preview is unaffected.)
 */
export function findCommentRanges(text: string, from: number, to: number): CommentRange[] {
  return findInlineCommentSpans(text, { from, to, blockComments: true })
}

/** Builds the decoration set for the ranges the view currently shows. */
function buildCommentDecorations(view: EditorView) {
  const builder = new RangeSetBuilder<Decoration>()
  for (const range of view.visibleRanges) {
    const slice = view.state.doc.sliceString(range.from, range.to)
    for (const comment of findCommentRanges(slice, 0, slice.length)) {
      builder.add(range.from + comment.from, range.from + comment.to, commentMark)
    }
  }
  return builder.finish()
}

/**
 * The dimming plugin: recomputes its decorations from the visible ranges
 * whenever the document or the viewport changes, and holds nothing else.
 */
class MarkdownCommentDecorationPlugin {
  decorations: RangeSet<Decoration>

  constructor(readonly view: EditorView) {
    this.decorations = buildCommentDecorations(view)
  }

  update(update: ViewUpdate): void {
    if (update.docChanged || update.viewportChanged) {
      this.decorations = buildCommentDecorations(update.view)
    }
  }
}

/**
 * The comment-dimming extension for the Markdown source editor. Static — no
 * changing state — so it belongs in the workspace's `[]`-memoized extra
 * extensions.
 */
export const markdownCommentDecoration: Extension = ViewPlugin.fromClass(
  MarkdownCommentDecorationPlugin,
  {
    decorations: (plugin) => plugin.decorations
  }
)
