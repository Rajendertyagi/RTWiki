import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete'

/**
 * DOM-typed completion for JavaScript/TypeScript editors.
 *
 * The names come from TypeScript's own `lib.dom.d.ts`, extracted at build time
 * (`scripts/build-dom-completion.ts`) and shipped as one lazy chunk
 * (~30 KB gzip). This replaces the planned runtime TypeScript language service:
 * the service would ship the whole compiler (multiple MB, far over the plan's
 * 500 KB budget), and TypeScript 7's JS API differs from the 5.x service that
 * `@typescript/vfs` targets. Names are what completion needs; the type checker
 * is not.
 *
 * Failure is not an error: if the dataset cannot load, the source resolves
 * `null` and the editor keeps CodeMirror's local completion.
 */

/** Cap on returned options so a broad prefix cannot flood the popup. */
const MAX_OPTIONS = 200

let namesPromise: Promise<readonly string[]> | null = null

function loadNames(): Promise<readonly string[]> {
  namesPromise ??= import('./dom-completion-data.js')
    .then((module) => module.DOM_COMPLETION_NAMES)
    .catch(() => [] as readonly string[])
  return namesPromise
}

/** Exact-case prefix first, then case-insensitive, then shortest, then A-Z. */
function rank(name: string, prefix: string): number {
  if (prefix.length === 0) return 0
  if (name.startsWith(prefix)) return 0
  if (name.toLowerCase().startsWith(prefix.toLowerCase())) return 1
  return 2
}

export async function domCompletionSource(
  context: CompletionContext
): Promise<CompletionResult | null> {
  const word = context.matchBefore(/[\w$]+/)
  if (!word && !context.explicit) return null
  const prefix = word?.text ?? ''
  const names = await loadNames()
  const matched = names
    .filter((name) => prefix === '' || name.toLowerCase().startsWith(prefix.toLowerCase()))
    .sort((a, b) => rank(a, prefix) - rank(b, prefix) || a.length - b.length || a.localeCompare(b))
    .slice(0, MAX_OPTIONS)
  if (matched.length === 0) return null
  return {
    from: word ? word.from : context.pos,
    options: matched.map((name) => ({
      label: name,
      // Capitalised names are DOM interfaces/types; the rest are globals and members.
      type: /^[A-Z]/.test(name) ? 'class' : 'property'
    })),
    validFor: /^[\w$]*$/
  }
}
