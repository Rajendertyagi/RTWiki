import { afterAll, beforeAll, describe, expect, it, mock } from 'bun:test'
import { fileURLToPath } from 'node:url'
import * as oxboxModule from 'oxbox'
import { RENDER_MAX_CODE_BYTES, RENDER_MAX_PAYLOAD_BYTES } from '../src/shared/constants/index.js'
import type { PageType } from '../src/shared/contracts/pages.js'
import { parseCodeContent } from '../src/shared/schemas/code-content.js'
import {
  createEmptyRenderContent,
  parseRenderContent,
  serializeRenderContent
} from '../src/shared/schemas/render-content.js'
import { UI_TEXT } from '../src/web/config/index.js'
import { PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'
import { compileRenderSource } from '../src/web/features/render-note/compiler.js'
import { adaptCompiledModule } from '../src/web/features/render-note/compiler-adapt.js'
import {
  createRenderApi,
  RENDER_REQUEST_OPS,
  type RenderRequestOp
} from '../src/web/features/render-note/render-mount.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Pure resolution of a Render Note's linked source record.
 *
 * Only a living Code Note is accepted. A missing, deleted or retyped target
 * resolves to null so the caller reports it instead of executing stale bytes.
 * This lived in `src/web/features/render-note/render-source.ts` until the
 * deep audit found no production importer — only this test — so the helper
 * moved here with its tests rather than keeping a production module alive
 * for a test-only consumer.
 */
interface LinkablePage {
  id: string
  title: string
  pageType: PageType
  content: string
}

interface ResolvedRenderSource {
  title: string
  source: string
}

function resolveLinkedSource(
  sourceId: string,
  linkablePages: readonly LinkablePage[]
): ResolvedRenderSource | null {
  if (sourceId.length === 0) return null
  const page = linkablePages.find((entry) => entry.id === sourceId)
  if (page?.pageType !== 'code') return null
  const parsed = parseCodeContent(page.content)
  return parsed.ok ? { title: page.title, source: parsed.content.source } : null
}

/**
 * Phase 10 — Render Note. These tests exercise the pure contract of the
 * main-app mount (ADR-048): schema, compiler, the direct `api` object and
 * source resolution. Browser-only behaviour (actual execution in the built
 * app) is covered by the Playwright specs.
 */

describe('Render Note content schema', () => {
  it('creates an enabled JSX component note by default (ADR-048)', () => {
    const content = createEmptyRenderContent()
    expect(content.version).toBe(2)
    expect(content.source).toBe('')
    expect(content.mode).toBe('component')
    expect(content.enabled).toBe(true)
    expect(content.language).toBe('jsx')
  })

  it('preserves a stored disabled flag exactly (disable switch persistence)', () => {
    const parsed = parseRenderContent(
      JSON.stringify({
        version: 2,
        source: 'x',
        mode: 'component',
        enabled: false,
        language: 'jsx'
      })
    )
    expect(parsed.ok).toBe(true)
    if (parsed.ok) expect(parsed.content.enabled).toBe(false)
  })

  it('round-trips a canonical v2 document exactly', () => {
    const content = {
      version: 2 as const,
      source: 'export default function App() { return <div /> }',
      mode: 'script' as const,
      enabled: true,
      language: 'tsx' as const
    }
    const parsed = parseRenderContent(serializeRenderContent(content))
    expect(parsed.ok).toBe(true)
    if (parsed.ok) expect(parsed.content).toEqual(content)
  })

  it('reads a v1 document as JSX and upgrades it in memory', () => {
    const parsed = parseRenderContent(
      JSON.stringify({ version: 1, source: '<p>old</p>', mode: 'component', enabled: true })
    )
    expect(parsed.ok).toBe(true)
    if (parsed.ok) {
      expect(parsed.content.version).toBe(2)
      expect(parsed.content.language).toBe('jsx')
      expect(parsed.content.source).toBe('<p>old</p>')
      expect(parsed.content.enabled).toBe(true)
    }
  })

  it('rejects unknown keys instead of silently dropping author data', () => {
    const parsed = parseRenderContent(
      JSON.stringify({ ...createEmptyRenderContent(), surprise: true })
    )
    expect(parsed.ok).toBe(false)
  })

  it('rejects a future version or an unknown language rather than misreading it', () => {
    expect(
      parseRenderContent(JSON.stringify({ ...createEmptyRenderContent(), version: 3 })).ok
    ).toBe(false)
    expect(
      parseRenderContent(JSON.stringify({ ...createEmptyRenderContent(), language: 'python' })).ok
    ).toBe(false)
  })

  it('rejects malformed JSON with a readable error', () => {
    const parsed = parseRenderContent('{not json')
    expect(parsed.ok).toBe(false)
    if (!parsed.ok) expect(parsed.error).toContain('canonical JSON')
  })
})

describe('oxbox compiler integration', () => {
  /*
   * Force the direct (in-process) compiler path for these tests.
   *
   * `sharedDom()` later in this file installs a jsdom `window` global, and the
   * compiler prefers its Web Worker whenever `window` and `Worker` exist. A
   * real Worker cannot load the browser worker module under `bun test`, so the
   * tests would exercise worker plumbing instead of the transform. Hiding both
   * globals here (and restoring them afterwards) keeps these tests about the
   * compiler itself; the worker path has its own test below.
   */
  let prevWindow: unknown
  let prevWorker: unknown
  beforeAll(() => {
    const globals = globalThis as unknown as Record<string, unknown>
    prevWindow = globals.window
    prevWorker = globals.Worker
    delete globals.window
    delete globals.Worker
  })
  afterAll(() => {
    const globals = globalThis as unknown as Record<string, unknown>
    globals.window = prevWindow
    globals.Worker = prevWorker
  })

  it('uses the React 19 automatic runtime with local jsx-runtime imports', async () => {
    const result = await compileRenderSource(
      'import { useState } from "react"; export default function Note({ title }) { const [n, setN] = useState(0); return <section><h1>{title}</h1><button onClick={() => setN(n + 1)}>{n}</button></section>; }',
      'component',
      'jsx'
    )
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(result.code).toContain('__rtwikiModules["react/jsx-runtime"]')
    expect(result.code).toContain('jsx: _jsx')
    expect(result.code).toContain('jsxs: _jsxs')
    expect(result.code).toContain('useState')
    expect(result.code).toContain('__rtwikiRender.mountComponent(__rtwikiDefault)')
    expect(result.code).not.toContain('import ')
    expect(result.code).not.toContain('export default')
  })

  it('runs a normal JS Code Note as an imperative script through the same flow', async () => {
    const result = await compileRenderSource(
      'const el = document.createElement("p"); el.textContent = "hello"; document.body.appendChild(el);',
      'script',
      'jsx'
    )
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(result.code).toContain('__rtwikiRender.runScript()')
    expect(result.code).not.toContain('mountComponent')
  })

  it('surfaces structured compile errors instead of returning blank code', async () => {
    const result = await compileRenderSource(
      'export default function Broken() { return <div>unclosed',
      'component',
      'jsx'
    )
    expect(result.ok).toBe(false)
    if (!result.ok) expect(result.error.length).toBeGreaterThan(0)
  })

  it('rejects imports outside the three local React modules', () => {
    const result = adaptCompiledModule(
      'import fs from "node:fs";\nexport default function X(){return null;}',
      'component'
    )
    expect(result.ok).toBe(false)
    if (!result.ok) expect(result.error).toContain('not allowed')
  })

  it('rewrites named, default and namespace imports to the local module table', () => {
    const result = adaptCompiledModule(
      'import React, { useState as s } from "react";\nimport * as JSX from "react/jsx-runtime";\nexport default function X(){return null;}',
      'component'
    )
    expect(result.ok).toBe(true)
    if (!result.ok) return
    expect(result.code).toContain('const React = __rtwikiModules["react"].default;')
    expect(result.code).toContain('const { useState: s } = __rtwikiModules["react"];')
    expect(result.code).toContain('const JSX = __rtwikiModules["react/jsx-runtime"];')
  })

  it('rejects unsupported named exports', () => {
    const result = adaptCompiledModule('export const x = 1;', 'component')
    expect(result.ok).toBe(false)
  })

  it('bounds the source size before compiling', async () => {
    const result = await compileRenderSource('x'.repeat(RENDER_MAX_CODE_BYTES + 1), 'script', 'jsx')
    expect(result.ok).toBe(false)
    if (!result.ok) expect(result.error).toContain('too large')
  })
})

describe('compiler worker fallback and init retry (obs 1)', () => {
  it('reports a worker infrastructure failure instead of compiling on the UI thread', async () => {
    // Fresh module state: workerBroken=false, no live worker. This makes the
    // test deterministic regardless of earlier compile tests in the same file.
    const mod = await import(
      `../src/web/features/render-note/compiler.js?obs1-worker-fallback=${Date.now()}`
    )
    const prevWindow = (globalThis as unknown as { window?: unknown }).window
    const prevWorker = (globalThis as unknown as { Worker?: unknown }).Worker
    let workerConstructed = 0
    try {
      ;(globalThis as unknown as { window: unknown }).window = globalThis
      ;(globalThis as unknown as { Worker: unknown }).Worker = class BrokenWorker {
        constructor() {
          workerConstructed += 1
          throw new Error('Worker unavailable')
        }
      }
      const result = await mod.compileRenderSource(
        'export default function Note(){ return <div>Hello</div>; }',
        'component',
        'jsx'
      )
      expect(workerConstructed).toBeGreaterThan(0)
      expect(result.ok).toBe(false)
      if (result.ok) return
      expect(result.error).toContain('worker could not start')

      // A later call must not silently compile on the UI thread either: the
      // worker failure stays reported until the page is reloaded.
      const later = await mod.compileRenderSource(
        'export default function Note(){ return <div>Again</div>; }',
        'component',
        'jsx'
      )
      expect(later.ok).toBe(false)
      if (!later.ok) expect(later.error).toContain('failed earlier')
    } finally {
      if (prevWorker === undefined) {
        delete (globalThis as unknown as { Worker?: unknown }).Worker
      } else {
        ;(globalThis as unknown as { Worker: unknown }).Worker = prevWorker
      }
      if (prevWindow === undefined) {
        delete (globalThis as unknown as { window?: unknown }).window
      } else {
        ;(globalThis as unknown as { window: unknown }).window = prevWindow
      }
    }
  })

  it('returns a structured failure in a browser without Worker instead of importing compiler-core', async () => {
    const mod = await import(
      `../src/web/features/render-note/compiler.js?browser-no-worker=${Date.now()}`
    )
    const globals = globalThis as unknown as { window?: unknown; Worker?: unknown }
    const prevWindow = globals.window
    const prevWorker = globals.Worker
    try {
      globals.window = globalThis
      delete globals.Worker
      const result = await mod.compileRenderSource(
        'export default function Note(){ return <div>Hello</div>; }',
        'component',
        'jsx'
      )
      expect(result.ok).toBe(false)
      if (!result.ok) {
        expect(result.error).toContain('worker is unavailable')
      }
    } finally {
      if (prevWorker === undefined) {
        delete globals.Worker
      } else {
        globals.Worker = prevWorker
      }
      if (prevWindow === undefined) {
        delete globals.window
      } else {
        globals.window = prevWindow
      }
    }
  })

  it('times out a hung worker, surfaces the error, and retries with a fresh worker', async () => {
    // Fresh module state: no live worker, workerBroken=false. The first fake
    // worker never replies (a hung compile); the deadline must settle the
    // pending request instead of leaving the note pending forever, terminate
    // the hung worker, and let the next compile spawn a fresh one — without
    // ever compiling on the UI thread as a fallback.
    const mod = await import(
      `../src/web/features/render-note/compiler.js?obs1-worker-timeout=${Date.now()}`
    )
    const prevWindow = (globalThis as unknown as { window?: unknown }).window
    const prevWorker = (globalThis as unknown as { Worker?: unknown }).Worker
    let workerConstructed = 0
    const terminated: boolean[] = []
    try {
      ;(globalThis as unknown as { window: unknown }).window = globalThis
      ;(globalThis as unknown as { Worker: unknown }).Worker = class FakeWorker {
        onmessage: ((event: { data: unknown }) => void) | null = null
        onerror: ((event: unknown) => void) | null = null
        constructor() {
          workerConstructed += 1
          terminated.push(false)
        }
        postMessage(message: { id: number }): void {
          // Only the second worker ever answers; the first hangs.
          if (workerConstructed < 2) return
          this.onmessage?.({ data: { id: message.id, ok: true, code: 'fresh-worker-code' } })
        }
        terminate(): void {
          terminated[workerConstructed - 1] = true
        }
      }
      mod.__setRenderCompilerWorkerTimeoutMsForTests(50)
      const hung = await mod.compileRenderSource(
        'export default function Note(){ return <div>Hello</div>; }',
        'component',
        'jsx'
      )
      expect(hung.ok).toBe(false)
      if (!hung.ok) expect(hung.error).toContain('timed out')
      expect(workerConstructed).toBe(1)
      expect(terminated[0], 'the hung worker must be terminated on timeout').toBe(true)

      const retried = await mod.compileRenderSource(
        'export default function Note(){ return <div>Again</div>; }',
        'component',
        'jsx'
      )
      expect(workerConstructed, 'the next compile must spawn a fresh worker').toBe(2)
      expect(retried.ok).toBe(true)
      if (retried.ok) expect(retried.code).toBe('fresh-worker-code')
    } finally {
      mod.__setRenderCompilerWorkerTimeoutMsForTests(null)
      if (prevWorker === undefined) {
        delete (globalThis as unknown as { Worker?: unknown }).Worker
      } else {
        ;(globalThis as unknown as { Worker: unknown }).Worker = prevWorker
      }
      if (prevWindow === undefined) {
        delete (globalThis as unknown as { window?: unknown }).window
      } else {
        ;(globalThis as unknown as { window: unknown }).window = prevWindow
      }
    }
  })

  it('retries init after a rejected init() (initPromise cleared on rejection)', async () => {
    // Force the direct path: the worker path has its own test above, and this
    // one is about oxbox init retry. Ambient jsdom/window globals must not
    // redirect it into worker plumbing.
    const globals = globalThis as unknown as Record<string, unknown>
    const prevWindow = globals.window
    const prevWorker = globals.Worker
    delete globals.window
    delete globals.Worker
    let initCalls = 0
    mock.module('oxbox', () => ({
      init: async () => {
        initCalls += 1
        if (initCalls === 1) throw new Error('transient init failure')
      },
      transformSync: (_file: string, source: string) => ({
        code: source,
        errors: []
      })
    }))
    try {
      // The init cache lives in the compile core, so the fresh instance must
      // be the core itself; a fresh compiler.js would still share it.
      const mod = await import(
        `../src/web/features/render-note/compiler-core.js?obs1-retry=${Date.now()}`
      )
      const first = await mod.compileRenderSourceCore(
        'export default function N(){ return <div/> }',
        'component',
        'jsx'
      )
      expect(first.ok).toBe(false)
      if (!first.ok) expect(first.error).toContain('The Render compiler could not start')

      const second = await mod.compileRenderSourceCore(
        'export default function N(){ return <div/> }',
        'component',
        'jsx'
      )
      expect(second.ok).toBe(true)
      if (!second.ok) return
      expect(second.code).toContain('__rtwikiRender.mountComponent(__rtwikiDefault)')
      expect(initCalls).toBeGreaterThanOrEqual(2)
    } finally {
      globals.window = prevWindow
      globals.Worker = prevWorker
      mock.module('oxbox', () => oxboxModule)
      mock.restore()
    }
  })
})

describe('direct api (ADR-048 main-app mount)', () => {
  it('allowlists only the three actions', () => {
    expect(RENDER_REQUEST_OPS).toEqual(['readNote', 'createNote', 'showMessage'])
  })

  it('delegates readCurrentNote, createNote and showMessage to the host handler', async () => {
    const calls: Array<{ op: RenderRequestOp; payload: Record<string, unknown> }> = []
    const api = createRenderApi(async (op, payload) => {
      calls.push({ op, payload })
      return { ok: true, value: { op } }
    })
    await expect(api.readCurrentNote()).resolves.toEqual({ op: 'readNote' })
    await expect(api.createNote({ title: 'A note', content: 'body' })).resolves.toEqual({
      op: 'createNote'
    })
    await expect(api.showMessage('hello')).resolves.toEqual({ op: 'showMessage' })
    expect(calls).toEqual([
      { op: 'readNote', payload: {} },
      { op: 'createNote', payload: { title: 'A note', content: 'body' } },
      { op: 'showMessage', payload: { message: 'hello' } }
    ])
  })

  it('rejects an empty title or message before reaching the host', async () => {
    const api = createRenderApi(async () => ({ ok: true }))
    await expect(api.createNote({ title: '' })).rejects.toThrow('title is required')
    await expect(api.showMessage('')).rejects.toThrow('message is required')
  })

  it('surfaces a refused host request as a rejection', async () => {
    const api = createRenderApi(async () => ({ ok: false }))
    await expect(api.readCurrentNote()).rejects.toThrow('refused')
  })

  it('rejects a payload over the byte cap', async () => {
    const api = createRenderApi(async () => ({ ok: true }))
    const big = 'x'.repeat(RENDER_MAX_PAYLOAD_BYTES + 1)
    await expect(api.createNote({ title: 't', content: big })).rejects.toThrow('too large')
  })
})

describe('linked source resolution', () => {
  const codeContent = JSON.stringify({
    version: 1,
    language: 'jsx',
    source: 'export default () => null;'
  })

  it('resolves a living Code Note by stable id', () => {
    const resolved = resolveLinkedSource('code-1', [
      { id: 'code-1', title: 'Widget', pageType: 'code', content: codeContent }
    ])
    expect(resolved).toEqual({ title: 'Widget', source: 'export default () => null;' })
  })

  it('refuses a missing, deleted or retyped target', () => {
    expect(resolveLinkedSource('', [])).toBeNull()
    expect(resolveLinkedSource('missing', [])).toBeNull()
    expect(
      resolveLinkedSource('code-1', [
        { id: 'code-1', title: 'Widget', pageType: 'markdown', content: codeContent }
      ])
    ).toBeNull()
  })

  it('refuses malformed Code Note content', () => {
    expect(
      resolveLinkedSource('code-1', [
        { id: 'code-1', title: 'Widget', pageType: 'code', content: '{bad' }
      ])
    ).toBeNull()
  })
})

describe('main-app mount source contract (ADR-048)', () => {
  const readSource = async (relative: string): Promise<string> =>
    await Bun.file(fileURLToPath(new URL(relative, import.meta.url))).text()

  it('mounts host-side with no iframe and no message bridge', async () => {
    const mount = await readSource('../src/web/features/render-note/render-mount.tsx')
    expect(mount).not.toContain('<iframe')
    expect(mount).not.toContain("addEventListener('message'")
    expect(mount).toContain("from 'react/jsx-runtime'")
    expect(mount).toContain('createRenderApi')
  })

  it('keeps the retired frame runtime out of the host workspace module', async () => {
    const workspace = await readSource('../src/web/features/render-note/render-note-workspace.tsx')
    expect(workspace).not.toContain('frame-runtime')
    expect(workspace).toContain('render-mount.js')
    const registry = await readSource('../src/web/features/pages/page-type-registry.ts')
    expect(registry).toContain('render-note/render-note-workspace.js')
  })
})

// The disabled state is a DOM-observable guarantee: no code executes at all
// while the per-note switch is off. Mount the real component in the shared
// jsdom to assert that, not just the prop wiring.
let dom: ReturnType<typeof sharedDom>
let renderMountModule: typeof import('../src/web/features/render-note/render-mount.js')
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator

beforeAll(async () => {
  dom = sharedDom()
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number): void => dom.window.clearTimeout(id)
  globals.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
  if (typeof globals.ResizeObserver === 'undefined') {
    globals.ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
  }
  console.error = () => {}
  renderMountModule = await import('../src/web/features/render-note/render-mount.js')
})

afterAll(() => {
  console.error = realConsoleError
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.navigator = realNavigator
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
})

type ActFn = (cb: () => void | Promise<void>) => Promise<void>

async function getAct(): Promise<ActFn> {
  const React = await import('react')
  return (React as unknown as { act: ActFn }).act
}

interface MountedRender {
  container: HTMLDivElement
  root: { unmount: () => void }
  errors: string[]
  readyCalls: number[]
  requestCalls: Array<{ op: RenderRequestOp; payload: Record<string, unknown> }>
}

async function mountRender(options: {
  code: string
  enabled?: boolean
  mode?: 'component' | 'script'
}): Promise<MountedRender> {
  const React = await import('react')
  const act = await getAct()
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  const errors: string[] = []
  const readyCalls: number[] = []
  const requestCalls: Array<{ op: RenderRequestOp; payload: Record<string, unknown> }> = []
  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(renderMountModule.RenderMount, {
          code: options.code,
          mode: options.mode ?? 'script',
          enabled: options.enabled ?? true,
          onReady: () => {
            readyCalls.push(1)
          },
          onError: (message: string) => {
            errors.push(message)
          },
          onRequest: async (op: RenderRequestOp, payload: Record<string, unknown>) => {
            requestCalls.push({ op, payload })
            return { ok: true, value: { op } }
          }
        })
      )
    )
  })
  return { container, root, errors, readyCalls, requestCalls }
}

async function cleanupRender(mounted: MountedRender): Promise<void> {
  const act = await getAct()
  await act(async () => {
    mounted.root.unmount()
  })
  mounted.container.remove()
}

describe('RenderMount disabled switch', () => {
  it('executes nothing and shows the placeholder while disabled', async () => {
    const mounted = await mountRender({ code: '__rtwikiRender.runScript();', enabled: false })
    try {
      expect(
        mounted.container.querySelector('[data-testid="render-mount-disabled"]')
      ).not.toBeNull()
      expect(mounted.container.querySelector('iframe')).toBeNull()
      expect(mounted.readyCalls).toEqual([])
      expect(mounted.errors).toEqual([])
    } finally {
      await cleanupRender(mounted)
    }
  })
})

describe('RenderMount main-app execution', () => {
  it('runs script-mode code in the main app and reports ready', async () => {
    const mounted = await mountRender({
      code: "window.__phase10Ran = true; api.showMessage('from-script'); __rtwikiRender.runScript();"
    })
    try {
      expect(mounted.container.querySelector('iframe')).toBeNull()
      expect(mounted.container.querySelector('[data-testid="render-note-mount"]')).not.toBeNull()
      expect(
        mounted.container
          .querySelector('[data-testid="render-frame"]')
          ?.getAttribute('data-render-status')
      ).toBe('ready')
      expect(mounted.readyCalls).toHaveLength(1)
      expect(mounted.requestCalls).toEqual([
        { op: 'showMessage', payload: { message: 'from-script' } }
      ])
      expect((dom.window as unknown as { __phase10Ran?: boolean }).__phase10Ran).toBe(true)
    } finally {
      delete (dom.window as unknown as { __phase10Ran?: boolean }).__phase10Ran
      await cleanupRender(mounted)
    }
  })

  it('mounts a component with the api prop, with no iframe', async () => {
    const code = [
      'function C(props) {',
      '  props.api.readCurrentNote();',
      "  return __rtwikiModules['react'].default.createElement('p', { 'data-testid': 'phase10-out' }, 'mounted');",
      '}',
      '__rtwikiRender.mountComponent(C);'
    ].join('\n')
    const mounted = await mountRender({ code, mode: 'component' })
    try {
      expect(mounted.container.querySelector('iframe')).toBeNull()
      expect(mounted.container.querySelector('[data-testid="phase10-out"]')?.textContent).toBe(
        'mounted'
      )
      expect(mounted.requestCalls).toEqual([{ op: 'readNote', payload: {} }])
      expect(
        mounted.container
          .querySelector('[data-testid="render-frame"]')
          ?.getAttribute('data-render-status')
      ).toBe('ready')
    } finally {
      await cleanupRender(mounted)
    }
  })

  it('surfaces a throwing script as the runtime error state', async () => {
    const mounted = await mountRender({ code: "throw new Error('boom');" })
    try {
      expect(mounted.errors).toEqual([UI_TEXT.renderFrameRuntimeError])
      expect(
        mounted.container
          .querySelector('[data-testid="render-frame"]')
          ?.getAttribute('data-render-status')
      ).toBe('error')
    } finally {
      await cleanupRender(mounted)
    }
  })

  it('rejects a non-function default export', async () => {
    const mounted = await mountRender({
      code: '__rtwikiRender.mountComponent(42);',
      mode: 'component'
    })
    try {
      expect(mounted.errors).toEqual([UI_TEXT.renderFrameRuntimeError])
    } finally {
      await cleanupRender(mounted)
    }
  })

  it('restores the host globals on unmount', async () => {
    const mounted = await mountRender({ code: '__rtwikiRender.runScript();' })
    await cleanupRender(mounted)
    const win = dom.window as unknown as Record<string, unknown>
    expect(win.__rtwikiRender).toBeUndefined()
    expect(win.__rtwikiModules).toBeUndefined()
    expect(win.api).toBeUndefined()
  })
})

describe('Render Note creation options (F2)', () => {
  it('registry exposes render and file as creatable editor types', () => {
    const creatable = Object.values(PAGE_TYPE_REGISTRY)
      .filter((meta) => meta.editor !== null)
      .map((meta) => meta.id)
    expect(creatable).toContain('render')
    expect(creatable).toContain('file')
    expect(creatable).toContain('code')
  })
})
