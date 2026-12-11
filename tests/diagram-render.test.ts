import { beforeAll, describe, expect, it } from 'bun:test'
import {
  isDiagramLanguage,
  renderDiagramSvg
} from '../src/web/features/rich-editor/blocks/diagram-render.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The diagram-language dispatcher (PlantUML/Graphviz added beside Mermaid):
 * one result shape for every language, empty source never reaches a parser,
 * and PlantUML/Graphviz SVG passes through the same sanitizer as Mermaid's.
 */

beforeAll(() => {
  const dom = sharedDom()
  const globals = globalThis as unknown as Record<string, unknown>
  globals.DOMParser = dom.window.DOMParser
  globals.XMLSerializer = dom.window.XMLSerializer
})

const opts = { blockId: 'b1', theme: 'default' as const, blockType: 'diagram' as const }

describe('isDiagramLanguage', () => {
  it('accepts the three languages and rejects everything else', () => {
    expect(isDiagramLanguage('mermaid')).toBe(true)
    expect(isDiagramLanguage('plantuml')).toBe(true)
    expect(isDiagramLanguage('graphviz')).toBe(true)
    expect(isDiagramLanguage('mindmap')).toBe(false)
    expect(isDiagramLanguage('')).toBe(false)
    expect(isDiagramLanguage(undefined)).toBe(false)
    expect(isDiagramLanguage(null)).toBe(false)
    expect(isDiagramLanguage(42)).toBe(false)
  })
})

describe('renderDiagramSvg empty source', () => {
  it.each(['mermaid', 'plantuml', 'graphviz'] as const)(
    '%s reports empty_source for blank source',
    async (language) => {
      expect(await renderDiagramSvg(language, '', opts)).toEqual({
        ok: false,
        code: 'empty_source'
      })
      expect(await renderDiagramSvg(language, '  \n\t ', opts)).toEqual({
        ok: false,
        code: 'empty_source'
      })
    }
  )
})

describe('renderDiagramSvg mermaid delegation', () => {
  it('returns the shared result shape for valid source', async () => {
    const result = await renderDiagramSvg('mermaid', 'flowchart TD\nA-->B', opts)
    // Mermaid needs real layout, which this process may not have; either
    // outcome is legitimate, but the shape is the shared one and the source
    // is never reported empty.
    if (result.ok) {
      expect(result.svg.startsWith('<svg')).toBe(true)
    } else {
      expect(['parse_error', 'render_error', 'cancelled']).toContain(result.code)
    }
  })
})

describe('renderDiagramSvg plantuml/graphviz', () => {
  it('renders a PlantUML sequence diagram to sanitized SVG', async () => {
    const result = await renderDiagramSvg(
      'plantuml',
      '@startuml\nAlice -> Bob: Hello\nBob --> Alice: Hi\n@enduml',
      opts
    )
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg.startsWith('<svg')).toBe(true)
      expect(result.svg).toContain('Alice')
      expect(result.svg).toContain('Bob')
    }
  })

  it('renders a Graphviz DOT graph to sanitized SVG', async () => {
    const result = await renderDiagramSvg('graphviz', 'digraph G {\n  A -> B\n  B -> C\n}', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg.startsWith('<svg')).toBe(true)
    }
  })

  it('strips script markup from a hostile Graphviz label', async () => {
    const result = await renderDiagramSvg(
      'graphviz',
      'digraph G {\n  A [label="<script>alert(1)</script>"]\n}',
      opts
    )
    if (result.ok) {
      expect(result.svg.toLowerCase()).not.toContain('<script')
      expect(result.svg).not.toContain('alert(1)</script>')
    } else {
      // The renderer rejected the hostile source outright: no SVG, no script.
      expect(result.code).toBe('render_error')
    }
  })

  it('reports render_error with bounded detail for undrawable PlantUML source', async () => {
    const result = await renderDiagramSvg('plantuml', 'this is not plantuml at all {{{', opts)
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.code).toBe('render_error')
      expect(result.detail).toBeTruthy()
      expect(result.detail?.length).toBeLessThanOrEqual(300)
    }
  })

  it('returns cancelled for an already-aborted signal (plantuml)', async () => {
    const ac = new AbortController()
    ac.abort()
    expect(
      await renderDiagramSvg('plantuml', '@startuml\nA->B\n@enduml', {
        ...opts,
        signal: ac.signal
      })
    ).toEqual({ ok: false, code: 'cancelled' })
  })

  it('returns cancelled for an already-aborted signal (graphviz)', async () => {
    const ac = new AbortController()
    ac.abort()
    expect(
      await renderDiagramSvg('graphviz', 'digraph G { A->B }', { ...opts, signal: ac.signal })
    ).toEqual({ ok: false, code: 'cancelled' })
  })

  it('reports render_error with bounded detail for undrawable Graphviz source', async () => {
    const result = await renderDiagramSvg('graphviz', 'digraph { A -> } {{{', opts)
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.code).toBe('render_error')
      expect(result.detail).toBeTruthy()
      expect(result.detail?.length).toBeLessThanOrEqual(300)
    }
  })
})
