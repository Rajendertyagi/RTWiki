import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete'
import { syntaxTree } from '@codemirror/language'
import type { EditorState } from '@codemirror/state'
import { UI_TEXT } from '../../config/index.js'
import { filterLinkablePages, type LinkablePage } from '../rich-editor/wiki-link.js'

/**
 * `[[ ]]` note-link completion for the Markdown source editor (plan F2 / M2b).
 *
 * Typing `[[` or `@` offers living pages; accepting one inserts the canonical
 * `[[<page-id>]]` form, whose title is resolved again at render time. The
 * stored source therefore carries only the id — renaming the target page can
 * never break the link, and a deleted target renders as the unresolved
 * literal rather than as a link to a title that no longer exists. Inserting
 * the title instead would bake a stale display string into the document and
 * lose the identity the link actually points at.
 *
 * ## Why a factory over a ref, not a source over the prop
 *
 * The completion is registered through the M0 extra-extensions compartment,
 * whose contract keys reconfiguration on array identity: the extension array
 * is memoized once (`[]` deps) and must never change identity per render.
 * A source closing over the `linkablePages` prop would freeze the first
 * render's list forever. So the workspace keeps the current list in a ref
 * and this factory receives a `getPages` reader over that ref — the source
 * identity stays stable while the pages it sees stay current (plan
 * invariant 1).
 *
 * ## Why `matchBefore`, not CodeMirror's default activation
 *
 * CodeMirror's autocompletion activates on word characters by default, and
 * both triggers here are non-word characters (`[` and `@`). A source that
 * only looked at the word before the cursor would never fire for `[[` at
 * all, and for `@` it would see only the query tail. `context.matchBefore`
 * matches text before the cursor on the current line regardless of word
 * character classes, so each trigger regex can claim the whole
 * trigger-plus-query span and report its start as `from` — accepting an
 * option then replaces the entire span with `[[<id>]]`, trigger included.
 *
 * ## Why the syntax-tree guard
 *
 * Inside a code span or a fenced block, `[[<uuid>]]` is literal text that
 * the renderer never parses as a link, so offering a completion there would
 * insert link syntax into a place that can only ever display it verbatim.
 * The Lezer tree already knows where code is — `InlineCode` for spans,
 * `FencedCode` (with `CodeText`, `CodeInfo` and `CodeMark` children) for
 * fences — so the guard walks the cursor's ancestors and stays inert when
 * any of them is present, the same shape the fence-language source uses to
 * find its own context.
 */

/** Lezer node names that mark code context, where completion must stay inert. */
const CODE_NODE_NAMES = new Set(['InlineCode', 'FencedCode', 'CodeText', 'CodeInfo', 'CodeMark'])

/**
 * `[[` plus everything after it up to the cursor, on one line. The query may
 * contain spaces (page titles do) but never `]`, which would already have
 * closed the candidate, or a newline, which `matchBefore` cannot cross
 * anyway because it only sees the cursor's line.
 */
const WIKI_LINK_TRIGGER = /\[\[[^\]\n]*$/

/**
 * `@` plus a word-ish query (word characters and hyphens) up to the cursor.
 * Unlike the bracket form the query stops at whitespace and punctuation, so
 * `@` in prose only completes the single token being typed.
 */
const AT_TRIGGER = /@[\w-]*$/

/** Whether the cursor sits inside a code span or a fenced code block. */
function isInCode(state: EditorState, pos: number): boolean {
  for (
    let node: ReturnType<typeof syntaxTree>['topNode'] | null = syntaxTree(state).resolveInner(
      pos,
      -1
    );
    node;
    node = node.parent
  ) {
    if (CODE_NODE_NAMES.has(node.name)) return true
  }
  return false
}

/**
 * Builds the wiki-link completion source. `getPages` is called on every
 * invocation — never cached here — so the source always filters the
 * workspace's current page list while its own identity stays stable for the
 * M0 compartment.
 */
export function wikiLinkCompletionFactory(
  getPages: () => LinkablePage[]
): (context: CompletionContext) => CompletionResult | null {
  return (context: CompletionContext): CompletionResult | null => {
    if (isInCode(context.state, context.pos)) return null

    const bracket = context.matchBefore(WIKI_LINK_TRIGGER)
    const at = bracket === null ? context.matchBefore(AT_TRIGGER) : null
    const match = bracket ?? at
    if (match === null) return null

    // `matchBefore` reports the matched text, not capture groups, so the
    // query is the text after the trigger characters themselves.
    const query = bracket !== null ? match.text.slice(2) : match.text.slice(1)
    const pages = filterLinkablePages(getPages(), query)
    if (pages.length === 0) return null

    return {
      from: match.from,
      options: pages.map((page) => ({
        label: page.title || UI_TEXT.untitledPage,
        detail: page.id,
        apply: `[[${page.id}]]`
      })),
      // No `validFor`: CodeMirror re-queries the source on every keystroke,
      // which is what makes the list narrow as the user types more of a title.
      // A `validFor` regex would let CM reuse the first result while it still
      // matched, and combined with `filter: false` below that would freeze the
      // initial (unfiltered) option list — measured. The source is cheap (a
      // bounded filter over the page list), so requerying is the right trade.
      // `filter: false` disables CodeMirror's own fuzzy filtering of option
      // labels against the text from `from` to the cursor. That text includes
      // the `[[`/`@` trigger characters, which page titles do not contain, so
      // the plugin's matcher would discard every option this source returns.
      // Filtering has already happened above (`filterLinkablePages` matched
      // the query against titles), so the plugin must not filter again.
      filter: false
    }
  }
}
