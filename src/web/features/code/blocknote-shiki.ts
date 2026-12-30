/**
 * Hands RTWiki's Shiki instance to BlockNote, so the Rich Editor's code blocks and
 * the Markdown preview's code fences are highlighted by the same engine.
 *
 * ## Why this is a thin adapter and not a second integration
 *
 * The audit found BlockNote **already** has the integration, but that it is
 * **opt-in and off by default**. `@blocknote/core/extensions` exports
 * `SyntaxHighlightingExtension`, and its own documentation states it plainly:
 *
 * > Highlighting is opt-in: the user adds this extension to the editor's
 * > `extensions` (configured with a `createHighlighter`) to enable it. When it's
 * > absent, content renders as plain text.
 *
 * RTWiki added no such extension, so code blocks in the Rich Editor were plain
 * text. That is the whole reason this file exists — the capability was present and
 * unused, not missing.
 *
 * ## Why one engine, not two
 *
 * The callback returns the **same** `HighlighterCore` instance
 * ({@link getHighlighter}) that the Markdown path calls `codeToHtml` on. So both
 * surfaces share one set of parsed grammars, one theme pair, and one alias table
 * (`code-registry.ts`). Two `createHighlighter` calls would mean two grammar sets
 * in memory and, worse, the possibility that the same fence renders differently in
 * the two surfaces — which is the specific outcome §7 and §10 of the task forbid.
 *
 * ## Why the callback is created, not exported
 *
 * `useCreateBlockNote` is memoised for the life of the page, so the value passed
 * into `extensions` must keep a stable identity across renders. A factory gives
 * the call site something to memoise; a module-level constant would hide that
 * requirement from whoever edits the call next.
 */
import { SyntaxHighlightingExtension } from '@blocknote/core/extensions'
import type { HighlighterGeneric } from '@shikijs/types'
import type { LanguageInput } from 'shiki/core'
import { CODE_LANGUAGES, resolveCodeLanguage } from './code-registry.js'
import { ensureAllCodeThemes, getHighlighter, loadCodeLanguage } from './shiki-service.js'

const LANG_NORMALIZING_METHODS = new Set([
  'codeToTokens',
  'codeToTokensBase',
  'codeToTokensWithThemes',
  'codeToHtml'
])

/**
 * Adapts RTWiki's application-owned `HighlighterCore` singleton to the public
 * `HighlighterGeneric` surface expected by BlockNote's `SyntaxHighlightingExtension`:
 * - Pre-loads both light and dark themes so BlockNote's dual-theme lookup succeeds.
 * - Resolves string language names and aliases (`js`, `jsx`, `ts`, `tsx`, `sh`, etc.)
 *   through `CODE_LANGUAGES` in `loadLanguage`, `getLoadedLanguages`, and `codeToTokens*`
 *   so Rich Editor code blocks have full parity with Markdown code fences.
 * - Treats `dispose()` as a no-op because RTWiki owns the shared engine lifetime at
 *   application scope; individual editors must never destroy the shared highlighter.
 */
export async function createBlockNoteHighlighter(): Promise<HighlighterGeneric<never, never>> {
  const highlighter = await getHighlighter()
  await ensureAllCodeThemes()

  const loadedRawAliases = new Set<string>()

  const adapter = new Proxy(highlighter, {
    get(target, prop, receiver) {
      if (prop === 'loadLanguage') {
        return async (...langs: Array<string | LanguageInput>): Promise<void> => {
          for (const lang of langs) {
            if (typeof lang === 'string') {
              await loadCodeLanguage(lang)
              loadedRawAliases.add(lang)
            } else {
              await target.loadLanguage(lang)
            }
          }
        }
      }
      if (prop === 'getLoadedLanguages') {
        return (): string[] => {
          const loaded = new Set(target.getLoadedLanguages())
          for (const entry of CODE_LANGUAGES) {
            if (loaded.has(entry.id)) {
              for (const alias of entry.aliases) {
                loaded.add(alias)
              }
            }
          }
          for (const raw of loadedRawAliases) {
            const canonical = resolveCodeLanguage(raw)
            if (canonical && loaded.has(canonical)) {
              loaded.add(raw)
            }
          }
          return [...loaded]
        }
      }
      if (typeof prop === 'string' && LANG_NORMALIZING_METHODS.has(prop)) {
        const fn = Reflect.get(target, prop, receiver) as (
          code: string,
          options: Record<string, unknown>
        ) => unknown
        return (code: string, options: Record<string, unknown>) => {
          const rawLang = options?.lang
          if (typeof rawLang === 'string') {
            const canonical = resolveCodeLanguage(rawLang)
            if (canonical && canonical !== rawLang) {
              return fn.call(target, code, { ...options, lang: canonical })
            }
          }
          return fn.call(target, code, options)
        }
      }
      if (prop === 'dispose') {
        return () => {
          // Application-owned shared singleton: individual editors must not dispose it.
        }
      }
      const value = Reflect.get(target, prop, receiver)
      return typeof value === 'function' ? value.bind(target) : value
    }
  })

  return adapter as unknown as HighlighterGeneric<never, never>
}

/**
 * The BlockNote extension that turns on syntax highlighting, wired to RTWiki's
 * shared fine-grained Shiki engine.
 */
export function createSyntaxHighlightingExtension() {
  return SyntaxHighlightingExtension({
    createHighlighter: createBlockNoteHighlighter
  })
}
