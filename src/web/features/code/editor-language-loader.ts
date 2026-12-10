import { LanguageDescription, LanguageSupport, StreamLanguage } from '@codemirror/language'
import type { Extension } from '@codemirror/state'
import { debugLog } from '../../diagnostics/debug-log.js'
import { CODE_LANGUAGES } from './code-registry.js'

/**
 * The one lazy CodeMirror grammar catalogue, shared by every editing surface:
 * Code Notes, the HTML/JSX source panes and Markdown fenced code blocks.
 *
 * ## Why this module exists
 *
 * `CODE_LANGUAGES` is the single registry of languages the app accepts, but
 * CodeMirror grammars are separate packages. This module is the only place
 * that decides which grammar backs a registry id, and every grammar is a
 * dynamic `import()`: nothing is downloaded or parsed until a note (or a fence)
 * actually uses that language. Startup bundle size is therefore unchanged.
 *
 * ## Official packages only
 *
 * JSON is `@codemirror/lang-json` (with a real `JSON.parse` linter). The rest
 * that have no dedicated `@codemirror/lang-*` package use
 * `@codemirror/legacy-modes` through `StreamLanguage.define` from
 * `@codemirror/language`. Those modes colour tokens but provide no structural
 * folding/completion; a native grammar can replace one entry later without
 * touching any caller.
 *
 * ## Failure is not an error
 *
 * A grammar that fails to load resolves `null` and is logged; the editor falls
 * back to plain-text editing. A note is never withheld because its highlighter
 * is unavailable.
 */

type GrammarLoader = () => Promise<LanguageSupport>

/**
 * Grammar per registry id. Covers all 12 `CODE_LANGUAGES` ids plus `xml`,
 * which is not a registry member but is a useful extra for fenced blocks.
 */
const grammarLoaders: Readonly<Record<string, GrammarLoader>> = {
  javascript: async () => (await import('@codemirror/lang-javascript')).javascript(),
  typescript: async () =>
    (await import('@codemirror/lang-javascript')).javascript({ typescript: true }),
  html: async () => (await import('@codemirror/lang-html')).html(),
  css: async () => (await import('@codemirror/lang-css')).css(),
  // Deliberately without `codeLanguages`: a Markdown fence inside Markdown
  // must not build the full fenced-language list recursively.
  markdown: async () => (await import('@codemirror/lang-markdown')).markdown(),
  json: async () => (await import('@codemirror/lang-json')).json(),
  python: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/python')).python)
    ),
  yaml: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/yaml')).yaml)
    ),
  bash: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/shell')).shell)
    ),
  sql: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/sql')).standardSQL)
    ),
  java: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/clike')).java)
    ),
  csharp: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/clike')).csharp)
    ),
  xml: async () =>
    new LanguageSupport(
      StreamLanguage.define((await import('@codemirror/legacy-modes/mode/xml')).xml)
    )
}

/** The grammar names the shared editor handles without the lazy loader. */
const NATIVE_EDITOR_LANGUAGES = new Set([
  'html',
  'css',
  'javascript',
  'typescript',
  'jsx',
  'tsx',
  'markdown',
  'plaintext'
])

/** True when `id` has an editor grammar (native or lazily loadable). */
export function hasEditorLanguage(id: string): boolean {
  return NATIVE_EDITOR_LANGUAGES.has(id) || id in grammarLoaders
}

const cache = new Map<string, Promise<LanguageSupport | null>>()

/**
 * Loads (once) the grammar for a registry id, or resolves `null` for an
 * unknown id or a failed load. The promise is cached so concurrent callers
 * share one download; a failure is evicted so a later attempt can retry.
 */
export function loadLanguageSupport(id: string): Promise<LanguageSupport | null> {
  const cached = cache.get(id)
  if (cached) return cached
  const loader = grammarLoaders[id]
  if (!loader) return Promise.resolve(null)
  const pending = loader()
    .catch(() => {
      debugLog('editor', 'editor_language_load_failed', {
        code: id.replace(/[^A-Za-z0-9_-]/g, '_').slice(0, 64)
      })
      return null
    })
    .then((support) => {
      if (support === null) cache.delete(id)
      return support
    })
  cache.set(id, pending)
  return pending
}

/**
 * The editor extension for a registry id: the grammar, plus JSON's real
 * syntax-error linter and gutter. Returns `null` for an unknown id.
 */
export async function loadEditorLanguage(id: string): Promise<Extension | null> {
  const support = await loadLanguageSupport(id)
  if (support === null) return null
  if (id === 'json') {
    const [{ jsonParseLinter }, { linter, lintGutter }] = await Promise.all([
      import('@codemirror/lang-json'),
      import('@codemirror/lint')
    ])
    return [support, linter(jsonParseLinter()), lintGutter()]
  }
  return support
}

/** A grammar-less language for the failure fallback: editable, no colours. */
const plainTextSupport = new LanguageSupport(
  StreamLanguage.define({
    token(stream) {
      stream.skipToEnd()
      return null
    }
  })
)

/**
 * Fence-specific grammar.
 *
 * `jsx`/`tsx` fence info strings canonicalize through the registry to
 * `javascript`/`typescript`, so the JSX flag must be chosen here or JSX inside a
 * fence would be mis-highlighted. Fenced blocks only: Code Note editing keeps
 * its own native grammar choices in `use-codemirror.ts`.
 */
async function loadFenceLanguage(id: string): Promise<LanguageSupport> {
  try {
    if (id === 'javascript') {
      return (await import('@codemirror/lang-javascript')).javascript({ jsx: true })
    }
    if (id === 'typescript') {
      return (await import('@codemirror/lang-javascript')).javascript({
        typescript: true,
        jsx: true
      })
    }
    return (await loadLanguageSupport(id)) ?? plainTextSupport
  } catch {
    return plainTextSupport
  }
}

/**
 * Lazy language descriptions for Markdown fenced code blocks, derived from
 * the one registry so a new `CODE_LANGUAGES` entry needs no second list.
 * `@codemirror/language-data` is deliberately not installed.
 */
export const EDITOR_LANGUAGES: readonly LanguageDescription[] = CODE_LANGUAGES.filter(
  (entry) => entry.id in grammarLoaders
).map((entry) =>
  LanguageDescription.of({
    name: entry.label,
    alias: [...entry.aliases],
    extensions: [entry.id],
    load: async () => loadFenceLanguage(entry.id)
  })
)

/**
 * Metadata for every language a Markdown fence may name: the union of the
 * lazy grammar catalogue's ids and the `CODE_LANGUAGES` registry ids,
 * deduped by id and sorted by id.
 *
 * Pure metadata — this reads only the catalogue's keys and the registry's
 * data, so it imports and loads no grammar. That is what lets fence-language
 * completion offer suggestions without downloading every grammar up front.
 * `xml` is included even though it is not a registry member, because the
 * catalogue can highlight it; its label falls back to its id and it has no
 * aliases.
 */
export function listFenceLanguages(): Array<{
  id: string
  label: string
  aliases: readonly string[]
}> {
  const registryById = new Map<string, (typeof CODE_LANGUAGES)[number]>()
  for (const entry of CODE_LANGUAGES) registryById.set(entry.id, entry)
  const byId = new Map<string, { id: string; label: string; aliases: readonly string[] }>()
  for (const id of Object.keys(grammarLoaders)) {
    const entry = registryById.get(id)
    byId.set(id, {
      id,
      label: entry?.label ?? id,
      aliases: entry ? [...entry.aliases] : []
    })
  }
  for (const entry of CODE_LANGUAGES) {
    if (!byId.has(entry.id)) {
      byId.set(entry.id, { id: entry.id, label: entry.label, aliases: [...entry.aliases] })
    }
  }
  return [...byId.values()].sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
}
