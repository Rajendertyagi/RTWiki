import { describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { extractDomNames, findLibDom, OUTPUT_PATH } from '../scripts/build-dom-completion.js'
import { DOM_COMPLETION_NAMES } from '../src/web/features/code/dom-completion-data.js'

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
})
