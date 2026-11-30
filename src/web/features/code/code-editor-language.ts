import type { CodeEditorLanguage } from '../html-editor/use-codemirror.js'
import { resolveCodeLanguage } from './code-registry.js'

/**
 * The bridge from a Code Note's stored language id to a CodeMirror grammar.
 *
 * ## Why this is a separate, tiny module
 *
 * `CODE_LANGUAGES` is the one language registry and `resolveCodeLanguage` is
 * its one alias resolver. CodeMirror, however, only ships four grammars here
 * (HTML, CSS, JavaScript, Markdown), while the registry carries twelve Shiki
 * grammars and accepts arbitrary unknown ids. This module is the *mapping*
 * between those two facts — it owns no language list of its own beyond the
 * four grammar names, and it never duplicates alias knowledge: aliases are
 * resolved by `resolveCodeLanguage` before the lookup.
 *
 * A language with no grammar is not an error. It returns `null`, and the
 * editor falls back to plain-text editing while the Shiki preview may still
 * highlight it. That is the required behaviour, not a degraded one.
 */
const EDITING_GRAMMARS: Readonly<Record<string, CodeEditorLanguage>> = {
  html: 'html',
  css: 'css',
  javascript: 'javascript',
  markdown: 'markdown'
}

/**
 * Resolves a stored language id/alias to a CodeMirror grammar, or `null` when
 * the language has no editing grammar (including unknown ids and `plaintext`).
 */
export function resolveEditorLanguage(language: string): CodeEditorLanguage | null {
  const canonical = resolveCodeLanguage(language)
  if (!canonical) return null
  return EDITING_GRAMMARS[canonical] ?? null
}

/** True when the language can be edited with syntax support rather than plain text. */
export function hasEditingGrammar(language: string): boolean {
  return resolveEditorLanguage(language) !== null
}
