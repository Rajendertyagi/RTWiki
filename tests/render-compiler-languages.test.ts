import { beforeAll, describe, expect, it } from 'bun:test'
import { init } from 'oxbox'
import { transformRenderSource } from '../src/web/features/render-note/compiler-transform.js'

/**
 * The Render compiler covers the two supported OXC modes, chosen explicitly:
 * JSX (JavaScript + React JSX) and TSX (TypeScript + React JSX). It never
 * guesses: a syntax error is reported as one. Declaration-only `dts` is not
 * executable and is not a mode.
 */
describe('render compiler language modes', () => {
  beforeAll(async () => {
    await init()
  })

  it('compiles plain script-style JavaScript in JSX mode', () => {
    const result = transformRenderSource('function f() { return 1 } f()', 'jsx')
    expect(result.ok).toBe(true)
  })

  it('compiles module-style JavaScript in JSX mode', () => {
    const result = transformRenderSource(
      'export default function App() { return <div className="a">hi</div> }',
      'jsx'
    )
    expect(result.ok).toBe(true)
    if (result.ok) expect(result.code).toContain('jsx-runtime')
  })

  it('compiles TypeScript by stripping annotations in TSX mode', () => {
    const result = transformRenderSource(
      'type P = { n: number }\nexport default function App({ n }: P) { const xs: number[] = [n]; return <div>{xs[0]}</div> }',
      'tsx'
    )
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.code).not.toContain('type P')
      expect(result.code).toContain('jsx-runtime')
    }
  })

  it('reports TypeScript syntax as an error in JSX mode (no guessing)', () => {
    const result = transformRenderSource('const x: number = 1', 'jsx')
    expect(result.ok).toBe(false)
  })

  it('reports genuinely invalid source as an error in both modes', () => {
    for (const language of ['jsx', 'tsx'] as const) {
      const result = transformRenderSource('export default function () { return <div>', language)
      expect(result.ok).toBe(false)
      if (!result.ok) expect(result.error.length).toBeGreaterThan(0)
    }
  })
})
