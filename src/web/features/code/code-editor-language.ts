import { resolveCodeLanguage } from './code-registry.js'
import { hasEditorLanguage } from './editor-language-loader.js'

/**
 * The bridge from a stored language id to a CodeMirror grammar.
 *
 * `CODE_LANGUAGES` is the one language registry and `resolveCodeLanguage` is
 * its one alias resolver. `editor-language-loader.ts` is the one grammar
 * catalogue. This module owns no language list of its own: it canonicalizes
 * the stored id and asks the catalogue whether a grammar exists.
 *
 * A language with no grammar is not an error. It returns `null`, the editor
 * edits it as plain text, and the Shiki preview may still highlight it.
 */
export function resolveEditorLanguage(language: string): string | null {
  const canonical = resolveCodeLanguage(language)
  if (!canonical) return null
  return hasEditorLanguage(canonical) ? canonical : null
}

/** True when the language can be edited with syntax support rather than plain text. */
export function hasEditingGrammar(language: string): boolean {
  return resolveEditorLanguage(language) !== null
}
