import {
  autocompletion,
  type Completion,
  type CompletionContext,
  type CompletionResult,
  type CompletionSource,
  completeFromList
} from '@codemirror/autocomplete'
import { syntaxTree } from '@codemirror/language'
import type { EditorState, Extension } from '@codemirror/state'
import type { SnippetTextOption } from '../snippets/snippet-sources.js'

/**
 * `/snippet` completion for the Code editor (plan F2 / T3).
 *
 * Typing `/snippet` offers the Code snippet pages (see `listTextSnippets`
 * with `'code'`); accepting one replaces the whole trigger-plus-query span
 * with the snippet's source text. The insertion is a plain copy — one undo
 * removes it, and later edits to the snippet page never rewrite this
 * document.
 *
 * This mirrors `markdown-snippet-completion.ts` deliberately: a factory
 * over a ref-reader (the extension array is memoized once and must never
 * change identity, so the source reads the current snippet list through
 * the reader on every invocation), `matchBefore` triggers (CodeMirror's
 * default activation only fires on word characters, and `/` is not one),
 * `filter: false` (the source pre-filters by title; CodeMirror's own
 * matcher would match labels against the `/snippet` trigger text and
 * discard everything), and no `validFor` (the source is re-queried on
 * every keystroke so the list narrows as the query grows).
 *
 * ## Code-context guard (heuristic)
 *
 * Inside a string literal or a comment, `/snippet` is literal text the
 * author is writing, not a trigger, so the source stays inert there. The
 * guard walks the Lezer syntax-tree ancestors of the caret and bails when
 * any ancestor's node name matches /comment|string/i. This is a heuristic,
 * documented as such: Lezer node names vary by language (a template
 * literal, a heredoc or a regex body may or may not carry `String` in an
 * ancestor name), so the guard can miss a context in an exotic grammar.
 * The risk is low because the trigger word itself is distinctive — the
 * worst case is offering a snippet completion inside a literal that
 * happens to contain the word `/snippet`, which the author can dismiss
 * with Escape. The same ancestor-walk shape as the DOM completion source
 * (`dom-completion.ts`) is used, widened to strings as well as comments.
 */

/** The literal trigger word; the query is whatever follows it on the line. */
const SNIPPET_TRIGGER_TEXT = '/snippet'

/**
 * `/snippet` plus an optional whitespace-separated query to the cursor.
 * `/snippetfoo` does not match: after the literal word only whitespace (then
 * any query text) or end-of-line may follow.
 */
const SNIPPET_TRIGGER = /\/snippet(?:[ \t]+[^\n]*)?$/

/** Most options offered at once, matching the Markdown snippet picker's cap. */
const MAX_SNIPPET_OPTIONS = 8

/** Whether the caret sits inside a string literal or a comment (heuristic). */
function isInStringOrComment(state: EditorState, pos: number): boolean {
  for (
    let node: ReturnType<typeof syntaxTree>['topNode'] | null = syntaxTree(state).resolveInner(
      pos,
      -1
    );
    node;
    node = node.parent
  ) {
    if (/comment|string/i.test(node.name)) return true
  }
  return false
}

/**
 * Builds the snippet completion source. `getSnippets` is called on every
 * invocation — never cached here — so the source always offers the
 * workspace's current snippet list while its own identity stays stable for
 * the extra-extensions compartment.
 */
export function codeSnippetCompletionFactory(
  getSnippets: () => SnippetTextOption[]
): (context: CompletionContext) => CompletionResult | null {
  return (context: CompletionContext): CompletionResult | null => {
    if (isInStringOrComment(context.state, context.pos)) return null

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

/**
 * The snippet source as a CodeMirror extension, for `CodeEditor`'s
 * `extraExtensions` compartment.
 *
 * A bare completion source is not an extension, and Code Notes have no
 * single language object to attach language data to (the grammar is chosen
 * per note and loaded lazily), so the Markdown workspace's
 * `markdownLanguage.data.of({ autocomplete })` shape has no equivalent
 * here. The generic registration CodeMirror offers is
 * `autocompletion({ override })` — but `override` *replaces* the
 * language-data sources (the JavaScript family's DOM completion and local
 * word completion among them), so installing the snippet source alone
 * would silently switch those off in every Code Note.
 *
 * The combined source therefore delegates: a `/snippet` match wins
 * immediately; anything else is handed to the active language's own
 * `autocomplete` language-data sources, whose results are merged into one
 * (earliest `from`, concatenated options, `filter: false` when any source
 * pre-filters). The base `autocompletion()` the shared editor installs
 * carries an empty config, so this override merges into the completion
 * config facet without conflict.
 */
export function codeSnippetCompletionExtension(getSnippets: () => SnippetTextOption[]): Extension {
  const snippetSource = codeSnippetCompletionFactory(getSnippets)
  const combined: CompletionSource = async (
    context: CompletionContext
  ): Promise<CompletionResult | null> => {
    const snippetResult = snippetSource(context)
    if (snippetResult !== null) return snippetResult

    const languageSources = context.state
      .languageDataAt<CompletionSource | Completion[]>('autocomplete', context.pos)
      .map(
        (source): CompletionSource => (Array.isArray(source) ? completeFromList(source) : source)
      )
    const results = (await Promise.all(languageSources.map((source) => source(context)))).filter(
      (result): result is CompletionResult => result !== null
    )
    if (results.length === 0) return null
    if (results.length === 1) return results[0]

    return {
      from: Math.min(...results.map((result) => result.from)),
      options: results.flatMap((result) => result.options),
      filter: results.some((result) => result.filter === false) ? false : undefined
    }
  }
  return autocompletion({ override: [combined] })
}
