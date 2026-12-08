/**
 * Content-based language detection for Code Notes.
 *
 * ## Why it is conservative
 *
 * A stored language drives the editor grammar and survives forever, so a wrong
 * guess is sticky. This detector only returns a language on a *strong* signal,
 * and the caller only applies it when the stored value is absent, unknown, or
 * clearly contradicted (see `shouldApplyDetection`). A manual choice always
 * wins and is never re-detected.
 *
 * The language ids returned are canonical `CODE_LANGUAGES` ids.
 */

const REACT_IMPORT = /(^|\n)\s*import\s+[^\n]*from\s+['"]react['"]/
const JSX_CLOSING_TAG = /<\/[A-Z][A-Za-z0-9.]*>/
const JSX_ARROW = /=>\s*\(?\s*</
const PYTHON_DEF = /(^|\n)\s*(async\s+)?def\s+\w+\s*\([^)]*\)\s*(->[^:]+)?:/
const PYTHON_FROM_IMPORT = /(^|\n)\s*from\s+[\w.]+\s+import\s+\w+/
const SQL_STATEMENT =
  /\b(SELECT\b[\s\S]*\bFROM\b|INSERT\s+INTO\b|UPDATE\s+\w+\s+SET\b|CREATE\s+TABLE\b|DELETE\s+FROM\b)/i
const CSS_RULE = /(^|\n)\s*[.#]?[A-Za-z][^{}\n]*\{[^{}]*:[^{}]*\}/
const HTML_DOCUMENT = /<!DOCTYPE\s+html|<html[\s>]/i
const YAML_KEY_LINE = /^\s*[A-Za-z0-9_.-]+:(\s|$)/
const YAML_LIST_LINE = /^\s*-\s+\S/
const SHEBANG = /^#!.*\b(bash|sh|zsh)\b/
const SHEBANG_PYTHON = /^#!.*\bpython[0-9.]*\b/

/** True when the text parses as JSON (used by detection and by the caller). */
export function isValidJson(source: string): boolean {
  const trimmed = source.trim()
  if (!trimmed.startsWith('{') && !trimmed.startsWith('[')) return false
  try {
    JSON.parse(trimmed)
    return true
  } catch {
    return false
  }
}

/**
 * Returns a strongly-signalled canonical language id for `source`, or `null`.
 * `stored` is only a tiebreaker for shapes that are genuinely ambiguous.
 */
export function detectCodeLanguage(source: string, stored: string): string | null {
  const text = source.trim()
  if (text.length === 0) return null

  if (SHEBANG.test(text)) return 'bash'
  if (SHEBANG_PYTHON.test(text)) return 'python'
  if (/<\?php/.test(text)) return 'php'
  if (HTML_DOCUMENT.test(text)) return 'html'

  // React/JSX is decisive even when the file also contains object literals.
  if (REACT_IMPORT.test(text) || JSX_CLOSING_TAG.test(text) || JSX_ARROW.test(text)) {
    return 'javascript'
  }

  if (PYTHON_DEF.test(text) || (PYTHON_FROM_IMPORT.test(text) && !/[;{}]/.test(text))) {
    return 'python'
  }
  if (SQL_STATEMENT.test(text)) return 'sql'

  if (isValidJson(text)) {
    // Valid JSON is also a plausible JS block; the stored hint breaks the tie.
    return stored === 'javascript' ? 'javascript' : 'json'
  }

  if (
    CSS_RULE.test(text) &&
    !/\b(function|const|let|=>)\b/.test(text) &&
    !/(^|\n)\s*import\s/.test(text)
  ) {
    return 'css'
  }

  // YAML needs structure, not just colons: prose lines like "Note: …" must not
  // match. Require at least two key/list lines AND an indented block or a list.
  const yamlLines = text
    .split('\n')
    .filter((line) => YAML_KEY_LINE.test(line) || YAML_LIST_LINE.test(line)).length
  const yamlStructure = /(^|\n)\s{2,}\S/.test(text) || /(^|\n)\s*-\s+\S/.test(text)
  if (yamlLines >= 2 && yamlStructure && !/[;{}]/.test(text)) return 'yaml'

  return null
}

/**
 * Whether a detected language should replace the stored one.
 *
 * Only when the stored value cannot be trusted: plain text/unknown, no editing
 * grammar, or a stored `json` that the content provably is not. A language the
 * user chose is never second-guessed (the caller tracks that separately).
 *
 * Known limitation, by design: a grammared-but-wrong language (for example a
 * note stored as `javascript` whose content is Python) is NOT auto-corrected;
 * the user's dropdown choice is authoritative.
 */
export function shouldApplyDetection(
  stored: string,
  detected: string,
  source: string,
  hasGrammar: (language: string) => boolean
): boolean {
  if (stored === detected) return false
  if (!hasGrammar(detected)) return false
  if (stored === 'plaintext' || stored === '') return true
  if (!hasGrammar(stored)) return true
  if (stored === 'json' && !isValidJson(source)) return true
  return false
}
