import { beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import {
  attachMermaidDiagrams,
  type DiagramRenderFn,
  MERMAID_STATE_ATTRIBUTE,
  MERMAID_STATE_RENDERED
} from '../src/web/features/markdown/markdown-mermaid-hydrate.js'
import { renderDiagramSvg } from '../src/web/features/rich-editor/blocks/diagram-render.js'
import { parseFragment, sharedDom } from './utils/dom-harness.js'

/**
 * E3: PlantUML/Graphviz fences in Markdown notes hydrate through the same
 * placeholder/state machine as Mermaid, dispatched by the canonical
 * `data-rt-diagram-language` the parser stamps on non-Mermaid wrappers.
 * The Mermaid path itself is covered, unchanged, by
 * `tests/markdown-mermaid-hydrate.test.ts`.
 */

let renderMarkdown: (source: string) => string

beforeAll(async () => {
  const dom = sharedDom()
  const globals = globalThis as unknown as Record<string, unknown>
  globals.DOMParser = dom.window.DOMParser
  globals.XMLSerializer = dom.window.XMLSerializer
  ;({ renderMarkdown } = await import('../src/web/features/markdown/markdown-render.js'))
})

beforeEach(() => {
  document.body.innerHTML = ''
})

const escapeText = (value: string): string =>
  value.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')

/** One turn of the microtask queue plus one macrotask: promises and jsdom's observer. */
const flush = (): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve, 0)
  })

const PAGE = 'page-under-test'
const SVG = '<svg id="drawn" xmlns="http://www.w3.org/2000/svg"><g></g></svg>'

interface DiagramCall {
  language: string
  source: string
  blockId: string
}

function succeedingDiagram(): { calls: DiagramCall[]; renderDiagram: DiagramRenderFn } {
  const calls: DiagramCall[] = []
  const renderDiagram: DiagramRenderFn = (language, source, options) => {
    calls.push({ language, source, blockId: options.blockId })
    return Promise.resolve({ ok: true, svg: SVG })
  }
  return { calls, renderDiagram }
}

function previewWithLanguage(entries: Array<{ source: string; language?: string }>): HTMLElement {
  const container = document.createElement('div')
  container.innerHTML = entries
    .map(({ source, language }) => {
      const attr = language ? ` data-rt-diagram-language="${language}"` : ''
      return `<div class="rt-mermaid"${attr}><pre class="rt-mermaid-source">${escapeText(source)}</pre></div>`
    })
    .join('')
  document.body.append(container)
  return container
}

const placeholdersIn = (container: HTMLElement): HTMLElement[] =>
  Array.from(container.querySelectorAll<HTMLElement>('.rt-mermaid'))

describe('parser fence language mapping', () => {
  it('stamps plantuml fences with the canonical language attribute', () => {
    const html = renderMarkdown('```plantuml\n@startuml\nA->B\n@enduml\n```')
    expect(html).toContain('data-rt-diagram-language="plantuml"')
    const doc = parseFragment(html)
    expect(doc.querySelector('.rt-mermaid-source')?.textContent).toBe('@startuml\nA->B\n@enduml')
  })

  it('maps the puml alias to plantuml', () => {
    const html = renderMarkdown('```puml\n@startuml\nA->B\n@enduml\n```')
    expect(html).toContain('data-rt-diagram-language="plantuml"')
  })

  it('maps dot and gv fences to graphviz', () => {
    expect(renderMarkdown('```dot\ndigraph G { A->B }\n```')).toContain(
      'data-rt-diagram-language="graphviz"'
    )
    expect(renderMarkdown('```gv\ndigraph G { A->B }\n```')).toContain(
      'data-rt-diagram-language="graphviz"'
    )
    expect(renderMarkdown('```graphviz\ndigraph G { A->B }\n```')).toContain(
      'data-rt-diagram-language="graphviz"'
    )
  })

  it('leaves mermaid placeholders byte-identical (no language attribute)', () => {
    const html = renderMarkdown('```mermaid\ngraph TD; A-->B;\n```')
    expect(html).toContain('<div class="rt-mermaid">')
    expect(html).not.toContain('data-rt-diagram-language')
  })

  it('leaves unknown fences as ordinary code blocks', () => {
    const html = renderMarkdown('```js\nconst x = 1\n```')
    expect(html).not.toContain('rt-mermaid')
    expect(html).toContain('language-js')
  })
})

describe('hydrating non-Mermaid fences', () => {
  it('renders a plantuml fence through the dispatcher, not the Mermaid renderer', async () => {
    const source = '@startuml\nAlice -> Bob: Hello\n@enduml'
    const container = previewWithLanguage([{ source, language: 'plantuml' }])
    const diagram = succeedingDiagram()
    let mermaidCalls = 0
    attachMermaidDiagrams(container, {
      pageId: PAGE,
      theme: 'default',
      render: () => {
        mermaidCalls++
        return Promise.resolve({ ok: true, svg: SVG })
      },
      renderDiagram: diagram.renderDiagram
    })
    await flush()

    const element = placeholdersIn(container)[0] as HTMLElement
    expect(element.getAttribute(MERMAID_STATE_ATTRIBUTE)).toBe(MERMAID_STATE_RENDERED)
    expect(element.getAttribute('data-rt-diagram-language')).toBe('plantuml')
    expect(element.querySelector('svg')).not.toBeNull()
    expect(diagram.calls).toHaveLength(1)
    expect(diagram.calls[0]?.language).toBe('plantuml')
    expect(diagram.calls[0]?.source).toBe(source)
    expect(mermaidCalls).toBe(0)
  })

  it('dispatches a graphviz fence with the graphviz language', async () => {
    const container = previewWithLanguage([{ source: 'digraph G { A->B }', language: 'graphviz' }])
    const diagram = succeedingDiagram()
    attachMermaidDiagrams(container, {
      pageId: PAGE,
      theme: 'default',
      render: () => Promise.resolve({ ok: true, svg: SVG }),
      renderDiagram: diagram.renderDiagram
    })
    await flush()

    expect(diagram.calls[0]?.language).toBe('graphviz')
    expect(placeholdersIn(container)[0]?.getAttribute(MERMAID_STATE_ATTRIBUTE)).toBe(
      MERMAID_STATE_RENDERED
    )
  })

  it('keeps mermaid fences on the injected Mermaid renderer', async () => {
    const container = previewWithLanguage([{ source: 'graph TD; A-->B;' }])
    const diagram = succeedingDiagram()
    let mermaidCalls = 0
    attachMermaidDiagrams(container, {
      pageId: PAGE,
      theme: 'default',
      render: () => {
        mermaidCalls++
        return Promise.resolve({ ok: true, svg: SVG })
      },
      renderDiagram: diagram.renderDiagram
    })
    await flush()

    expect(mermaidCalls).toBe(1)
    expect(diagram.calls).toHaveLength(0)
    const element = placeholdersIn(container)[0] as HTMLElement
    expect(element.hasAttribute('data-rt-diagram-language')).toBe(false)
    expect(element.getAttribute(MERMAID_STATE_ATTRIBUTE)).toBe(MERMAID_STATE_RENDERED)
  })

  it('does not survive a hostile DOT label as script markup (real dispatcher)', async () => {
    const container = previewWithLanguage([
      {
        source: 'digraph G {\n  A [label="<script>alert(1)</script>"]\n}',
        language: 'graphviz'
      }
    ])
    attachMermaidDiagrams(container, {
      pageId: PAGE,
      theme: 'default',
      render: () => Promise.resolve({ ok: true, svg: SVG }),
      renderDiagram: (language, source, opts) => renderDiagramSvg(language, source, opts)
    })
    await flush()
    await flush()

    const element = placeholdersIn(container)[0] as HTMLElement
    expect(element.querySelectorAll('script')).toHaveLength(0)
    expect(element.innerHTML.toLowerCase()).not.toContain('<script')
  })
})
