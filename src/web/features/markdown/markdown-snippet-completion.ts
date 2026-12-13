import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete'
import { syntaxTree } from '@codemirror/language'
import type { EditorState } from '@codemirror/state'
import type { SnippetTextOption } from '../snippets/snippet-sources.js'

/**
 * `/snippet` completion for the Markdown source editor (plan F2 / T2).
 *
 * Typing `/snippet` offers the Markdown snippet pages (see
 * `listTextSnippets`); accepting one replaces the whole trigger-plus-query
 * span with the snippet's Markdown source. The insertion is a plain copy —
 * one undo removes it, and later edits to the snippet page never rewrite
 * this document.
 *
 * This mirrors `markdown-wiki-link-completion.ts` deliberately: a factory
 * over a ref-reader (the extension array is memoized once and must never
 * change identity, so the source reads the current snippet list through the
 * reader on every invocation), `matchBefore` triggers (CodeMirror's default
 * activation only fires on word characters, and `/` is not one), `filter:
 * false` (the source pre-filters by title; CodeMirror's own matcher would
 * match labels against the `/snippet` trigger text and discard everything),
 * and no `validFor` (the source is re-queried on every keystroke so the list
 * narrows as the query grows — the wiki-link lesson).
 *
 * ## Trigger
 *
 * `/snippet` optionally followed by whitespace and a free-text query to the
 * end of the line. `matchBefore` reports the matched text, not capture
 * groups, so the query is the text after the literal `/snippet`, trimmed.
 * Filtering is a case-insensitive title substring match; an empty query
 * lists every snippet, capped at `MAX_SNIPPET_OPTIONS`.
 *
 * ## Code guard
 *
 * Inside a code span or fenced block, `/snippet` is literal text the
 * renderer never expands, so the source stays inert there. The guard is the
 * same Lezer ancestor walk the wiki-link source uses (`InlineCode`,
 * `FencedCode` and its children). It is duplicated here rather than imported
 * because the wiki-link module does not export its guard, and widening that
 * module's surface is outside this phase's scope; if a third Markdown
 * completion source appears, the guard should be lifted into a shared module
 * then.
 */

/** Lezer node names that mark code context, where completion must stay inert. */
const CODE_NODE_NAMES = new Set(['InlineCode', 'FencedCode', 'CodeText', 'CodeInfo', 'CodeMark'])

/** The literal trigger word; the query is whatever follows it on the line. */
const SNIPPET_TRIGGER_TEXT = '/snippet'

/**
 * `/snippet` plus an optional whitespace-separated query to the cursor.
 * `/snippetfoo` does not match: after the literal word only whitespace (then
 * any query text) or end-of-line may follow.
 */
const SNIPPET_TRIGGER = /\/snippet(?:[ \t]+[^\n]*)?$/

/** Most options offered at once, matching the wiki-link picker's cap. */
const MAX_SNIPPET_OPTIONS = 8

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
 * Builds the snippet completion source. `getSnippets` is called on every
 * invocation — never cached here — so the source always offers the
 * workspace's current snippet list while its own identity stays stable for
 * the extra-extensions compartment.
 */
export function snippetCompletionFactory(
  getSnippets: () => SnippetTextOption[]
): (context: CompletionContext) => CompletionResult | null {
  return (context: CompletionContext): CompletionResult | null => {
    if (isInCode(context.state, context.pos)) return null

    const match = context.matchBefore(SNIPPET_TRIGGER)
    if (match === null) return null

    const query = match.text.slice(SNIPPET_TRIGGER_TEXT.length).trim().toLowerCase()
    const snippets = getSnippets()
      .filter((snippet) => query === '' || snippet.title.toLowerCase().includes(query))
      .slice(0, MAX_SNIPPET_OPTIONS)
    if (snippets.length === 0) return null

    return {
      from: match.from,
      options: snippets.map((snippet) => ({
        label: snippet.title,
        detail: snippet.detail,
        apply: snippet.text
      })),
      // No `validFor` and no CodeMirror-side filtering: see the header. The
      // source re-queries per keystroke and has already filtered by title.
      filter: false
    }
  }
}
