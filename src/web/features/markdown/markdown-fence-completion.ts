import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete'
import { syntaxTree } from '@codemirror/language'
import type { EditorState } from '@codemirror/state'
import { listFenceLanguages } from '../code/editor-language-loader.js'

/**
 * Code-fence language completion for the Markdown source editor (plan F3).
 *
 * Registered through `markdownLanguage.data.of({ autocomplete })` in the
 * Markdown workspace, so it composes with the editor's existing
 * autocompletion and only ever runs where the Markdown grammar is active.
 *
 * The context is the Lezer tree, not fence counting: a fenced block is a
 * `FencedCode` node, its fence runs are `CodeMark`s and its info string is a
 * `CodeInfo` node (present only when non-empty). The cursor must sit on the
 * opening fence line — inside the info string, or just after the opening
 * fence run when there is no info yet. Closing fences and body lines are
 * never offered languages.
 *
 * No grammar is imported here: the options come from
 * {@link listFenceLanguages}, which is pure metadata.
 */

/** Characters a fence info prefix may contain before suggestions stop. */
const FENCE_INFO_PREFIX = /^[A-Za-z0-9_+-]*$/

type SyntaxNode = ReturnType<typeof syntaxTree>['topNode']

/**
 * The fence info string being typed at `pos`, or `null` when the cursor is
 * not on an opening fence line.
 *
 * When an ancestor is `CodeInfo`, the info starts at that node's `from`.
 * Otherwise — an empty info string, or the cursor exactly at the boundary
 * after the opening fence run, where `resolveInner(pos, -1)` still lands on
 * the `CodeMark` — the info starts at the end of the opening `CodeMark`,
 * provided the enclosing `FencedCode` starts on the same line as `pos`.
 * A prefix containing anything but `[A-Za-z0-9_+-]` (a space, punctuation)
 * stops suggesting, as does a cursor inside the fence run itself.
 */
export function fenceInfoAt(
  state: EditorState,
  pos: number
): { from: number; prefix: string } | null {
  if (pos < 0 || pos > state.doc.length) return null

  let codeInfoFrom: number | null = null
  let fencedCode: SyntaxNode | null = null
  for (
    let node: SyntaxNode | null = syntaxTree(state).resolveInner(pos, -1);
    node;
    node = node.parent
  ) {
    if (codeInfoFrom === null && node.name === 'CodeInfo') codeInfoFrom = node.from
    if (fencedCode === null && node.name === 'FencedCode') fencedCode = node
    if (codeInfoFrom !== null && fencedCode !== null) break
  }

  let from: number
  if (codeInfoFrom !== null) {
    from = codeInfoFrom
  } else if (fencedCode !== null) {
    let firstMark: SyntaxNode | null = null
    for (let child = fencedCode.firstChild; child; child = child.nextSibling) {
      if (child.name === 'CodeMark') {
        firstMark = child
        break
      }
    }
    if (firstMark === null) return null
    // Still typing the fence run itself: there is no info string yet.
    if (pos < firstMark.to) return null
    // Closing fences and body lines belong to a `FencedCode` that started on
    // an earlier line.
    if (state.doc.lineAt(fencedCode.from).number !== state.doc.lineAt(pos).number) return null
    from = firstMark.to
  } else {
    return null
  }

  const prefix = state.doc.sliceString(from, pos)
  if (!FENCE_INFO_PREFIX.test(prefix)) return null
  return { from, prefix }
}

/**
 * Completion source offering fence languages for the info string at the
 * cursor. The canonical id is the label and the registry label is the
 * detail; matching is a case-insensitive prefix over the id and its aliases,
 * so `js` offers `javascript` and `py` offers `python`.
 */
export function fenceLanguageCompletion(context: CompletionContext): CompletionResult | null {
  const info = fenceInfoAt(context.state, context.pos)
  if (info === null) return null

  const prefix = info.prefix.toLowerCase()
  const options = listFenceLanguages()
    .filter(
      (entry) =>
        entry.id.toLowerCase().startsWith(prefix) ||
        entry.aliases.some((alias) => alias.toLowerCase().startsWith(prefix))
    )
    .map((entry) => ({ label: entry.id, detail: entry.label }))
  if (options.length === 0) return null

  return { from: info.from, options, validFor: /^[\w+-]*$/ }
}
