/**
 * Generates the DOM completion dataset from TypeScript's own `lib.dom.d.ts`.
 *
 * Why extraction instead of a runtime TypeScript language service: the service
 * would ship the whole compiler into the browser (multiple MB, far over the
 * plan's 500 KB budget), and TypeScript 7's JS API differs from the 5.x service
 * `@typescript/vfs` was written for. The names are what completion needs; the
 * type checker is not. TypeScript is a devDependency, so this costs nothing at
 * runtime, and the generated file is one small lazy chunk.
 *
 * Run with: bun scripts/build-dom-completion.ts
 */
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

export const OUTPUT_PATH = join('src', 'web', 'features', 'code', 'dom-completion-data.ts')

/**
 * TypeScript 7 ships its lib files in a platform package
 * (`@typescript/typescript-<platform>/lib`), older versions in `typescript/lib`.
 * Resolve whichever exists rather than pinning one layout.
 */
export function findLibDom(modulesDir = 'node_modules'): string {
  const direct = join(modulesDir, 'typescript', 'lib', 'lib.dom.d.ts')
  if (existsSync(direct)) return direct
  const scoped = join(modulesDir, '@typescript')
  if (existsSync(scoped)) {
    for (const pkg of readdirSync(scoped).sort()) {
      const candidate = join(scoped, pkg, 'lib', 'lib.dom.d.ts')
      if (existsSync(candidate)) return candidate
    }
  }
  throw new Error('lib.dom.d.ts not found: TypeScript is not installed')
}

/** Syntax words that are not completable members. */
const NOISE = new Set(['new', 'prototype'])

function isCompletable(name: string): boolean {
  return !name.startsWith('_') && !NOISE.has(name)
}

/** Extracts every completable DOM name from lib.dom.d.ts source text. */
export function extractDomNames(source: string): string[] {
  const names = new Set<string>()

  // Type names: `interface Foo {`, `type Bar =`.
  for (const match of source.matchAll(/^(?:interface|type) ([A-Za-z_$][\w$]*)/gm)) {
    names.add(match[1])
  }
  // Interface members at exactly one indent level (method names and
  // properties, including OPTIONAL members written `name?:` / `name?(`).
  // Deeper lines are parameter names and nested signatures, not members.
  for (const match of source.matchAll(/^ {4}(?:readonly )?([A-Za-z_$][\w$]*)\??\s*[(:<]/gm)) {
    names.add(match[1])
  }
  // Global values and functions: `declare var document: Document;`.
  for (const match of source.matchAll(/^declare (?:var|function|const) ([A-Za-z_$][\w$]*)/gm)) {
    names.add(match[1])
  }

  return [...names].filter(isCompletable).sort((a, b) => a.localeCompare(b))
}

export interface DomInterfaceData {
  /** Interface name -> its OWN members (not inherited), sorted. */
  readonly members: Readonly<Record<string, readonly string[]>>
  /** Interface name -> its direct parents from `extends`, in declared order. */
  readonly extends: Readonly<Record<string, readonly string[]>>
}

/**
 * Extracts per-interface own members and direct parents, for receiver-aware
 * completion (`document.` -> Document's members, including inherited ones
 * resolved at runtime through the extends map). Line-based state machine:
 * an interface block opens at column 0 and closes at the next column-0 `}`.
 */
export function extractDomInterfaces(source: string): DomInterfaceData {
  const members = new Map<string, Set<string>>()
  const parents = new Map<string, string[]>()
  let current: string | null = null

  for (const line of source.split('\n')) {
    if (current === null) {
      const open = line.match(/^interface ([A-Za-z_$][\w$]*)(?: extends ([^{]+))? \{/)
      if (open) {
        current = open[1]
        if (!members.has(current)) members.set(current, new Set())
        const parentList = (open[2] ?? '')
          .split(',')
          .map((part) => part.trim())
          .filter((part) => /^[A-Za-z_$][\w$]*$/.test(part) && isCompletable(part))
        if (parentList.length > 0) parents.set(current, parentList)
      }
      continue
    }
    if (line === '}') {
      current = null
      continue
    }
    const member = line.match(/^ {4}(?:readonly )?([A-Za-z_$][\w$]*)\??\s*[(:<]/)
    if (member && isCompletable(member[1])) {
      members.get(current)?.add(member[1])
    }
  }

  const sortedMembers: Record<string, readonly string[]> = {}
  for (const name of [...members.keys()].sort((a, b) => a.localeCompare(b))) {
    sortedMembers[name] = [...(members.get(name) ?? [])].sort((a, b) => a.localeCompare(b))
  }
  const sortedParents: Record<string, readonly string[]> = {}
  for (const name of [...parents.keys()].sort((a, b) => a.localeCompare(b))) {
    sortedParents[name] = parents.get(name) ?? []
  }
  return { members: sortedMembers, extends: sortedParents }
}

/**
 * Extracts global name -> type name from `declare var document: Document;`
 * lines whose type is a plain identifier. This is the receiver map:
 * `document.` resolves through Document, `localStorage.` through Storage.
 */
export function extractDomGlobalTypes(source: string): Readonly<Record<string, string>> {
  const globals: Record<string, string> = {}
  for (const match of source.matchAll(/^declare var ([A-Za-z_$][\w$]*): ([A-Za-z_$][\w$]*)/gm)) {
    if (isCompletable(match[1])) globals[match[1]] = match[2]
  }
  const sorted: Record<string, string> = {}
  for (const name of Object.keys(globals).sort((a, b) => a.localeCompare(b))) {
    sorted[name] = globals[name]
  }
  return sorted
}

if (import.meta.main) {
  const source = readFileSync(findLibDom(), 'utf8')
  const names = extractDomNames(source)
  const interfaces = extractDomInterfaces(source)
  const globalTypes = extractDomGlobalTypes(source)
  const body = `// GENERATED by scripts/build-dom-completion.ts from TypeScript's lib.dom.d.ts.
// Do not edit by hand; rerun the script after a TypeScript upgrade.
export const DOM_COMPLETION_NAMES: readonly string[] = ${JSON.stringify(names)}
export const DOM_GLOBAL_TYPES: Readonly<Record<string, string>> = ${JSON.stringify(globalTypes)}
export const DOM_INTERFACE_MEMBERS: Readonly<Record<string, readonly string[]>> = ${JSON.stringify(interfaces.members)}
export const DOM_INTERFACE_EXTENDS: Readonly<Record<string, readonly string[]>> = ${JSON.stringify(interfaces.extends)}
`
  writeFileSync(OUTPUT_PATH, body)
  console.log(
    `wrote ${names.length} DOM names, ${Object.keys(interfaces.members).length} interfaces, ${Object.keys(globalTypes).length} global types to ${OUTPUT_PATH}`
  )
}
