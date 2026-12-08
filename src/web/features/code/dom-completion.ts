import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete'
import { syntaxTree } from '@codemirror/language'
import type { EditorState } from '@codemirror/state'

/**
 * DOM completion for JavaScript/TypeScript editors.
 *
 * The data comes from TypeScript's own `lib.dom.d.ts`, extracted at build
 * time (`scripts/build-dom-completion.ts`) and shipped as one lazy chunk
 * (~75 KB gzip). This replaces the planned runtime TypeScript language
 * service: the service would ship the whole compiler (multiple MB, far over
 * the plan's 500 KB budget), and TypeScript 7's JS API differs from the 5.x
 * service that `@typescript/vfs` targets.
 *
 * Completion is receiver-aware for known globals: `document.` resolves
 * through the `document -> Document` global type to Document's members
 * (including inherited ones, expanded through the interface extends map),
 * ranked ahead of the flat name list. An unresolved receiver (`el.`) offers
 * nothing from this source (CodeMirror's local source still applies) —
 * there is no variable type inference. Inside strings and comments this
 * source offers nothing.
 *
 * Failure is not an error: if the dataset cannot load, the source resolves
 * `null` and the editor keeps CodeMirror's local completion.
 */

/** Cap on returned options so a broad prefix cannot flood the popup. */
const MAX_OPTIONS = 200

export interface DomCompletionData {
  readonly names: readonly string[]
  readonly globalTypes: Readonly<Record<string, string>>
  readonly members: Readonly<Record<string, readonly string[]>>
  readonly extends: Readonly<Record<string, readonly string[]>>
}

const EMPTY_DATA: DomCompletionData = { names: [], globalTypes: {}, members: {}, extends: {} }

let dataPromise: Promise<DomCompletionData> | null = null

function loadData(): Promise<DomCompletionData> {
  dataPromise ??= import('./dom-completion-data.js')
    .then((module) => ({
      names: module.DOM_COMPLETION_NAMES,
      globalTypes: module.DOM_GLOBAL_TYPES,
      members: module.DOM_INTERFACE_MEMBERS,
      extends: module.DOM_INTERFACE_EXTENDS
    }))
    .catch(() => EMPTY_DATA)
  return dataPromise
}

/** Exact-case prefix first, then case-insensitive, then shortest, then A-Z. */
function rank(name: string, prefix: string): number {
  if (prefix.length === 0) return 0
  if (name.startsWith(prefix)) return 0
  if (name.toLowerCase().startsWith(prefix.toLowerCase())) return 1
  return 2
}

function byRank(prefix: string): (a: string, b: string) => number {
  return (a, b) => rank(a, prefix) - rank(b, prefix) || a.length - b.length || a.localeCompare(b)
}

export interface ReceiverChain {
  /** Identifier segments before the final dot, e.g. `window.document` -> [window, document]. */
  readonly segments: readonly string[]
  /** The partial identifier after the final dot (may be empty). */
  readonly prefix: string
}

/**
 * Parses a receiver chain ending at the cursor from the text before it.
 * Returns null when there is no dot chain (plain identifier completion).
 */
export function parseReceiverChain(before: string): ReceiverChain | null {
  const match = before.match(/([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)\.([\w$]*)$/)
  if (!match) return null
  return { segments: match[1].split('.'), prefix: match[2] }
}

/**
 * Resolves a receiver chain to a DOM interface name through the global type
 * map. Only the last segment counts (`window.document.` -> Document,
 * `document.` -> Document): an unknown last segment (`document.body.`)
 * resolves to null, and the source then offers nothing for that chain
 * rather than wrongly offering another segment's members.
 */
export function resolveReceiverType(
  segments: readonly string[],
  globalTypes: Readonly<Record<string, string>>
): string | null {
  const last = segments[segments.length - 1]
  return last ? (globalTypes[last] ?? null) : null
}

/**
 * Expands an interface to all its members (own first, then inherited through
 * the extends map, depth-first in declared order), mapping each member to
 * the interface that declares it. Cycle-safe.
 */
export function expandReceiverMembers(
  typeName: string,
  members: Readonly<Record<string, readonly string[]>>,
  extendsMap: Readonly<Record<string, readonly string[]>>
): ReadonlyMap<string, string> {
  const result = new Map<string, string>()
  const visited = new Set<string>()
  const visit = (name: string): void => {
    if (visited.has(name)) return
    visited.add(name)
    for (const member of members[name] ?? []) {
      if (!result.has(member)) result.set(member, name)
    }
    for (const parent of extendsMap[name] ?? []) visit(parent)
  }
  visit(typeName)
  return result
}

/**
 * Whether the cursor sits inside a string, template string, or comment.
 * DOM names offered there are noise — the reader is writing prose or a
 * literal, not a member access.
 */
export function isInStringOrComment(state: EditorState, pos: number): boolean {
  let node: ReturnType<typeof syntaxTree>['topNode'] | null = syntaxTree(state).resolveInner(
    pos,
    -1
  )
  while (node) {
    if (/String|Comment/.test(node.name)) return true
    node = node.parent
  }
  return false
}

export async function domCompletionSource(
  context: CompletionContext
): Promise<CompletionResult | null> {
  if (isInStringOrComment(context.state, context.pos)) return null
  const word = context.matchBefore(/[\w$]+/)
  const tailStart = Math.max(0, context.pos - 256)
  const chain = parseReceiverChain(context.state.doc.sliceString(tailStart, context.pos))
  // A bare receiver dot (`document.`) has no word character yet: still offer
  // members for it. Without a chain and without an explicit trigger, stay out.
  if (!word && !context.explicit && !chain) return null
  const prefix = word?.text ?? ''
  const data = await loadData()
  if (data.names.length === 0) return null

  // Receiver-aware path: `document.cre` offers Document members only.
  if (chain) {
    const typeName = resolveReceiverType(chain.segments, data.globalTypes)
    if (!typeName) {
      // Unresolved receiver (`el.`, `document.body.`): offering the flat
      // global list here would suggest names that are not members of
      // anything the reader wrote. Stay out and let CodeMirror's local
      // source complete document identifiers instead.
      return null
    }
    const expanded = expandReceiverMembers(typeName, data.members, data.extends)
    const matched = [...expanded.keys()]
      .filter(
        (name) => chain.prefix === '' || name.toLowerCase().startsWith(chain.prefix.toLowerCase())
      )
      .sort(byRank(chain.prefix))
      .slice(0, MAX_OPTIONS)
    if (matched.length === 0) return null
    return {
      from: word ? word.from : context.pos,
      options: matched.map((name) => ({
        label: name,
        detail: expanded.get(name),
        type: /^[A-Z]/.test(name) ? 'class' : 'property'
      })),
      validFor: /^[\w$]*$/
    }
  }

  const matched = data.names
    .filter((name) => prefix === '' || name.toLowerCase().startsWith(prefix.toLowerCase()))
    .sort(byRank(prefix))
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
