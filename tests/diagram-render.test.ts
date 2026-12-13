import { beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import {
  markdownSourceHasGraphvizFence,
  markdownSourceHasPlantumlFence
} from '../src/web/features/markdown/markdown-mermaid.js'
import {
  __resetDiagramSvgCacheForTests,
  __setGraphvizWorkerHostForTests,
  __setPlantumlEngineHostForTests,
  createPlantumlSupportFileLoader,
  GraphvizWorkerHost,
  type GraphvizWorkerLike,
  isDiagramLanguage,
  PlantumlEngineHost,
  type PlantumlEngineLike,
  renderDiagramSvg,
  warmGraphvizWorker,
  warmPlantumlEngine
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
 * Bun): success/error mapping, timeout terminate/respawn, FIFO queueing,
 * dedup, and the dispatcher SVG cache are all asserted by
 * counting fake worker calls. Real Graphviz rendering is covered in
 * `tests/browser/diagram-languages.pwspec.ts`.
 *
 * PlantUML renders through the Option B Phase 2 official-engine host, so
 * its cases run against a scriptable fake `renderToString` engine (the real
 * TeaVM build cannot run in Bun): queue serialization, abort-before-start,
 * the 15 s watchdog, auto-wrap, dark/`maxSvgSize` mapping, Phase 0
 * error-picture detection, the support-file loader hook, failed-load
 * retry, and cache hit/miss are all asserted by counting fake engine
 * calls. Real PlantUML rendering is covered in the same Playwright spec.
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

// ---------------------------------------------------------------------------
// Fake PlantUML engine (host adapter tests)
//
// The host adapter is driven against a scriptable fake implementing the
// minimal PlantumlEngineLike surface. The fake records every call (lines +
// options) so tests can assert auto-wrap, dark/`maxSvgSize` mapping, queue
// serialization (max concurrent calls), and cache hit/miss by counting
// engine calls, and script replies by source content — including the
// Phase 0 error-picture shapes (kind-1 source-echo, kind-2 unsupported).
// ---------------------------------------------------------------------------

const PLANTUML_SIMPLE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text x="5" y="20">Alice</text></svg>'
const PLANTUML_KIND1_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text x="5" y="20">PlantUML version $version$</text><text x="5" y="35">cannot include &lt;C4/C4_Context&gt;</text></svg>'
const PLANTUML_KIND2_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><text x="5" y="20">Diagram not supported by this release of PlantUML</text><text x="5" y="35">@startdot is not recognized</text></svg>'
const PLANTUML_HOSTILE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40" onload="alert(1)"><script>alert(1)</script><foreignObject><body xmlns="http://www.w3.org/1999/xhtml">x</body></foreignObject><a href="javascript:alert(1)"><text x="5" y="20" onclick="alert(1)">Alice</text></a></svg>'

type FakePlantumlResponse =
  | { type: 'svg'; svg: string; delayMs?: number }
  | { type: 'error'; message: string; delayMs?: number }
  | { type: 'hang' }

type FakePlantumlResponder = (lines: string[]) => FakePlantumlResponse

function defaultPlantumlResponder(lines: string[]): FakePlantumlResponse {
  const joined = lines.join('\n')
  if (joined.includes('KIND1')) {
    return { type: 'svg', svg: PLANTUML_KIND1_SVG }
  }
  if (joined.includes('@startdot')) {
    return { type: 'svg', svg: PLANTUML_KIND2_SVG }
  }
  if (joined.includes('ERRCB')) {
    return { type: 'error', message: 'engine exploded' }
  }
  if (joined.includes('HANG')) {
    return { type: 'hang' }
  }
  if (joined.includes('SLOW')) {
    return { type: 'svg', svg: PLANTUML_SIMPLE_SVG, delayMs: 120 }
  }
  return { type: 'svg', svg: PLANTUML_SIMPLE_SVG }
}

interface FakePlantumlCall {
  lines: string[]
  options?: { dark?: boolean; maxSvgSize?: number }
}

class FakePlantumlEngine implements PlantumlEngineLike {
  readonly calls: FakePlantumlCall[] = []
  /** Joined lines of each completed call, in callback order. */
  readonly completions: string[] = []
  active = 0
  maxActive = 0
  private hung: Array<{ succeed: (svg: string) => void }> = []

  constructor(private readonly respond: FakePlantumlResponder = defaultPlantumlResponder) {}

  renderToString(
    lines: string[],
    onSuccess: (svg: string) => void,
    onError: (message: string) => void,
    options?: { dark?: boolean; maxSvgSize?: number }
  ): void {
    this.calls.push({ lines, options })
    this.active += 1
    this.maxActive = Math.max(this.maxActive, this.active)
    const response = this.respond(lines)
    const finish = (callback: () => void): void => {
      this.active -= 1
      this.completions.push(lines.join('\n'))
      callback()
    }
    switch (response.type) {
      case 'hang':
        this.hung.push({ succeed: (svg) => finish(() => onSuccess(svg)) })
        return
      case 'svg': {
        const send = (): void => finish(() => onSuccess(response.svg))
        if (response.delayMs !== undefined && response.delayMs > 0) {
          setTimeout(send, response.delayMs)
        } else {
          queueMicrotask(send)
        }
        return
      }
      case 'error': {
        const send = (): void => finish(() => onError(response.message))
        if (response.delayMs !== undefined && response.delayMs > 0) {
          setTimeout(send, response.delayMs)
        } else {
          queueMicrotask(send)
        }
        return
      }
    }
  }

  /** Settles the oldest hung call with a success SVG. */
  releaseHung(svg: string = PLANTUML_SIMPLE_SVG): void {
    this.hung.shift()?.succeed(svg)
  }

  callsFor(marker: string): number {
    return this.calls.filter((call) => call.lines.join('\n').includes(marker)).length
  }
}

interface FakePlantumlHarness {
  engine: FakePlantumlEngine
  host: PlantumlEngineHost
  loads(): number
}

function installFakePlantumlHost(
  respond?: FakePlantumlResponder,
  options: {
    timeoutMs?: number
    failFirstLoads?: number
    supportFileLoader?: (file: string, ok: () => void, fail: (m: string) => void) => boolean
  } = {}
): FakePlantumlHarness {
  const engine = new FakePlantumlEngine(respond)
  let loads = 0
  const host = new PlantumlEngineHost({
    loadEngine: async () => {
      loads += 1
      if (loads <= (options.failFirstLoads ?? 0)) throw new Error('engine load failed')
      return engine
    },
    timeoutMs: options.timeoutMs ?? 1000,
    supportFileLoader: options.supportFileLoader ?? (() => true)
  })
  __setPlantumlEngineHostForTests(host)
  __resetDiagramSvgCacheForTests()
  return { engine, host, loads: () => loads }
}

describe('renderDiagramSvg plantuml (official engine host adapter)', () => {
  beforeEach(() => {
    installFakePlantumlHost()
  })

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
    }
  })

  it('auto-wraps a bare snippet without markers', async () => {
    const harness = installFakePlantumlHost()
    const result = await renderDiagramSvg('plantuml', 'Alice -> Bob: Hello', opts)
    expect(result.ok).toBe(true)
    const lines = harness.engine.calls[0].lines
    expect(lines[0]).toBe('@startuml')
    expect(lines[lines.length - 1]).toBe('@enduml')
    expect(lines.join('\n')).toContain('Alice -> Bob: Hello')
  })

  it('leaves @startmindmap source untouched', async () => {
    const harness = installFakePlantumlHost()
    const source = '@startmindmap\n* Root\n** Branch\n@endmindmap'
    const result = await renderDiagramSvg('plantuml', source, opts)
    expect(result.ok).toBe(true)
    expect(harness.engine.calls[0].lines).toEqual(source.split('\n'))
  })

  it('passes dark mapping and maxSvgSize 0 to the engine', async () => {
    const harness = installFakePlantumlHost()
    await renderDiagramSvg('plantuml', '@startuml\nA->B\n@enduml', {
      ...opts,
      theme: 'dark' as const
    })
    expect(harness.engine.calls[0].options).toEqual({ dark: true, maxSvgSize: 0 })
    await renderDiagramSvg('plantuml', '@startuml\nC->D\n@enduml', opts)
    expect(harness.engine.calls[1].options).toEqual({ dark: false, maxSvgSize: 0 })
  })

  it('serializes concurrent renders (never overlaps, callbacks in order)', async () => {
    const harness = installFakePlantumlHost(() => ({
      type: 'svg',
      svg: PLANTUML_SIMPLE_SVG,
      delayMs: 30
    }))
    const sources = [
      '@startuml\nAAA\n@enduml',
      '@startuml\nBBB\n@enduml',
      '@startuml\nCCC\n@enduml'
    ]
    const results = await Promise.all(sources.map((s) => renderDiagramSvg('plantuml', s, opts)))
    for (const result of results) expect(result.ok).toBe(true)
    expect(harness.engine.maxActive).toBe(1)
    expect(harness.engine.completions).toEqual(sources)
  })

  it('returns cancelled for an already-aborted signal without calling the engine', async () => {
    const harness = installFakePlantumlHost()
    const ac = new AbortController()
    ac.abort()
    expect(
      await renderDiagramSvg('plantuml', '@startuml\nA->B\n@enduml', {
        ...opts,
        signal: ac.signal
      })
    ).toEqual({ ok: false, code: 'cancelled' })
    expect(harness.engine.calls).toHaveLength(0)
  })

  it('settles cancelled without calling the engine when aborted while queued', async () => {
    const harness = installFakePlantumlHost()
    const first = renderDiagramSvg('plantuml', '@startuml\nHANG\n@enduml', opts)
    const ac = new AbortController()
    const second = renderDiagramSvg('plantuml', '@startuml\nQUEUED\n@enduml', {
      ...opts,
      signal: ac.signal
    })
    ac.abort()
    expect(await second).toEqual({ ok: false, code: 'cancelled' })
    harness.engine.releaseHung()
    expect((await first).ok).toBe(true)
    // The queued render was aborted before its turn: the engine never saw it.
    expect(harness.engine.calls).toHaveLength(1)
    expect(harness.engine.callsFor('QUEUED')).toBe(0)
  })

  it('settles cancelled when aborted during flight and discards the result', async () => {
    const harness = installFakePlantumlHost()
    const ac = new AbortController()
    const source = '@startuml\nSLOW\n@enduml'
    const pending = renderDiagramSvg('plantuml', source, { ...opts, signal: ac.signal })
    setTimeout(() => {
      ac.abort()
    }, 10)
    expect(await pending).toEqual({ ok: false, code: 'cancelled' })
    // Let the underlying render settle; its result must have been discarded
    // (not cached), so an identical later render calls the engine again.
    await new Promise((resolve) => setTimeout(resolve, 160))
    const again = await renderDiagramSvg('plantuml', source, opts)
    expect(again.ok).toBe(true)
    expect(harness.engine.callsFor('SLOW')).toBe(2)
  })

  it('times out a hung render and does not start the next until the stale one settles', async () => {
    const harness = installFakePlantumlHost(undefined, { timeoutMs: 40 })
    const hung = renderDiagramSvg('plantuml', '@startuml\nHANG\n@enduml', opts)
    const next = renderDiagramSvg('plantuml', '@startuml\nNEXT\n@enduml', opts)
    const hungResult = await hung
    expect(hungResult.ok).toBe(false)
    if (!hungResult.ok) {
      expect(hungResult.code).toBe('render_error')
      expect(hungResult.detail).toContain('timed out')
    }
    expect(harness.host.engineSuspect).toBe(true)
    // The stale render is still in flight: the queued render must not have
    // started a concurrent engine call.
    expect(harness.engine.calls).toHaveLength(1)
    harness.engine.releaseHung()
    const nextResult = await next
    expect(nextResult.ok).toBe(true)
    expect(harness.engine.calls).toHaveLength(2)
    // A later successful render clears the suspect flag set by the watchdog.
    expect(harness.host.engineSuspect).toBe(false)
  })

  it('settles a queued caller with render_error when the hung engine never settles', async () => {
    // Regression: the watchdog timer was armed only inside `run()`, so a
    // caller queued behind a hung render never armed a timer and pended
    // forever. The queued caller must now settle `timeout` (mapped to
    // `render_error` by the dispatcher) within a bounded grace — one
    // watchdog duration after the engine is marked suspect — without the
    // hung render ever being released, and without a concurrent engine
    // call ever starting.
    const harness = installFakePlantumlHost(undefined, { timeoutMs: 40 })
    const hung = renderDiagramSvg('plantuml', '@startuml\nHANG\n@enduml', opts)
    const queued = renderDiagramSvg('plantuml', '@startuml\nQUEUED\n@enduml', opts)
    const hungResult = await hung
    expect(hungResult.ok).toBe(false)
    if (!hungResult.ok) {
      expect(hungResult.code).toBe('render_error')
      expect(hungResult.detail).toContain('timed out')
    }
    expect(harness.host.engineSuspect).toBe(true)
    // No release of the hung render: the queued caller settles on its own.
    const queuedResult = await queued
    expect(queuedResult.ok).toBe(false)
    if (!queuedResult.ok) {
      expect(queuedResult.code).toBe('render_error')
      expect(queuedResult.detail).toContain('timed out')
    }
    // Single-slot preserved: the queued render never reached the engine.
    expect(harness.engine.calls).toHaveLength(1)
    expect(harness.engine.callsFor('QUEUED')).toBe(0)
    expect(harness.engine.maxActive).toBe(1)
    // Cleanup: releasing the stale render drains the queue (the timed-out
    // queued run settles without an engine call) and a fresh render works.
    harness.engine.releaseHung()
    const after = await renderDiagramSvg('plantuml', '@startuml\nAFTER\n@enduml', opts)
    expect(after.ok).toBe(true)
    expect(harness.engine.callsFor('QUEUED')).toBe(0)
    expect(harness.host.engineSuspect).toBe(false)
  })

  it('converts a kind-1 error picture to render_error with bounded detail', async () => {
    const harness = installFakePlantumlHost()
    const source = '@startuml\n!include <C4/C4_Context>\nKIND1\n@enduml'
    const result = await renderDiagramSvg('plantuml', source, opts)
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.code).toBe('render_error')
      expect(result.detail).toContain('cannot include')
      expect(result.detail).not.toContain('$version$')
      expect(result.detail?.length).toBeLessThanOrEqual(300)
    }
    // Detected errors are never cached.
    await renderDiagramSvg('plantuml', source, opts)
    expect(harness.engine.calls).toHaveLength(2)
  })

  it('converts a kind-2 unsupported-directive picture (@startdot) to render_error', async () => {
    installFakePlantumlHost()
    const result = await renderDiagramSvg(
      'plantuml',
      '@startdot\ndigraph G { A -> B }\n@enddot',
      opts
    )
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.code).toBe('render_error')
      expect(result.detail).toContain('Diagram not supported by this release')
    }
  })

  it('passes a kind-3 marker-less SVG through as ok (documented limitation)', async () => {
    installFakePlantumlHost(() => ({ type: 'svg', svg: PLANTUML_SIMPLE_SVG }))
    const result = await renderDiagramSvg('plantuml', '@startuml\nAlice -> \n@enduml', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      expect(result.svg).toContain('Alice')
    }
  })

  it('strips hostile markup from a hostile PlantUML engine SVG', async () => {
    installFakePlantumlHost(() => ({ type: 'svg', svg: PLANTUML_HOSTILE_SVG }))
    const result = await renderDiagramSvg('plantuml', '@startuml\nAlice -> Bob\n@enduml', opts)
    expect(result.ok).toBe(true)
    if (result.ok) {
      const lower = result.svg.toLowerCase()
      expect(lower).not.toContain('<script')
      expect(lower).not.toContain('foreignobject')
      expect(lower).not.toContain('javascript:')
      expect(lower).not.toContain('alert(1)')
      expect(result.svg).not.toMatch(/\son\w+\s*=/i)
      expect(result.svg).toContain('Alice')
    }
  })

  it('maps an engine error callback to render_error with bounded detail', async () => {
    installFakePlantumlHost()
    const result = await renderDiagramSvg('plantuml', '@startuml\nERRCB\n@enduml', opts)
    expect(result.ok).toBe(false)
    if (!result.ok) {
      expect(result.code).toBe('render_error')
      expect(result.detail).toContain('engine exploded')
      expect(result.detail?.length).toBeLessThanOrEqual(300)
    }
  })

  it('serves a second identical render from cache without a new engine call', async () => {
    const harness = installFakePlantumlHost()
    const source = '@startuml\nA->B\n@enduml'
    const first = await renderDiagramSvg('plantuml', source, opts)
    const second = await renderDiagramSvg('plantuml', source, opts)
    expect(first.ok).toBe(true)
    expect(second.ok).toBe(true)
    expect(harness.engine.calls).toHaveLength(1)
  })

  it('misses the cache when the theme changes', async () => {
    const harness = installFakePlantumlHost()
    const source = '@startuml\nA->B\n@enduml'
    await renderDiagramSvg('plantuml', source, opts)
    await renderDiagramSvg('plantuml', source, { ...opts, theme: 'dark' as const })
    expect(harness.engine.calls).toHaveLength(2)
  })

  it('forgets a failed load so the next render retries', async () => {
    const harness = installFakePlantumlHost(undefined, { failFirstLoads: 1 })
    const source = '@startuml\nA->B\n@enduml'
    const failed = await renderDiagramSvg('plantuml', source, opts)
    expect(failed).toEqual({ ok: false, code: 'render_error', detail: 'engine load failed' })
    const retried = await renderDiagramSvg('plantuml', source, opts)
    expect(retried.ok).toBe(true)
    expect(harness.loads()).toBe(2)
  })
})

describe('plantuml support-file loader hook', () => {
  it('imports a known support file and calls ok', async () => {
    const imported: string[] = []
    const loader = createPlantumlSupportFileLoader(
      new Map([
        [
          'themes.js',
          async () => {
            imported.push('themes.js')
          }
        ]
      ])
    )
    const outcome = await new Promise<string>((resolve) => {
      const handled = loader(
        'themes.js',
        () => resolve('ok'),
        (message) => resolve(`fail:${message}`)
      )
      expect(handled).toBe(true)
    })
    expect(outcome).toBe('ok')
    expect(imported).toEqual(['themes.js'])
  })

  it('fails an unknown support file with a message', async () => {
    const loader = createPlantumlSupportFileLoader(new Map())
    const outcome = await new Promise<string>((resolve) => {
      const handled = loader(
        'bogus.js',
        () => resolve('ok'),
        (message) => resolve(message)
      )
      expect(handled).toBe(true)
    })
    expect(outcome).toContain('bogus.js')
  })

  it('registers the support loader on globalThis before the first render', async () => {
    const supportFileLoader = (): boolean => true
    installFakePlantumlHost(undefined, { supportFileLoader })
    await renderDiagramSvg('plantuml', '@startuml\nA->B\n@enduml', opts)
    const host = globalThis as { PLANTUML_STDLIB_LOADER?: unknown }
    expect(host.PLANTUML_STDLIB_LOADER).toBe(supportFileLoader)
  })
})

describe('warmPlantumlEngine idle warm-up', () => {
  /**
   * The Markdown workspace warms the PlantUML engine at idle time only when
   * the loaded source contains a plantuml/puml fence: its effect guards on
   * `markdownSourceHasPlantumlFence(source)` and calls `warmPlantumlEngine()`
   * (import + Viz hand-over, no render). As with the Graphviz warm-up below,
   * this pins the two production primitives the effect composes — the fence
   * scan and the at-most-once engine load — against the fake-engine seam.
   * The scan's own true/false cases are covered in
   * `tests/markdown-mermaid.test.ts`.
   */
  it('loads the engine exactly once on warm and sends no render', async () => {
    const harness = installFakePlantumlHost()
    warmPlantumlEngine()
    warmPlantumlEngine()
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(harness.loads()).toBe(1)
    expect(harness.engine.calls).toHaveLength(0)
  })

  it('does not load the engine when the source has no plantuml fence', async () => {
    const harness = installFakePlantumlHost()
    const sourcesWithoutPlantumlFence = [
      '# Plain note\n\nNo diagrams here.',
      '```mermaid\ngraph TD; A-->B;\n```',
      '```dot\ndigraph G { A -> B }\n```',
      'Use the `plantuml` fence for UML diagrams.',
      '@startuml\nA -> B\n@enduml'
    ]
    for (const source of sourcesWithoutPlantumlFence) {
      // The workspace guard, verbatim: no fence, no warm-up.
      if (markdownSourceHasPlantumlFence(source)) warmPlantumlEngine()
    }
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(harness.loads()).toBe(0)
  })

  it('loads the engine when the source has a plantuml fence', async () => {
    const harness = installFakePlantumlHost()
    const source = '```puml\n@startuml\nA -> B\n@enduml\n```'
    if (markdownSourceHasPlantumlFence(source)) warmPlantumlEngine()
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(harness.loads()).toBe(1)
    expect(harness.engine.calls).toHaveLength(0)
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

  it('runs concurrent distinct diagrams FIFO, none cancelled', async () => {
    const harness = installFakeGraphvizHost(() => ({
      type: 'svg',
      svg: SIMPLE_SVG,
      delayMs: 60
    }))
    const resolutionOrder: string[] = []
    const track = <T>(label: string, promise: Promise<T>): Promise<T> =>
      promise.then((result) => {
        resolutionOrder.push(label)
        return result
      })
    const a = track('A', renderDiagramSvg('graphviz', 'digraph { A }', opts))
    const b = track('B', renderDiagramSvg('graphviz', 'digraph { B }', opts))
    const c = track('C', renderDiagramSvg('graphviz', 'digraph { C }', opts))
    const [ra, rb, rc] = await Promise.all([a, b, c])
    expect(ra.ok).toBe(true)
    expect(rb.ok).toBe(true)
    expect(rc.ok).toBe(true)
    // Every distinct diagram reached the worker, in arrival order.
    expect(harness.totalRequests()).toBe(3)
    expect(harness.workers[0].requests.map((r) => r.source)).toEqual([
      'digraph { A }',
      'digraph { B }',
      'digraph { C }'
    ])
    expect(resolutionOrder).toEqual(['A', 'B', 'C'])
  })

  it('dedups a concurrent render that matches a queued request', async () => {
    const harness = installFakeGraphvizHost(() => ({
      type: 'svg',
      svg: SIMPLE_SVG,
      delayMs: 40
    }))
    const a = renderDiagramSvg('graphviz', 'digraph { A }', opts)
    const b1 = renderDiagramSvg('graphviz', 'digraph { B }', opts)
    const b2 = renderDiagramSvg('graphviz', 'digraph { B }', opts)
    const [ra, rb1, rb2] = await Promise.all([a, b1, b2])
    expect(ra.ok).toBe(true)
    expect(rb1.ok).toBe(true)
    expect(rb2.ok).toBe(true)
    // B was queued behind A and shared by both callers: one worker call.
    expect(harness.requestsFor('digraph { B }')).toBe(1)
    expect(harness.totalRequests()).toBe(2)
  })

  it('times out the hung render; queued requests proceed on a fresh worker', async () => {
    const harness = installFakeGraphvizHost(defaultGraphvizResponder, { timeoutMs: 40 })
    const hung = renderDiagramSvg('graphviz', 'digraph { HANG }', opts)
    const queuedB = renderDiagramSvg('graphviz', 'digraph { B }', opts)
    const queuedC = renderDiagramSvg('graphviz', 'digraph { C }', opts)
    const [rh, rb, rc] = await Promise.all([hung, queuedB, queuedC])
    expect(rh.ok).toBe(false)
    if (!rh.ok) {
      expect(rh.code).toBe('render_error')
      expect(rh.detail).toContain('timed out')
    }
    // B and C never started, so they did not time out: they ran FIFO on
    // the respawned worker.
    expect(rb.ok).toBe(true)
    expect(rc.ok).toBe(true)
    expect(harness.requestsFor('digraph { B }')).toBe(1)
    expect(harness.requestsFor('digraph { C }')).toBe(1)
    expect(harness.workers).toHaveLength(2)
    expect(harness.workers[0].terminated).toBe(true)
    expect(harness.workers[1].requests.map((r) => r.source)).toEqual([
      'digraph { B }',
      'digraph { C }'
    ])
  })

  it('rejects only the in-flight render when the worker errors; queued proceed', async () => {
    const harness = installFakeGraphvizHost(() => ({
      type: 'svg',
      svg: SIMPLE_SVG,
      delayMs: 60
    }))
    const a = renderDiagramSvg('graphviz', 'digraph { A }', opts)
    const b = renderDiagramSvg('graphviz', 'digraph { B }', opts)
    const c = renderDiagramSvg('graphviz', 'digraph { C }', opts)
    expect(harness.workers).toHaveLength(1)
    harness.workers[0].emitError()
    const [ra, rb, rc] = await Promise.all([a, b, c])
    expect(ra).toEqual({ ok: false, code: 'render_error' })
    expect(rb.ok).toBe(true)
    expect(rc.ok).toBe(true)
    expect(harness.requestsFor('digraph { B }')).toBe(1)
    expect(harness.requestsFor('digraph { C }')).toBe(1)
    expect(harness.workers).toHaveLength(2)
    expect(harness.workers[1].requests.map((r) => r.source)).toEqual([
      'digraph { B }',
      'digraph { C }'
    ])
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
