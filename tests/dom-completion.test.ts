import { describe, expect, it } from 'bun:test'
import { readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import {
  extractDomGlobalTypes,
  extractDomInterfaces,
  extractDomNames,
  findLibDom,
  OUTPUT_PATH
} from '../scripts/build-dom-completion.js'
import {
  expandReceiverMembers,
  parseReceiverChain,
  resolveReceiverType
} from '../src/web/features/code/dom-completion.js'
import {
  DOM_COMPLETION_NAMES,
  DOM_GLOBAL_TYPES,
  DOM_INTERFACE_EXTENDS,
  DOM_INTERFACE_MEMBERS
} from '../src/web/features/code/dom-completion-data.js'

/**
 * The DOM completion dataset: real names, bounded size, and in sync with the
 * installed TypeScript's lib.dom.d.ts.
 */
describe('DOM completion dataset', () => {
  it('contains the names a developer actually reaches for', () => {
    for (const name of [
      'document',
      'window',
      'addEventListener',
      'querySelector',
      'requestAnimationFrame',
      'HTMLDataListElement',
      'MediaKeySystemAccess',
      // Optional-only members: these appear as `once?: boolean` etc. and were
      // missed before the extraction regex accepted `name?:` / `name?(`.
      'once',
      'passive'
    ]) {
      expect(DOM_COMPLETION_NAMES, name).toContain(name)
    }
  })

  it('is sorted, unique and free of private noise', () => {
    expect(new Set(DOM_COMPLETION_NAMES).size).toBe(DOM_COMPLETION_NAMES.length)
    expect(DOM_COMPLETION_NAMES.every((name) => /^[A-Za-z$][\w$]*$/.test(name))).toBe(true)
    const sorted = [...DOM_COMPLETION_NAMES].sort((a, b) => a.localeCompare(b))
    expect(DOM_COMPLETION_NAMES).toEqual(sorted)
  })

  it('stays small enough for the lazy-chunk budget', () => {
    // 6467 names at the time of writing; a TS upgrade may move this slightly.
    expect(DOM_COMPLETION_NAMES.length).toBeGreaterThan(1000)
    expect(DOM_COMPLETION_NAMES.length).toBeLessThan(20_000)
  })

  it('is in sync with the installed lib.dom.d.ts', () => {
    const source = readFileSync(findLibDom(join(process.cwd(), 'node_modules')), 'utf8')
    expect(extractDomNames(source)).toEqual([...DOM_COMPLETION_NAMES])
  })

  it('documents the generated output path in the source tree', () => {
    expect(OUTPUT_PATH).toBe(join('src', 'web', 'features', 'code', 'dom-completion-data.ts'))
  })

  it('stays under the 500 KB raw budget including receiver data', () => {
    // The budget is 500 KB gzip for the lazy chunk; the raw file is well
    // under it, so gzip is too by a wide margin.
    expect(statSync(join(process.cwd(), OUTPUT_PATH)).size).toBeLessThan(500_000)
  })

  it('carries receiver data: global types and per-interface members', () => {
    expect(DOM_GLOBAL_TYPES.document).toBe('Document')
    expect(DOM_GLOBAL_TYPES.window).toBe('Window')
    expect(DOM_GLOBAL_TYPES.localStorage).toBe('Storage')
    expect(DOM_INTERFACE_MEMBERS.Document).toContain('createElement')
    expect(DOM_INTERFACE_MEMBERS.Node).toContain('appendChild')
    expect(DOM_INTERFACE_EXTENDS.Document).toContain('Node')
  })

  it('is in sync with the installed lib.dom.d.ts for receiver data too', () => {
    const source = readFileSync(findLibDom(join(process.cwd(), 'node_modules')), 'utf8')
    const interfaces = extractDomInterfaces(source)
    expect(interfaces.members).toEqual({ ...DOM_INTERFACE_MEMBERS })
    expect(interfaces.extends).toEqual({ ...DOM_INTERFACE_EXTENDS })
    expect(extractDomGlobalTypes(source)).toEqual({ ...DOM_GLOBAL_TYPES })
  })
})

describe('DOM interface extraction', () => {
  const source = [
    'interface EventTarget {',
    '    addEventListener(type: string): void;',
    '}',
    'interface Node extends EventTarget {',
    '    appendChild(child: Node): Node;',
    '    readonly nodeName: string;',
    '}',
    'interface Document extends Node {',
    '    createElement(tag: string): Element;',
    '    optionalThing?: boolean;',
    '        parameterName: string;',
    '}',
    'declare var document: Document;',
    'declare var localStorage: Storage;',
    'declare var _hidden: Document;'
  ].join('\n')

  it('collects own members including optional ones, without parameter names', () => {
    const { members } = extractDomInterfaces(source)
    expect(members.Document).toEqual(['createElement', 'optionalThing'])
    expect(members.Node).toEqual(['appendChild', 'nodeName'])
    expect(members.EventTarget).toEqual(['addEventListener'])
  })

  it('records direct parents in declared order', () => {
    expect(extractDomInterfaces(source).extends).toEqual({
      Document: ['Node'],
      Node: ['EventTarget']
    })
  })

  it('maps globals to plain-identifier types and drops private names', () => {
    expect(extractDomGlobalTypes(source)).toEqual({ document: 'Document', localStorage: 'Storage' })
  })
})

describe('receiver-aware completion helpers', () => {
  it('parses a receiver chain and its prefix', () => {
    expect(parseReceiverChain('document.ad')).toEqual({ segments: ['document'], prefix: 'ad' })
    expect(parseReceiverChain('window.document.')).toEqual({
      segments: ['window', 'document'],
      prefix: ''
    })
    expect(parseReceiverChain('const x = document.createElement(')).toBeNull()
    expect(parseReceiverChain('plainIdentifier')).toBeNull()
  })

  it('resolves the last known-global segment only', () => {
    const globals = { document: 'Document', window: 'Window' }
    expect(resolveReceiverType(['document'], globals)).toBe('Document')
    expect(resolveReceiverType(['window', 'document'], globals)).toBe('Document')
    expect(resolveReceiverType(['el'], globals)).toBeNull()
    // Unknown last segment in a multi-segment chain must not wrongly
    // resolve to the first segment's type.
    expect(resolveReceiverType(['document', 'body'], globals)).toBeNull()
    expect(resolveReceiverType(['window', 'foo'], globals)).toBeNull()
  })

  it('expands inherited members with their declaring interface, cycle-safe', () => {
    const expanded = expandReceiverMembers(
      'Document',
      {
        Document: ['createElement'],
        Node: ['appendChild'],
        EventTarget: ['addEventListener']
      },
      { Document: ['Node'], Node: ['EventTarget'], EventTarget: ['Document'] }
    )
    expect(expanded.get('createElement')).toBe('Document')
    expect(expanded.get('appendChild')).toBe('Node')
    expect(expanded.get('addEventListener')).toBe('EventTarget')
    expect(expanded.size).toBe(3)
  })

  it('resolves real globals against the committed dataset', () => {
    const typeName = resolveReceiverType(['document'], DOM_GLOBAL_TYPES)
    expect(typeName).toBe('Document')
    const expanded = expandReceiverMembers(
      typeName as string,
      DOM_INTERFACE_MEMBERS,
      DOM_INTERFACE_EXTENDS
    )
    expect(expanded.has('createElement')).toBe(true)
    expect(expanded.has('addEventListener')).toBe(true)
    expect(expanded.has('appendChild')).toBe(true)
    expect(expanded.has('MediaKeySystemAccess')).toBe(false)
  })
})
