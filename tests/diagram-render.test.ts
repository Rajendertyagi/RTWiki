import { beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import { markdownSourceHasGraphvizFence } from '../src/web/features/markdown/markdown-mermaid.js'
import {
  __resetDiagramSvgCacheForTests,
  __setGraphvizWorkerHostForTests,
  GraphvizWorkerHost,
  type GraphvizWorkerLike,
  isDiagramLanguage,
  renderDiagramSvg,
  warmGraphvizWorker
} from '../src/web/features/rich-editor/blocks/diagram-render.js'
import type { GraphvizWorkerRequest } from '../src/web/features/rich-editor/blocks/graphviz-worker.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The diagram-language dispatcher (PlantUML/Graphviz added beside Mermaid):
 * one result shape for every language, empty source never reaches a parser,
 * and PlantUML/Graphviz SVG passes through the same sanitizer as Mermaid's.
 *
 * Graphviz now renders through the Option B Phase 1 worker host, so its
 * cases run against a scriptable fake worker (no real Worker exists in
 * Bun): success/error mapping, timeout terminate/respawn, latest-wins
 * supersede, dedup, and the dispatcher SVG cache are all asserted by
 * counting fake worker calls. Real Graphviz rendering is covered in
 * `tests/browser/diagram-languages.pwspec.ts`.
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

describe('renderDiagramSvg plantuml', () => {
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
})

// ---------------------------------------------------------------------------
// Fake Graphviz worker (host adapter tests)
//
// The host adapter is driven against a scriptable fake implementing the
// minimal GraphvizWorkerLike surface. The fake records every request so
// tests can count worker calls per source (dedup, cache hit/miss, eviction)
// and script replies by source content.
// ---------------------------------------------------------------------------

const SIMPLE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text x="5" y="20">ok</text></svg>'
const HOSTILE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><script>alert(1)</script><text x="5" y="20">ok</text></svg>'

type FakeGraphvizResponse =
  | { type: 'svg'; svg: string; delayMs?: number }
  | { type: 'errors'; messages: string[]; delayMs?: number }
  | { type: 'hang' }
  | { type: 'wrong-id-then-svg'; wrongSvg: string; svg: string }

type FakeGraphvizResponder = (source: string) => FakeGraphvizResponse

function defaultGraphvizResponder(source: string): FakeGraphvizResponse {
  if (source.includes('BAD')) {
    return { type: 'errors', messages: ['syntax error near BAD'] }
  }
  if (source.includes('HANG')) {
    return { type: 'hang' }
  }
  if (source.includes('SCRIPT')) {
    return { type: 'svg', svg: HOSTILE_SVG }
  }
  if (source.includes('EMPTY')) {
    return { type: 'svg', svg: '' }
  }
  if (source.includes('NOXMLNS')) {
    // Real viz-js `svg_inline` output: leading comments, no `xmlns` on the
    // root — DOMParser yields a null-namespace element with no `style`.
    return {
      type: 'svg',
      svg: '<!-- Generated by graphviz -->\n<svg width="77pt" height="116pt" viewBox="0.00 0.00 77.00 116.00"><g><title>G</title><text x="5" y="20">ok</text></g></svg>'
    }
  }
  return { type: 'svg', svg: SIMPLE_SVG }
}

class FakeGraphvizWorker implements GraphvizWorkerLike {
  onmessage: ((event: { data: unknown }) => void) | null = null
  onerror: ((event: unknown) => void) | null = null
  readonly requests: GraphvizWorkerRequest[] = []
  terminated = false

  constructor(private readonly respond: FakeGraphvizResponder) {}

  postMessage(message: GraphvizWorkerRequest): void {
    this.requests.push(message)
    const response = this.respond(message.source)
    const deliver = (data: unknown, delayMs?: number): void => {
      const send = (): void => {
        this.onmessage?.({ data })
      }
      if (delayMs !== undefined && delayMs > 0) {
        setTimeout(send, delayMs)
      } else {
        queueMicrotask(send)
      }
    }
    switch (response.type) {
      case 'hang':
        return
      case 'svg':
        deliver({ id: message.id, svg: response.svg }, response.delayMs)
        return
      case 'errors':
        deliver({ id: message.id, errors: response.messages }, response.delayMs)
        return
      case 'wrong-id-then-svg':
        deliver({ id: message.id + 999, svg: response.wrongSvg }, 5)
        deliver({ id: message.id, svg: response.svg }, 20)
        return
    }
  }

  terminate(): void {
    this.terminated = true
  }

  emitError(): void {
    this.onerror?.(new Error('worker exploded'))
  }
}

interface FakeGraphvizHarness {
  workers: FakeGraphvizWorker[]
  totalRequests(): number
  requestsFor(source: string): number
}

function installFakeGraphvizHost(
  respond: FakeGraphvizResponder = defaultGraphvizResponder,
  options: { timeoutMs?: number } = {}
): FakeGraphvizHarness {
  const workers: FakeGraphvizWorker[] = []
  const host = new GraphvizWorkerHost({
    createWorker: () => {
      const worker = new FakeGraphvizWorker(respond)
      workers.push(worker)
      return worker
    },
    timeoutMs: options.timeoutMs ?? 1000
  })
  __setGraphvizWorkerHostForTests(host)
  __resetDiagramSvgCacheForTests()
  return {
    workers,
    totalRequests: () => workers.reduce((sum, w) => sum + w.requests.length, 0),
    requestsFor: (source) =>
      workers.reduce((sum, w) => sum + w.requests.filter((r) => r.source === source).length, 0)
  }
}

describe('renderDiagramSvg graphviz (worker host adapter)', () => {
  beforeEach(() => {
    installFakeGraphvizHost()
  })

  it('maps a worker SVG reply to a sanitized success', async () => {
    const result = await renderDiagramSvg('graphviz', 'digraph G { A -> B }', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg.startsWith('<svg')).toBe(true)
      expect(result.svg).toContain('ok')
    }
  })

  it('maps worker errors[] to render_error with bounded joined detail', async () => {
    const result = await renderDiagramSvg('graphviz', 'digraph { BAD }', opts)
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.code).toBe('render_error')
      expect(result.detail).toContain('syntax error near BAD')
      expect(result.detail?.length).toBeLessThanOrEqual(300)
    }
  })

  it('truncates over-long error detail to 300 chars', async () => {
    installFakeGraphvizHost(() => ({ type: 'errors', messages: ['x'.repeat(500)] }))
    const result = await renderDiagramSvg('graphviz', 'digraph { A }', opts)
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.detail?.length).toBe(300)
    }
  })

  it('sanitizes namespace-less worker SVG (real viz svg_inline shape)', async () => {
    const result = await renderDiagramSvg('graphviz', 'digraph { NOXMLNS }', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg).toContain('ok')
    }
  })

  it('strips script markup from a hostile worker SVG', async () => {
    const result = await renderDiagramSvg('graphviz', 'digraph { SCRIPT }', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg.toLowerCase()).not.toContain('<script')
      expect(result.svg).not.toContain('alert(1)')
    }
  })

  it('reports render_error for an empty worker SVG and does not cache it', async () => {
    const harness = installFakeGraphvizHost()
    const source = 'digraph { EMPTY }'
    const first = await renderDiagramSvg('graphviz', source, opts)
    const second = await renderDiagramSvg('graphviz', source, opts)
    expect(first).toEqual({ ok: false, code: 'render_error' })
    expect(second).toEqual({ ok: false, code: 'render_error' })
    expect(harness.requestsFor(source)).toBe(2)
  })

  it('does not cache errors', async () => {
    const harness = installFakeGraphvizHost()
    const source = 'digraph { BAD }'
    await renderDiagramSvg('graphviz', source, opts)
    await renderDiagramSvg('graphviz', source, opts)
    expect(harness.requestsFor(source)).toBe(2)
  })

  it('serves a second identical render from cache without a new worker call', async () => {
    const harness = installFakeGraphvizHost()
    const source = 'digraph { A -> B }'
    const first = await renderDiagramSvg('graphviz', source, opts)
    const second = await renderDiagramSvg('graphviz', source, opts)
    expect(first.ok).toBe(true)
    expect(second.ok).toBe(true)
    expect(harness.requestsFor(source)).toBe(1)
  })

  it('misses the cache when the theme changes', async () => {
    const harness = installFakeGraphvizHost()
    const source = 'digraph { A -> B }'
    await renderDiagramSvg('graphviz', source, opts)
    await renderDiagramSvg('graphviz', source, { ...opts, theme: 'dark' as const })
    expect(harness.requestsFor(source)).toBe(2)
  })

  it('dedups concurrent same-key renders into one worker call', async () => {
    const harness = installFakeGraphvizHost((source) =>
      source.includes('SLOW')
        ? { type: 'svg', svg: SIMPLE_SVG, delayMs: 40 }
        : defaultGraphvizResponder(source)
    )
    const source = 'digraph { SLOW }'
    const [a, b] = await Promise.all([
      renderDiagramSvg('graphviz', source, opts),
      renderDiagramSvg('graphviz', source, opts)
    ])
    expect(a.ok).toBe(true)
    expect(b.ok).toBe(true)
    expect(harness.requestsFor(source)).toBe(1)
  })

  it('settles a superseded queued request as cancelled (latest-wins)', async () => {
    const harness = installFakeGraphvizHost(() => ({
      type: 'svg',
      svg: SIMPLE_SVG,
      delayMs: 60
    }))
    const a = renderDiagramSvg('graphviz', 'digraph { A }', opts)
    const b = renderDiagramSvg('graphviz', 'digraph { B }', opts)
    const c = renderDiagramSvg('graphviz', 'digraph { C }', opts)
    const [ra, rb, rc] = await Promise.all([a, b, c])
    expect(ra.ok).toBe(true)
    expect(rb).toEqual({ ok: false, code: 'cancelled' })
    expect(rc.ok).toBe(true)
    // B was superseded before it ever reached the worker.
    expect(harness.requestsFor('digraph { B }')).toBe(0)
    expect(harness.totalRequests()).toBe(2)
  })

  it('times out a hung render, terminates and respawns the worker', async () => {
    const harness = installFakeGraphvizHost(defaultGraphvizResponder, { timeoutMs: 40 })
    const hung = await renderDiagramSvg('graphviz', 'digraph { HANG }', opts)
    expect(hung.ok).toBe(false)
    if (!hung.ok) {
      expect(hung.code).toBe('render_error')
      expect(hung.detail).toContain('timed out')
    }
    expect(harness.workers).toHaveLength(1)
    expect(harness.workers[0].terminated).toBe(true)
    const next = await renderDiagramSvg('graphviz', 'digraph { A -> B }', opts)
    expect(next.ok).toBe(true)
    expect(harness.workers).toHaveLength(2)
  })

  it('discards stale replies whose id does not match the in-flight request', async () => {
    const rightSvg =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text x="5" y="20">right</text></svg>'
    const wrongSvg =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text x="5" y="20">wrong</text></svg>'
    installFakeGraphvizHost(() => ({ type: 'wrong-id-then-svg', wrongSvg, svg: rightSvg }))
    const result = await renderDiagramSvg('graphviz', 'digraph { A }', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg).toContain('right')
      expect(result.svg).not.toContain('wrong')
    }
  })

  it('settles render_error on worker error and respawns for the next render', async () => {
    const harness = installFakeGraphvizHost()
    const pending = renderDiagramSvg('graphviz', 'digraph { HANG }', opts)
    expect(harness.workers).toHaveLength(1)
    harness.workers[0].emitError()
    const failed = await pending
    expect(failed).toEqual({ ok: false, code: 'render_error' })
    const next = await renderDiagramSvg('graphviz', 'digraph { A -> B }', opts)
    expect(next.ok).toBe(true)
    expect(harness.workers).toHaveLength(2)
  })

  it('forgets a failed spawn so the next render retries', async () => {
    let spawns = 0
    const host = new GraphvizWorkerHost({
      createWorker: () => {
        spawns += 1
        if (spawns === 1) throw new Error('worker unavailable')
        return new FakeGraphvizWorker(defaultGraphvizResponder)
      },
      timeoutMs: 1000
    })
    __setGraphvizWorkerHostForTests(host)
    __resetDiagramSvgCacheForTests()
    const failed = await renderDiagramSvg('graphviz', 'digraph { A }', opts)
    expect(failed).toEqual({ ok: false, code: 'render_error' })
    const retried = await renderDiagramSvg('graphviz', 'digraph { A }', opts)
    expect(retried.ok).toBe(true)
    expect(spawns).toBe(2)
  })

  it('returns cancelled for an already-aborted signal without spawning a worker', async () => {
    const harness = installFakeGraphvizHost()
    const ac = new AbortController()
    ac.abort()
    expect(
      await renderDiagramSvg('graphviz', 'digraph { A -> B }', { ...opts, signal: ac.signal })
    ).toEqual({ ok: false, code: 'cancelled' })
    expect(harness.workers).toHaveLength(0)
  })

  it('checks abort before the cache lookup', async () => {
    const harness = installFakeGraphvizHost()
    const source = 'digraph { A -> B }'
    const first = await renderDiagramSvg('graphviz', source, opts)
    expect(first.ok).toBe(true)
    const ac = new AbortController()
    ac.abort()
    // The SVG is cached, but an aborted caller must still settle cancelled.
    expect(await renderDiagramSvg('graphviz', source, { ...opts, signal: ac.signal })).toEqual({
      ok: false,
      code: 'cancelled'
    })
    expect(harness.requestsFor(source)).toBe(1)
  })

  it('settles cancelled when aborted during flight', async () => {
    installFakeGraphvizHost((source) =>
      source.includes('SLOW')
        ? { type: 'svg', svg: SIMPLE_SVG, delayMs: 120 }
        : defaultGraphvizResponder(source)
    )
    const ac = new AbortController()
    const startedAt = Date.now()
    const pending = renderDiagramSvg('graphviz', 'digraph { SLOW }', {
      ...opts,
      signal: ac.signal
    })
    setTimeout(() => {
      ac.abort()
    }, 10)
    const result = await pending
    expect(result).toEqual({ ok: false, code: 'cancelled' })
    // Settled on abort, not when the slow worker reply landed.
    expect(Date.now() - startedAt).toBeLessThan(120)
  })

  it('evicts least-recently-used at the entry bound, refreshing on hit', async () => {
    const harness = installFakeGraphvizHost()
    const sourceFor = (n: number): string => `digraph { N${n} }`
    for (let n = 0; n < 50; n += 1) {
      await renderDiagramSvg('graphviz', sourceFor(n), opts)
    }
    // Refresh N0 (hit), making N1 the least-recently-used entry.
    await renderDiagramSvg('graphviz', sourceFor(0), opts)
    expect(harness.requestsFor(sourceFor(0))).toBe(1)
    // The 51st distinct entry evicts N1, not the refreshed N0.
    await renderDiagramSvg('graphviz', sourceFor(50), opts)
    await renderDiagramSvg('graphviz', sourceFor(1), opts)
    expect(harness.requestsFor(sourceFor(1))).toBe(2)
    await renderDiagramSvg('graphviz', sourceFor(0), opts)
    expect(harness.requestsFor(sourceFor(0))).toBe(1)
  })

  it('evicts at the total-bytes bound', async () => {
    const hugeSvg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text>${'x'.repeat(6 * 1024 * 1024)}</text></svg>`
    const harness = installFakeGraphvizHost((source) =>
      source.includes('HUGE') ? { type: 'svg', svg: hugeSvg } : defaultGraphvizResponder(source)
    )
    await renderDiagramSvg('graphviz', 'digraph { HUGE1 }', opts)
    await renderDiagramSvg('graphviz', 'digraph { HUGE2 }', opts)
    // Two ~6 MB entries exceed the 10 MB cap: HUGE1 was evicted.
    await renderDiagramSvg('graphviz', 'digraph { HUGE1 }', opts)
    expect(harness.requestsFor('digraph { HUGE1 }')).toBe(2)
    expect(harness.requestsFor('digraph { HUGE2 }')).toBe(1)
  }, 30_000)

  it('returns an oversize entry uncached and evicts nothing', async () => {
    const oversizeSvg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text>${'x'.repeat(10 * 1024 * 1024 + 100)}</text></svg>`
    const harness = installFakeGraphvizHost((source) =>
      source.includes('OVERSIZE')
        ? { type: 'svg', svg: oversizeSvg }
        : defaultGraphvizResponder(source)
    )
    const small = 'digraph { SMALL }'
    await renderDiagramSvg('graphviz', small, opts)
    const big = await renderDiagramSvg('graphviz', 'digraph { OVERSIZE }', opts)
    expect(big.ok).toBe(true)
    await renderDiagramSvg('graphviz', 'digraph { OVERSIZE }', opts)
    expect(harness.requestsFor('digraph { OVERSIZE }')).toBe(2)
    // The pre-existing small entry survived: oversize evicted nothing.
    await renderDiagramSvg('graphviz', small, opts)
    expect(harness.requestsFor(small)).toBe(1)
  }, 30_000)
})

describe('warmGraphvizWorker idle warm-up', () => {
  /**
   * The Markdown workspace warms the worker at idle time only when the loaded
   * source contains a Graphviz fence: its effect is the one-line guard
   * `if (!markdownSourceHasGraphvizFence(source)) return` followed by an idle
   * call to `warmGraphvizWorker()`. No unit harness mounts that React
   * component (it needs CodeMirror and the browser), so this pins the two
   * production primitives the effect composes — the fence scan and the warm
   * spawn — against the fake-worker seam above. The scan's own true/false
   * cases are exhaustively covered in `tests/markdown-mermaid.test.ts`.
   */
  it('spawns exactly one worker on warm, sends no render request, and is at-most-once', () => {
    const harness = installFakeGraphvizHost()
    warmGraphvizWorker()
    warmGraphvizWorker()
    expect(harness.workers).toHaveLength(1)
    expect(harness.totalRequests()).toBe(0)
  })

  it('does not spawn a worker when the source has no graphviz fence', () => {
    const harness = installFakeGraphvizHost()
    const sourcesWithoutGraphvizFence = [
      '# Plain note\n\nNo diagrams here.',
      '```mermaid\ngraph TD; A-->B;\n```',
      '```plantuml\n@startuml\nA -> B\n@enduml\n```',
      'Use the `graphviz` fence for DOT diagrams.',
      'digraph G { A -> B }'
    ]
    for (const source of sourcesWithoutGraphvizFence) {
      // The workspace guard, verbatim: no fence, no warm-up.
      if (markdownSourceHasGraphvizFence(source)) warmGraphvizWorker()
    }
    expect(harness.workers).toHaveLength(0)
  })

  it('spawns a worker when the source has a graphviz fence', () => {
    const harness = installFakeGraphvizHost()
    const source = '```dot\ndigraph G { A -> B }\n```'
    if (markdownSourceHasGraphvizFence(source)) warmGraphvizWorker()
    expect(harness.workers).toHaveLength(1)
    expect(harness.totalRequests()).toBe(0)
  })
})
