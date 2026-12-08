import { afterAll, afterEach, beforeAll, describe, expect, it, jest, mock } from 'bun:test'
import { fileURLToPath } from 'node:url'
import * as oxboxModule from 'oxbox'
import {
  RENDER_BRIDGE_VERSION,
  RENDER_FRAME_RUNTIME_PATH,
  RENDER_HEARTBEAT_TIMEOUT_MS,
  RENDER_MAX_CODE_BYTES,
  RENDER_MAX_PAYLOAD_BYTES,
  RENDER_RATE_LIMIT_MAX,
  RENDER_RATE_WINDOW_MS,
  RENDER_READY_TIMEOUT_MS
} from '../src/shared/constants/index.js'
import {
  createEmptyRenderContent,
  parseRenderContent,
  serializeRenderContent
} from '../src/shared/schemas/render-content.js'
import { UI_TEXT } from '../src/web/config/index.js'
import { PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'
import {
  adaptCompiledModule,
  compileRenderSource
} from '../src/web/features/render-note/compiler.js'
import {
  buildRenderCsp,
  buildRenderDocument,
  escapeScriptContent,
  generateRenderChannelId,
  RenderBuildError
} from '../src/web/features/render-note/render-document.js'
import type { RenderRequestResult } from '../src/web/features/render-note/render-frame.js'
import {
  isRenderRequestOp,
  isValidRenderFrameMessage,
  isValidRenderHostMessage,
  type RenderRequestOp
} from '../src/web/features/render-note/render-messages.js'
import { resolveLinkedSource } from '../src/web/features/render-note/render-source.js'
import { sharedDom } from './utils/dom-harness.js'

const CHANNEL = '0123456789abcdef0123456789abcdef'
const NONCE = 'YWJjZGVmZ2hpamtsbW5vcA=='

/**
 * Phase 10 — Render Note. These tests exercise the pure contract of the
 * isolated runtime: schema, compiler, srcdoc/CSP, bridge validation and source
 * resolution. Browser-only behaviour (actual iframe execution, WebView2) is
 * covered by the Phase 0 Playwright proof and reported as unverified here.
 */

describe('Render Note content schema', () => {
  it('creates a disabled JSX component note by default', () => {
    const content = createEmptyRenderContent()
    expect(content.version).toBe(2)
    expect(content.source).toBe('')
    expect(content.mode).toBe('component')
    expect(content.enabled).toBe(false)
    expect(content.language).toBe('jsx')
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
      const mod = await import(
        `../src/web/features/render-note/compiler.js?obs1-retry=${Date.now()}`
      )
      const first = await mod.compileRenderSource(
        'export default function N(){ return <div/> }',
        'component',
        'jsx'
      )
      expect(first.ok).toBe(false)
      if (!first.ok) expect(first.error).toContain('The Render compiler could not start')

      const second = await mod.compileRenderSource(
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

describe('isolated frame document and CSP', () => {
  it('emits the exact Phase 0 directive set with no network or eval escape', () => {
    const csp = buildRenderCsp(NONCE)
    expect(csp).toContain("default-src 'none'")
    expect(csp).toContain(`script-src 'nonce-${NONCE}'`)
    expect(csp).toContain("script-src-attr 'none'")
    expect(csp).toContain("style-src 'unsafe-inline'")
    expect(csp).toContain("connect-src 'none'")
    expect(csp).toContain("img-src 'none'")
    expect(csp).toContain("font-src 'none'")
    expect(csp).toContain("media-src 'none'")
    expect(csp).toContain("object-src 'none'")
    expect(csp).toContain("frame-src 'none'")
    expect(csp).toContain("worker-src 'none'")
    expect(csp).toContain("base-uri 'none'")
    expect(csp).toContain("form-action 'none'")
    expect(csp).not.toContain('unsafe-eval')
    expect(csp).not.toContain('wasm-unsafe-eval')
    expect(csp).not.toContain("'self'")
  })

  it('builds a srcdoc with nonce, channel, local runtime and no same-origin grant', () => {
    const doc = buildRenderDocument({
      nonce: NONCE,
      channelId: CHANNEL,
      userScript: '__rtwikiRender.runScript();'
    })
    // The CSP is attribute-escaped inside the meta tag, so quotes become &#39;.
    expect(doc).toContain(`nonce-${NONCE}`)
    expect(doc).toContain(`nonce="${NONCE}"`)
    expect(doc).toContain(CHANNEL)
    expect(doc).toContain(`src="${RENDER_FRAME_RUNTIME_PATH}"`)
    expect(doc).not.toContain('sandbox=')
    expect(doc).not.toContain('allow-same-origin')
    expect(doc).not.toContain('http://')
    expect(doc).not.toContain('https://')
  })

  it('escapes closing script sequences in authored code', () => {
    expect(escapeScriptContent('a</script>b</SCRIPT>c')).toBe('a<\\/script>b<\\/SCRIPT>c')
    const doc = buildRenderDocument({
      nonce: NONCE,
      channelId: CHANNEL,
      userScript: 'const x = "</script>";'
    })
    expect(doc).not.toContain('"</script>"')
  })

  it('rejects invalid nonce and channel inputs', () => {
    expect(() =>
      buildRenderDocument({ nonce: 'bad nonce', channelId: CHANNEL, userScript: '' })
    ).toThrow(RenderBuildError)
    expect(() => buildRenderDocument({ nonce: NONCE, channelId: 'zzz', userScript: '' })).toThrow(
      RenderBuildError
    )
  })

  it('generates a fresh 32-hex-char channel per build', () => {
    const a = generateRenderChannelId()
    const b = generateRenderChannelId()
    expect(a).toMatch(/^[0-9a-f]{32}$/)
    expect(a).not.toBe(b)
  })
})

describe('versioned postMessage bridge', () => {
  const valid = {
    v: RENDER_BRIDGE_VERSION,
    channel: CHANNEL,
    type: 'rtwiki-render-ready'
  }

  it('accepts a well-formed frame message', () => {
    expect(isValidRenderFrameMessage(valid)).toBe(true)
  })

  it('rejects a wrong version, wrong channel and unknown type', () => {
    expect(isValidRenderFrameMessage({ ...valid, v: 99 })).toBe(false)
    expect(isValidRenderFrameMessage({ ...valid, channel: 'not-a-channel' })).toBe(false)
    expect(isValidRenderFrameMessage({ ...valid, type: 'rtwiki-delete-all' })).toBe(false)
  })

  it('rejects unknown fields and oversized payloads', () => {
    expect(isValidRenderFrameMessage({ ...valid, extra: true })).toBe(false)
    const big = 'x'.repeat(RENDER_MAX_PAYLOAD_BYTES + 1)
    expect(
      isValidRenderFrameMessage({
        ...valid,
        type: 'rtwiki-render-request',
        requestId: 'aaaaaaaaaaaaaaaa',
        op: 'showMessage',
        payload: { message: big }
      })
    ).toBe(false)
  })

  it('measures payload size in UTF-8 bytes, not UTF-16 code units', () => {
    // 😀 is 2 UTF-16 code units but 4 UTF-8 bytes. Build a payload whose JSON
    // string length stays under the byte limit while its UTF-8 byte length exceeds it.
    const emoji = '😀'
    const overhead = new TextEncoder().encode(JSON.stringify({ message: '' })).byteLength
    const emojiBytes = new TextEncoder().encode(emoji).byteLength
    const count = Math.floor((RENDER_MAX_PAYLOAD_BYTES - overhead) / emojiBytes) + 1
    const message = emoji.repeat(count)
    const payload = { message }
    expect(JSON.stringify(payload).length).toBeLessThanOrEqual(RENDER_MAX_PAYLOAD_BYTES)
    expect(new TextEncoder().encode(JSON.stringify(payload)).byteLength).toBeGreaterThan(
      RENDER_MAX_PAYLOAD_BYTES
    )
    expect(
      isValidRenderFrameMessage({
        ...valid,
        type: 'rtwiki-render-request',
        requestId: 'aaaaaaaaaaaaaaaa',
        op: 'showMessage',
        payload
      })
    ).toBe(false)
  })

  it('validates host responses and stops, and allowlists only three actions', () => {
    expect(
      isValidRenderHostMessage({
        v: RENDER_BRIDGE_VERSION,
        channel: CHANNEL,
        type: 'rtwiki-render-response',
        requestId: 'aaaaaaaaaaaaaaaa',
        ok: true
      })
    ).toBe(true)
    expect(isValidRenderHostMessage({ ...valid, type: 'rtwiki-render-ready' })).toBe(false)
    expect(isRenderRequestOp('readNote')).toBe(true)
    expect(isRenderRequestOp('createNote')).toBe(true)
    expect(isRenderRequestOp('showMessage')).toBe(true)
    expect(isRenderRequestOp('deleteAll')).toBe(false)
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

describe('offline, isolated runtime source contract', () => {
  const readSource = async (relative: string): Promise<string> =>
    await Bun.file(fileURLToPath(new URL(relative, import.meta.url))).text()

  it('never reaches host storage, network, cookies or the host React tree', async () => {
    const frame = await readSource('../src/web/features/render-note/frame-runtime.ts')
    expect(frame).not.toContain('fetch(')
    expect(frame).not.toContain('localStorage')
    expect(frame).not.toContain('sessionStorage')
    expect(frame).not.toContain('document.cookie')
    expect(frame).not.toContain('indexedDB')
    expect(frame).not.toContain('XMLHttpRequest')
    expect(frame).toContain("from 'react/jsx-runtime'")
    expect(frame).toContain("from 'react-dom/client'")
    // The frame runtime is a standalone entry; it may import only pure shared
    // constants, never a host web feature or the host React tree.
    expect(frame).not.toContain("from '../html/")
    expect(frame).not.toContain("from '../pages/")
    expect(frame).not.toContain('render-note-workspace')
  })

  it('keeps the frame runtime out of the host workspace module', async () => {
    const workspace = await readSource('../src/web/features/render-note/render-note-workspace.tsx')
    expect(workspace).not.toContain('frame-runtime')
    const registry = await readSource('../src/web/features/pages/page-type-registry.ts')
    expect(registry).toContain('render-note/render-note-workspace.js')
  })
})

// The disabled state is a DOM-observable guarantee: no iframe exists at all
// until the user explicitly enables active content. Mount the real component
// in the shared jsdom to assert that, not just the prop wiring.
let dom: ReturnType<typeof sharedDom>
let renderFrameModule: typeof import('../src/web/features/render-note/render-frame.js')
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
  renderFrameModule = await import('../src/web/features/render-note/render-frame.js')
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

describe('RenderFrame disabled by default', () => {
  it('renders no iframe while active content is disabled', async () => {
    const React = await import('react')
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }
    const { MantineProvider } = await import('@mantine/core')
    const { createRoot } = await import('react-dom/client')
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(
          MantineProvider,
          { env: 'test' },
          React.createElement(renderFrameModule.RenderFrame, {
            code: '__rtwikiRender.runScript();',
            mode: 'script' as const,
            enabled: false,
            buildKey: 0
          })
        )
      )
    })
    try {
      expect(container.querySelector('[data-testid="render-frame-iframe"]')).toBeNull()
      expect(container.querySelector('[data-testid="render-frame-disabled"]')).not.toBeNull()
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
})

// ---------------------------------------------------------------------------
// Enabled-state, watchdog and adversarial-bridge coverage.
//
// These mount the real RenderFrame in the shared jsdom (same harness as the
// disabled-state test above) and drive it through actual `message` events. The
// frame's channel is read back out of the generated srcdoc so every injected
// message uses the exact per-build token the component is checking.
// ---------------------------------------------------------------------------

type ActFn = (cb: () => void | Promise<void>) => Promise<void>

async function getAct(): Promise<ActFn> {
  const React = await import('react')
  return (React as unknown as { act: ActFn }).act
}

interface MountedFrame {
  container: HTMLDivElement
  root: { unmount: () => void }
  iframe: HTMLIFrameElement
  win: Window
  channel: string
  posted: Array<Record<string, unknown>>
  errors: string[]
  readyCalls: number[]
  requestCalls: Array<{ op: string; payload: Record<string, unknown> }>
}

function channelFromSrcdoc(srcdoc: string): string {
  const match = /channel:\s*"([0-9a-f]{32})"/.exec(srcdoc)
  if (!match) throw new Error('Render channel not found in srcdoc')
  return match[1]
}

async function mountEnabledFrame(options?: {
  respond?: (op: RenderRequestOp, payload: Record<string, unknown>) => RenderRequestResult
}): Promise<MountedFrame> {
  const React = await import('react')
  const act = await getAct()
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  const posted: Array<Record<string, unknown>> = []
  const errors: string[] = []
  const readyCalls: number[] = []
  const requestCalls: Array<{ op: string; payload: Record<string, unknown> }> = []

  const onRequest = async (
    op: RenderRequestOp,
    payload: Record<string, unknown>
  ): Promise<RenderRequestResult> => {
    requestCalls.push({ op, payload })
    return options?.respond ? options.respond(op, payload) : { ok: true, value: { op } }
  }

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(renderFrameModule.RenderFrame, {
          code: '__rtwikiRender.runScript();',
          mode: 'script' as const,
          enabled: true,
          buildKey: 0,
          nonce: NONCE,
          onReady: () => {
            readyCalls.push(1)
          },
          onError: (message: string) => {
            errors.push(message)
          },
          onRequest
        })
      )
    )
  })

  const iframe = container.querySelector('iframe')
  if (!iframe) throw new Error('Enabled RenderFrame did not mount an iframe')
  const win = iframe.contentWindow
  if (!win) throw new Error('Render iframe has no contentWindow')
  // Capture everything the host posts back to the frame without executing it.
  win.postMessage = ((data: unknown) => {
    posted.push(data as Record<string, unknown>)
  }) as typeof win.postMessage

  return {
    container,
    root,
    iframe,
    win,
    channel: channelFromSrcdoc(iframe.getAttribute('srcdoc') ?? ''),
    posted,
    errors,
    readyCalls,
    requestCalls
  }
}

async function cleanupFrame(frame: MountedFrame): Promise<void> {
  const act = await getAct()
  await act(async () => {
    frame.root.unmount()
  })
  frame.container.remove()
}

function dispatchToFrame(
  frame: MountedFrame,
  data: Record<string, unknown>,
  source: unknown = frame.win
): void {
  const init = { data, source } as unknown as MessageEventInit
  dom.window.dispatchEvent(new dom.window.MessageEvent('message', init))
}

function renderRequest(
  channel: string,
  requestId: string,
  op: RenderRequestOp,
  payload: Record<string, unknown>
): Record<string, unknown> {
  return {
    v: RENDER_BRIDGE_VERSION,
    channel,
    type: 'rtwiki-render-request',
    requestId,
    op,
    payload
  }
}

describe('RenderFrame enabled state', () => {
  it('mounts a sandboxed iframe whose srcdoc carries the strict CSP, nonce and channel', async () => {
    const frame = await mountEnabledFrame()
    try {
      const sandbox = frame.iframe.getAttribute('sandbox')
      expect(sandbox).toBe('allow-scripts')
      expect(sandbox).not.toContain('allow-same-origin')

      const srcdoc = frame.iframe.getAttribute('srcdoc') ?? ''
      expect(srcdoc).toContain(`nonce-${NONCE}`)
      expect(srcdoc).toContain(`nonce="${NONCE}"`)
      // The CSP lives in an HTML attribute, so its quotes are entity-escaped.
      expect(srcdoc).toContain('default-src &#39;none&#39;')
      expect(srcdoc).toContain('connect-src &#39;none&#39;')
      expect(srcdoc).not.toContain('unsafe-eval')
      expect(srcdoc).not.toContain('wasm-unsafe-eval')
      expect(srcdoc).not.toContain('allow-same-origin')
      expect(frame.channel).toMatch(/^[0-9a-f]{32}$/)
      expect(srcdoc).toContain(frame.channel)
      expect(frame.posted).toEqual([])
    } finally {
      await cleanupFrame(frame)
    }
  })
})

describe('RenderFrame watchdog and rate limit', () => {
  afterEach(() => {
    jest.useRealTimers()
  })

  it('fails and tears down the frame when ready never arrives', async () => {
    jest.useFakeTimers()
    const frame = await mountEnabledFrame()
    const act = await getAct()
    try {
      expect(frame.errors).toEqual([])
      await act(async () => {
        jest.advanceTimersByTime(RENDER_READY_TIMEOUT_MS - 1)
      })
      expect(frame.errors).toEqual([])
      await act(async () => {
        jest.advanceTimersByTime(1)
      })
      expect(frame.errors).toEqual([UI_TEXT.renderFrameTimeout])
      expect(
        frame.container
          .querySelector('[data-testid="render-frame"]')
          ?.getAttribute('data-render-status')
      ).toBe('error')
      expect(frame.iframe.getAttribute('srcdoc')).toBeNull()
      expect(frame.posted.some((message) => message.type === 'rtwiki-render-stop')).toBe(true)
    } finally {
      await cleanupFrame(frame)
    }
  })

  it('destroys the frame when heartbeats stop, and a heartbeat resets the deadline', async () => {
    jest.useFakeTimers()
    const frame = await mountEnabledFrame()
    const act = await getAct()
    try {
      dispatchToFrame(frame, {
        v: RENDER_BRIDGE_VERSION,
        channel: frame.channel,
        type: 'rtwiki-render-ready'
      })
      await act(async () => {})
      expect(frame.readyCalls).toHaveLength(1)
      expect(frame.errors).toEqual([])

      await act(async () => {
        jest.advanceTimersByTime(RENDER_HEARTBEAT_TIMEOUT_MS - 1)
      })
      expect(frame.errors).toEqual([])

      // A fresh heartbeat restarts the deadline rather than extending the old one.
      dispatchToFrame(frame, {
        v: RENDER_BRIDGE_VERSION,
        channel: frame.channel,
        type: 'rtwiki-render-heartbeat'
      })
      await act(async () => {
        jest.advanceTimersByTime(RENDER_HEARTBEAT_TIMEOUT_MS - 1)
      })
      expect(frame.errors).toEqual([])

      await act(async () => {
        jest.advanceTimersByTime(1)
      })
      expect(frame.errors).toEqual([UI_TEXT.renderFrameRunaway])
      expect(
        frame.container
          .querySelector('[data-testid="render-frame"]')
          ?.getAttribute('data-render-status')
      ).toBe('error')
    } finally {
      await cleanupFrame(frame)
    }
  })

  it('accepts 20 requests per window, rejects the 21st, and reopens after the window slides', async () => {
    jest.useFakeTimers()
    jest.setSystemTime(0)
    const frame = await mountEnabledFrame()
    const act = await getAct()
    try {
      dispatchToFrame(frame, {
        v: RENDER_BRIDGE_VERSION,
        channel: frame.channel,
        type: 'rtwiki-render-ready'
      })
      await act(async () => {})

      for (let i = 0; i < RENDER_RATE_LIMIT_MAX; i += 1) {
        dispatchToFrame(
          frame,
          renderRequest(frame.channel, i.toString(16).padStart(16, '0'), 'showMessage', {
            message: `m${i}`
          })
        )
      }
      await act(async () => {})
      expect(frame.requestCalls).toHaveLength(RENDER_RATE_LIMIT_MAX)

      dispatchToFrame(
        frame,
        renderRequest(
          frame.channel,
          RENDER_RATE_LIMIT_MAX.toString(16).padStart(16, '0'),
          'showMessage',
          { message: 'blocked' }
        )
      )
      await act(async () => {})
      expect(frame.requestCalls).toHaveLength(RENDER_RATE_LIMIT_MAX)

      jest.setSystemTime(RENDER_RATE_WINDOW_MS + 1)
      dispatchToFrame(
        frame,
        renderRequest(frame.channel, 'ffffffffffffffff', 'showMessage', { message: 'allowed' })
      )
      await act(async () => {})
      expect(frame.requestCalls).toHaveLength(RENDER_RATE_LIMIT_MAX + 1)
    } finally {
      await cleanupFrame(frame)
    }
  })
})

describe('RenderFrame request dispatch', () => {
  it('dispatches readNote, createNote and showMessage and posts one response each', async () => {
    const frame = await mountEnabledFrame()
    const act = await getAct()
    try {
      dispatchToFrame(frame, {
        v: RENDER_BRIDGE_VERSION,
        channel: frame.channel,
        type: 'rtwiki-render-ready'
      })
      await act(async () => {})

      const cases: Array<{ op: RenderRequestOp; payload: Record<string, unknown> }> = [
        { op: 'readNote', payload: {} },
        { op: 'createNote', payload: { title: 'A note' } },
        { op: 'showMessage', payload: { message: 'hello' } }
      ]
      for (const [index, item] of cases.entries()) {
        dispatchToFrame(
          frame,
          renderRequest(
            frame.channel,
            (index + 1).toString(16).padStart(16, '0'),
            item.op,
            item.payload
          )
        )
        await act(async () => {})
      }

      expect(frame.requestCalls).toEqual(cases)
      const responses = frame.posted.filter((message) => message.type === 'rtwiki-render-response')
      expect(responses).toHaveLength(3)
      expect(responses.map((message) => message.requestId)).toEqual([
        '0000000000000001',
        '0000000000000002',
        '0000000000000003'
      ])
      expect(responses.every((message) => message.ok === true)).toBe(true)
      expect(responses.map((message) => message.value)).toEqual([
        { op: 'readNote' },
        { op: 'createNote' },
        { op: 'showMessage' }
      ])
    } finally {
      await cleanupFrame(frame)
    }
  })
})

describe('RenderFrame adversarial bridge messages', () => {
  it('rejects spoofed source, version, channel, type and oversized payload', async () => {
    const frame = await mountEnabledFrame()
    const act = await getAct()
    try {
      dispatchToFrame(frame, {
        v: RENDER_BRIDGE_VERSION,
        channel: frame.channel,
        type: 'rtwiki-render-ready'
      })
      await act(async () => {})
      expect(frame.readyCalls).toHaveLength(1)

      const base = renderRequest(frame.channel, 'aaaaaaaaaaaaaaaa', 'showMessage', {
        message: 'hi'
      })
      const oversized = renderRequest(frame.channel, 'bbbbbbbbbbbbbbbb', 'showMessage', {
        message: 'x'.repeat(RENDER_MAX_PAYLOAD_BYTES + 1)
      })

      // Wrong source: a real window, but not this frame's contentWindow.
      dispatchToFrame(frame, base, dom.window)
      // Wrong version.
      dispatchToFrame(frame, { ...base, v: RENDER_BRIDGE_VERSION + 1 })
      // Wrong channel.
      dispatchToFrame(frame, { ...base, channel: 'ffffffffffffffffffffffffffffffff' })
      // Unknown type.
      dispatchToFrame(frame, { ...base, type: 'rtwiki-delete-all' })
      // Oversized payload.
      dispatchToFrame(frame, oversized)
      // A spoofed ready from the wrong source must not call onReady either.
      dispatchToFrame(
        frame,
        { v: RENDER_BRIDGE_VERSION, channel: frame.channel, type: 'rtwiki-render-ready' },
        dom.window
      )
      await act(async () => {})

      expect(frame.readyCalls).toHaveLength(1)
      expect(frame.requestCalls).toEqual([])
      expect(frame.posted.filter((message) => message.type === 'rtwiki-render-response')).toEqual(
        []
      )
      expect(frame.errors).toEqual([])
    } finally {
      await cleanupFrame(frame)
    }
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
