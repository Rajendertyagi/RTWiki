import { beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import {
  adaptDiagramSvgForDark,
  svgHasWhiteFullCanvasBackground
} from '../src/web/features/rich-editor/blocks/diagram-dark-adapt.js'
import {
  __resetDiagramSvgCacheForTests,
  __setGraphvizWorkerHostForTests,
  GraphvizWorkerHost,
  type GraphvizWorkerLike,
  renderDiagramSvg
} from '../src/web/features/rich-editor/blocks/diagram-render.js'
import type { GraphvizWorkerRequest } from '../src/web/features/rich-editor/blocks/graphviz-worker.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * ADR-051 dark adaptation: measured-palette mapping, luminance fallback,
 * element-awareness, user-colour preservation, idempotence, background
 * removal, and the dispatcher's cache contract (sanitized pre-remap SVG is
 * cached; the remap runs on return). Fixtures mirror the measured official
 * `@viz-js/viz` / `@plantuml/core` output shapes documented in
 * `diagram-dark-adapt.ts`.
 */

beforeAll(() => {
  const dom = sharedDom()
  const globals = globalThis as unknown as Record<string, unknown>
  globals.DOMParser = dom.window.DOMParser
  globals.XMLSerializer = dom.window.XMLSerializer
})

const SVG_NS = 'xmlns="http://www.w3.org/2000/svg"'

/** Graphviz-shaped: white polygon canvas, implicit-black text, black ink. */
const VIZ_SVG = `<svg ${SVG_NS} width="411pt" height="101pt" viewBox="0.00 0.00 411.00 101.00"><g transform="scale(1 1) rotate(0) translate(4 97)"><polygon fill="white" stroke="none" points="-4,4 -4,-97 407.38,-97 407.38,4 -4,4"/><g><ellipse fill="none" stroke="black" cx="34.64" cy="-34" rx="34.64" ry="18"/><text x="34.64" y="-29.8">Alpha</text></g><g><path fill="none" stroke="black" d="M69.46,-34C85.13,-34 103.85,-34 120.14,-34"/><polygon fill="black" stroke="black" points="119.98,-37.5 129.98,-34 119.98,-30.5 119.98,-37.5"/><text x="100.49" y="-38.2">edge</text></g></g></svg>`

/** PlantUML-shaped light output: measured default palette. */
const PUML_LIGHT_SVG = `<svg ${SVG_NS} viewBox="0 0 317 201"><rect x="7" y="144" width="62.34" height="48" rx="2.5" fill="#F1F1F1" stroke="#181818" stroke-width="0.5"/><rect x="7" y="7" width="53.79" height="48" fill="#ADD1B2" stroke="#181818"/><polygon fill="#FEFFDD" stroke="#038048" points="100,10 160,10 160,60 100,60"/><text fill="#000000" x="10" y="20">User</text><text fill="#000000" x="10" y="40">+login()</text></svg>`

/** PlantUML-shaped engine-dark output (`dark:true`): must pass through. */
const PUML_DARK_SVG = `<svg ${SVG_NS} viewBox="0 0 317 201"><rect x="0" y="0" width="317" height="201" fill="#1B1B1B" stroke="none"/><rect x="7" y="144" width="62.34" height="48" fill="#313139" stroke="#E7E7E7"/><rect x="7" y="7" width="53.79" height="48" fill="#2E5233" stroke="#E7E7E7"/><polygon fill="#714137" stroke="#038048" points="100,10 160,10 160,60 100,60"/><text fill="#FFFFFF" x="10" y="20">User</text></svg>`

function attrValues(svg: string, attr: string): string[] {
  return [...svg.matchAll(new RegExp(`${attr}="([^"]*)"`, 'g'))].map((m) => m[1])
}

describe('adaptDiagramSvgForDark — measured palette', () => {
  it('remaps the PlantUML light defaults to the engine dark equivalents', () => {
    const out = adaptDiagramSvgForDark(PUML_LIGHT_SVG)
    // Text ink #000000 → #ffffff; stroke #181818 → #e7e7e7; class #F1F1F1 → #313139.
    expect(attrValues(out, 'fill')).toContain('#ffffff')
    expect(attrValues(out, 'stroke')).toContain('#e7e7e7')
    expect(attrValues(out, 'fill')).toContain('#313139')
    expect(out.toLowerCase()).not.toContain('#000000')
    expect(out.toLowerCase()).not.toContain('#181818')
    expect(out.toLowerCase()).not.toContain('#f1f1f1')
  })

  it('darkens the pale PlantUML stereotype/note fills keeping hue', () => {
    const out = adaptDiagramSvgForDark(PUML_LIGHT_SVG)
    expect(out.toLowerCase()).not.toContain('#add1b2')
    expect(out.toLowerCase()).not.toContain('#feffdd')
    // Note stroke is a saturated user/engine colour: preserved verbatim.
    expect(attrValues(out, 'stroke')).toContain('#038048')
  })

  it('leaves official engine-dark PlantUML output untouched', () => {
    const out = adaptDiagramSvgForDark(PUML_DARK_SVG)
    expect(attrValues(out, 'fill')).toContain('#1B1B1B')
    expect(attrValues(out, 'fill')).toContain('#313139')
    expect(attrValues(out, 'fill')).toContain('#FFFFFF')
    expect(attrValues(out, 'fill')).toContain('#2E5233')
    expect(attrValues(out, 'fill')).toContain('#714137')
    expect(attrValues(out, 'stroke')).toContain('#038048')
    expect(attrValues(out, 'stroke')).toContain('#E7E7E7')
  })
})

describe('adaptDiagramSvgForDark — Graphviz shape', () => {
  it('removes the white canvas polygon and gives text the dark ink', () => {
    const out = adaptDiagramSvgForDark(VIZ_SVG)
    expect(out).not.toContain('fill="white"')
    expect(out).not.toContain('points="-4,4')
    // Implicit-black text gains the adapted ink fill.
    expect(out).toContain('fill="#ffffff"')
    // Black strokes and arrowhead fills become the light ink stroke.
    expect(attrValues(out, 'stroke')).toContain('#e7e7e7')
    expect(attrValues(out, 'fill')).toContain('#e7e7e7')
    expect(out.toLowerCase()).not.toContain('stroke="black"')
    expect(out.toLowerCase()).not.toContain('fill="black"')
  })

  it('removes a full-canvas white rect (PlantUML-style background)', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 200 100"><rect x="0" y="0" width="200" height="100" fill="#ffffff"/><rect x="10" y="10" width="50" height="30" fill="#ffffff" stroke="#000000"/><text fill="#000000" x="15" y="30">N</text></svg>`
    const out = adaptDiagramSvgForDark(svg)
    // Canvas rect gone; the small white node rect becomes the dark fill.
    expect(out).not.toContain('width="200"')
    expect(attrValues(out, 'fill')).toContain('#313139')
    expect(svgHasWhiteFullCanvasBackground(svg)).toBe(true)
    expect(svgHasWhiteFullCanvasBackground(out)).toBe(false)
  })

  it('does not remove a white shape that does not cover the canvas', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 200 100"><polygon fill="white" stroke="black" points="10,10 60,10 60,40 10,40"/><text x="20" y="30">N</text></svg>`
    const out = adaptDiagramSvgForDark(svg)
    expect(out).toContain('points="10,10 60,10 60,40 10,40"')
    expect(attrValues(out, 'fill')).toContain('#313139')
  })
})

describe('adaptDiagramSvgForDark — element awareness', () => {
  it('keeps white text light while a white shape fill goes dark', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 200 100"><ellipse fill="red" stroke="black" cx="50" cy="50" rx="40" ry="20"/><text fill="white" x="50" y="55">OnRed</text><ellipse fill="white" stroke="black" cx="150" cy="50" rx="40" ry="20"/><text x="150" y="55">OnWhite</text></svg>`
    const out = adaptDiagramSvgForDark(svg)
    // White label on the coloured node stays white…
    expect(out).toContain('fill="white"')
    // …the white-filled node becomes the dark surface fill…
    expect(attrValues(out, 'fill')).toContain('#313139')
    // …and its implicit-black label becomes light ink.
    expect(attrValues(out, 'fill')).toContain('#ffffff')
  })
})

describe('adaptDiagramSvgForDark — luminance fallback', () => {
  it('darkens an unknown light shape fill keeping hue', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 100 60"><rect x="5" y="5" width="40" height="30" fill="#d3e5f5" stroke="#333333"/><text fill="#333333" x="10" y="25">Pale</text></svg>`
    const out = adaptDiagramSvgForDark(svg)
    const fills = attrValues(out, 'fill')
    expect(fills).not.toContain('#d3e5f5')
    const darkened = fills.find((f) => f.startsWith('#') && f !== '#333333')
    expect(darkened).toBeDefined()
    // Pale blue (H≈205°) darkens to a blue of clearly lower lightness.
    const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/.exec(darkened ?? '')
    expect(m).not.toBeNull()
    if (m) {
      const r = Number.parseInt(m[1], 16)
      const g = Number.parseInt(m[2], 16)
      const b = Number.parseInt(m[3], 16)
      expect(b).toBeGreaterThan(r)
      expect(b).toBeGreaterThan(g)
      expect(Math.max(r, g, b)).toBeLessThan(140)
    }
    // Unknown dark text #333333 is lightened.
    expect(fills).not.toContain('#333333')
    expect(fills.some((f) => f.startsWith('#') && Number.parseInt(f.slice(1, 3), 16) > 160)).toBe(
      true
    )
  })

  it('lightens an unknown dark stroke', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 100 60"><path d="M5,30 L95,30" fill="none" stroke="#404040"/></svg>`
    const out = adaptDiagramSvgForDark(svg)
    expect(attrValues(out, 'stroke')).not.toContain('#404040')
    const stroke = attrValues(out, 'stroke')[0]
    expect(Number.parseInt(stroke.slice(1, 3), 16)).toBeGreaterThan(160)
  })
})

describe('adaptDiagramSvgForDark — user colours preserved', () => {
  it('preserves user red as stroke and fill', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 100 60"><ellipse fill="#ff0000" stroke="red" cx="50" cy="30" rx="40" ry="20"/><text fill="#ff0000" x="50" y="35">Hot</text></svg>`
    const out = adaptDiagramSvgForDark(svg)
    expect(attrValues(out, 'fill')).toContain('#ff0000')
    expect(attrValues(out, 'stroke')).toContain('red')
  })

  it('preserves a saturated mid-tone', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 100 60"><rect x="5" y="5" width="40" height="30" fill="#038048" stroke="#038048"/></svg>`
    const out = adaptDiagramSvgForDark(svg)
    expect(attrValues(out, 'fill')).toContain('#038048')
    expect(attrValues(out, 'stroke')).toContain('#038048')
  })

  it('leaves none/transparent/currentColor and url() fills alone', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 100 60"><rect x="5" y="5" width="40" height="30" fill="none" stroke="currentColor"/><rect x="50" y="5" width="40" height="30" fill="url(#grad)"/></svg>`
    expect(adaptDiagramSvgForDark(svg)).toBe(adaptDiagramSvgForDark(svg))
    const out = adaptDiagramSvgForDark(svg)
    expect(attrValues(out, 'fill')).toContain('none')
    expect(attrValues(out, 'fill')).toContain('url(#grad)')
    expect(attrValues(out, 'stroke')).toContain('currentColor')
  })
})

describe('adaptDiagramSvgForDark — idempotence and safety', () => {
  it('adapting twice equals adapting once', () => {
    for (const fixture of [VIZ_SVG, PUML_LIGHT_SVG, PUML_DARK_SVG]) {
      const once = adaptDiagramSvgForDark(fixture)
      expect(adaptDiagramSvgForDark(once)).toBe(once)
    }
  })

  it('returns unparseable input unchanged', () => {
    expect(adaptDiagramSvgForDark('<svg><unclosed')).toBe('<svg><unclosed')
    expect(adaptDiagramSvgForDark('not xml at all')).toBe('not xml at all')
    expect(adaptDiagramSvgForDark('')).toBe('')
  })

  it('adds no elements beyond the removed background', () => {
    const out = adaptDiagramSvgForDark(VIZ_SVG)
    const count = (s: string, tag: string): number =>
      (s.match(new RegExp(`<${tag}[\\s>]`, 'g')) ?? []).length
    expect(count(out, 'script')).toBe(0)
    expect(count(out, 'ellipse')).toBe(count(VIZ_SVG, 'ellipse'))
    expect(count(out, 'text')).toBe(count(VIZ_SVG, 'text'))
    // Exactly one element removed: the canvas polygon.
    expect(count(out, 'polygon')).toBe(count(VIZ_SVG, 'polygon') - 1)
  })

  it('remaps colours inside inline style declarations', () => {
    const svg = `<svg ${SVG_NS} viewBox="0 0 100 60"><rect x="5" y="5" width="40" height="30" style="fill:#000000;stroke:#181818;opacity:0.5"/><text x="10" y="25" style="fill:#000000">T</text></svg>`
    const out = adaptDiagramSvgForDark(svg)
    // Shape fill black → ink stroke colour; text fill black → text colour.
    expect(out).toContain('fill:#e7e7e7')
    expect(out).toContain('fill:#ffffff')
    expect(out).toContain('stroke:#e7e7e7')
    expect(out).toContain('opacity:0.5')
  })
})

describe('svgHasWhiteFullCanvasBackground', () => {
  it('detects the viz polygon and the rect background, not engine-dark', () => {
    expect(svgHasWhiteFullCanvasBackground(VIZ_SVG)).toBe(true)
    expect(svgHasWhiteFullCanvasBackground(PUML_DARK_SVG)).toBe(false)
    expect(svgHasWhiteFullCanvasBackground(PUML_LIGHT_SVG)).toBe(false)
    expect(svgHasWhiteFullCanvasBackground('garbage')).toBe(false)
    expect(svgHasWhiteFullCanvasBackground('')).toBe(false)
  })
})

describe('dispatcher dark remap + cache contract', () => {
  let workerCalls = 0

  class StubWorker implements GraphvizWorkerLike {
    onmessage: GraphvizWorkerLike['onmessage'] = null
    onerror: GraphvizWorkerLike['onerror'] = null
    postMessage(message: GraphvizWorkerRequest): void {
      workerCalls++
      const reply = this.onmessage
      queueMicrotask(() => reply?.({ data: { id: message.id, svg: VIZ_SVG } }))
    }
    terminate(): void {}
  }

  beforeEach(() => {
    workerCalls = 0
    __setGraphvizWorkerHostForTests(
      new GraphvizWorkerHost({ createWorker: () => new StubWorker() })
    )
    __resetDiagramSvgCacheForTests()
  })

  const darkOpts = { blockId: 'b1', theme: 'dark' as const, blockType: 'diagram' as const }
  const lightOpts = { blockId: 'b1', theme: 'default' as const, blockType: 'diagram' as const }

  it('remaps dark output and leaves light output byte-identical', async () => {
    const dark = await renderDiagramSvg('graphviz', 'digraph { A -> B }', darkOpts)
    expect(dark.ok).toBe(true)
    if (dark.ok) {
      expect(dark.svg).not.toContain('fill="white"')
      expect(dark.svg).toContain('fill="#ffffff"')
    }
    const light = await renderDiagramSvg('graphviz', 'digraph { A -> B }', lightOpts)
    expect(light.ok).toBe(true)
    if (light.ok) {
      expect(light.svg).toContain('fill="white"')
    }
  })

  it('caches the pre-remap SVG: a dark hit re-remaps without a worker call', async () => {
    const first = await renderDiagramSvg('graphviz', 'digraph { A -> B }', darkOpts)
    expect(first.ok).toBe(true)
    expect(workerCalls).toBe(1)
    const second = await renderDiagramSvg('graphviz', 'digraph { A -> B }', darkOpts)
    expect(second.ok).toBe(true)
    expect(workerCalls).toBe(1)
    if (first.ok && second.ok) expect(second.svg).toBe(first.svg)
    // The light entry is separate (theme in key) and unremapped.
    const light = await renderDiagramSvg('graphviz', 'digraph { A -> B }', lightOpts)
    expect(light.ok).toBe(true)
    expect(workerCalls).toBe(2)
    if (light.ok) expect(light.svg).toContain('fill="white"')
  })
})
