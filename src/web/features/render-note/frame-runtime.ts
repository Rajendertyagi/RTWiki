import { render as renderGraphviz } from '@p10node/graphviz'
import { render as renderPlantuml } from '@p10node/plantuml'
import * as React from 'react'
import * as jsxDevRuntime from 'react/jsx-dev-runtime'
import * as jsxRuntime from 'react/jsx-runtime'
import { createRoot, type Root } from 'react-dom/client'
import {
  RENDER_HEARTBEAT_INTERVAL_MS,
  RENDER_MAX_PAYLOAD_BYTES,
  RENDER_REQUEST_TIMEOUT_MS
} from '../../../shared/constants/index.js'
import { sanitizeDiagramSvg } from '../rich-editor/blocks/svg-sanitize.js'

/**
 * Standalone runtime for the isolated Render Note frame.
 *
 * This module is bundled into a single local IIFE (`render-frame-runtime.js`)
 * and loaded into the opaque-origin frame with a nonce'd `<script src>`. It is
 * NEVER imported into the host React tree. It owns the frame half of the
 * versioned bridge, the three-action `api` object, React mounting, and the
 * heartbeat the host watchdog watches.
 *
 * No database, filesystem, token, storage or arbitrary request function exists
 * in this module. The only way out is `parent.postMessage` with a bounded,
 * allowlisted message; the host validates source, shape and channel before it
 * acts on any of them.
 */

interface RenderConfig {
  channel: string
  version: number
}

interface PendingRequest {
  resolve: (value: unknown) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
}

interface RenderApi {
  readCurrentNote(): Promise<unknown>
  createNote(input: { title: string; content?: string }): Promise<unknown>
  showMessage(message: string): Promise<unknown>
}

interface RenderFrameHandle {
  modules: Record<string, unknown>
  mountComponent(component: unknown): void
  runScript(): void
  destroy(): void
  api: RenderApi
}

declare global {
  interface Window {
    __rtwikiRenderConfig?: RenderConfig
    __rtwikiRender?: RenderFrameHandle
    __rtwikiModules?: Record<string, unknown>
    api?: RenderApi
  }
}

const config = window.__rtwikiRenderConfig
const CHANNEL = config && typeof config.channel === 'string' ? config.channel : ''
const VERSION = config && typeof config.version === 'number' ? config.version : -1
const HOST_TYPES = new Set(['rtwiki-render-response', 'rtwiki-render-stop'])

let destroyed = false
let root: Root | null = null
let heartbeat: ReturnType<typeof setInterval> | null = null
const pending = new Map<string, PendingRequest>()

function errorName(error: unknown): string {
  if (error instanceof Error && error.name.length > 0) return error.name.slice(0, 120)
  return 'Error'
}

function post(type: string, extra: Record<string, unknown> = {}): void {
  if (CHANNEL.length === 0) return
  try {
    parent.postMessage({ v: VERSION, channel: CHANNEL, type, ...extra }, '*')
  } catch {
    // Opaque-origin messaging is best-effort; a failure here cannot be surfaced.
  }
}

function randomRequestId(): string {
  const bytes = new Uint8Array(8)
  crypto.getRandomValues(bytes)
  let id = ''
  for (const byte of bytes) id += byte.toString(16).padStart(2, '0')
  return id
}

function request(op: string, payload: Record<string, unknown>): Promise<unknown> {
  return new Promise((resolve, reject) => {
    if (destroyed || CHANNEL.length === 0) {
      reject(new Error('The Render Note frame is not available.'))
      return
    }
    if (new TextEncoder().encode(JSON.stringify(payload)).byteLength > RENDER_MAX_PAYLOAD_BYTES) {
      reject(new Error('The Render Note request is too large.'))
      return
    }
    const requestId = randomRequestId()
    const timer = setTimeout(() => {
      pending.delete(requestId)
      reject(new Error('The Render Note request timed out.'))
    }, RENDER_REQUEST_TIMEOUT_MS)
    pending.set(requestId, { resolve, reject, timer })
    post('rtwiki-render-request', { requestId, op, payload })
  })
}

const api: RenderApi = {
  readCurrentNote: () => request('readNote', {}),
  createNote: (input) => {
    const title = typeof input?.title === 'string' ? input.title.slice(0, 200) : ''
    if (title.length === 0) return Promise.reject(new Error('A note title is required.'))
    const payload: Record<string, unknown> = { title }
    if (typeof input.content === 'string') {
      payload.content = input.content.slice(0, RENDER_MAX_PAYLOAD_BYTES)
    }
    return request('createNote', payload)
  },
  showMessage: (message) => {
    const text = typeof message === 'string' ? message.slice(0, 2000) : ''
    if (text.length === 0) return Promise.reject(new Error('A message is required.'))
    return request('showMessage', { message: text })
  }
}

function mountComponent(component: unknown): void {
  if (destroyed) return
  if (typeof component !== 'function') {
    post('rtwiki-render-error', { op: 'bad-component', name: 'TypeError' })
    return
  }
  try {
    const container = document.getElementById('root')
    if (!container) throw new Error('Missing render root')
    const Component = component as React.ComponentType<{ api: RenderApi }>
    root = createRoot(container)
    root.render(React.createElement(Component, { api }))
    post('rtwiki-render-ready', { ok: true })
  } catch (error) {
    post('rtwiki-render-error', { op: 'render', name: errorName(error) })
  }
}

function runScript(): void {
  if (destroyed) return
  post('rtwiki-render-ready', { ok: true })
}

function destroy(): void {
  if (destroyed) return
  destroyed = true
  if (diagramObserver !== null) {
    diagramObserver.disconnect()
    diagramObserver = null
  }
  if (heartbeat !== null) {
    clearInterval(heartbeat)
    heartbeat = null
  }
  for (const entry of pending.values()) {
    clearTimeout(entry.timer)
    entry.reject(new Error('The Render Note frame was stopped.'))
  }
  pending.clear()
  if (root !== null) {
    try {
      root.unmount()
    } catch {
      // Unmount is best-effort during destruction.
    }
    root = null
  }
}

/**
 * Diagram hydration inside the frame (E6, ADR-042).
 *
 * JSX output may contain `pre.plantuml` / `pre.graphviz` blocks (class on the
 * `<pre>` itself, or `pre > code.language-*`). Those are replaced with a
 * wrapper carrying `data-rt-diagram-language` and the sanitized SVG from the
 * standalone renderers — statically bundled into this single IIFE, no
 * dynamic import, no network. `pre.mermaid` is deliberately left alone:
 * RTWiki's Mermaid pipeline is host-side, and bundling Mermaid here measured
 * 5.3 MB in the HTML frame runtime (ADR-041). Unknown blocks are untouched.
 *
 * A MutationObserver scoped to the render container (not one-shot) hydrates
 * diagrams that appear after React updates; it disconnects in `destroy()`.
 * Replacement removes the `<pre>`, so the observer's own writes cannot loop.
 */
type FrameDiagramLanguage = 'plantuml' | 'graphviz'

const LANGUAGE_BY_CODE_CLASS: Readonly<Record<string, FrameDiagramLanguage>> = {
  'language-plantuml': 'plantuml',
  'language-puml': 'plantuml',
  'language-graphviz': 'graphviz',
  'language-dot': 'graphviz',
  'language-gv': 'graphviz'
}

function diagramLanguageForPre(pre: Element): FrameDiagramLanguage | null {
  if (pre.classList.contains('plantuml')) return 'plantuml'
  if (pre.classList.contains('graphviz')) return 'graphviz'
  const code = pre.querySelector('code')
  if (code === null) return null
  for (const cls of Array.from(code.classList)) {
    const language = LANGUAGE_BY_CODE_CLASS[cls]
    if (language !== undefined) return language
  }
  return null
}

const hydratedPres = new WeakSet<Element>()

function hydrateDiagramPre(pre: Element, language: FrameDiagramLanguage): void {
  const source = pre.textContent ?? ''
  const wrapper = document.createElement('div')
  wrapper.setAttribute('data-rt-diagram-language', language)
  try {
    const svg = language === 'plantuml' ? renderPlantuml(source).svg : renderGraphviz(source).svg
    const clean = sanitizeDiagramSvg(svg)
    if (!clean) throw new Error('render_error')
    wrapper.innerHTML = clean
  } catch (err) {
    const raw = err instanceof Error ? err.message.trim() : ''
    const detail = raw.length > 0 ? raw.slice(0, 300) : ''
    wrapper.textContent = detail ? `Diagram error: ${detail}` : 'Diagram error'
    wrapper.setAttribute('role', 'alert')
  }
  pre.replaceWith(wrapper)
}

function hydrateDiagrams(container: Element): void {
  const pres = new Set<Element>()
  const matches = container.querySelectorAll(
    'pre.plantuml, pre.graphviz, pre > code.language-plantuml, pre > code.language-puml, pre > code.language-graphviz, pre > code.language-dot, pre > code.language-gv'
  )
  matches.forEach((el) => {
    const pre = el.tagName === 'PRE' ? el : el.closest('pre')
    if (pre) pres.add(pre)
  })
  pres.forEach((pre) => {
    if (hydratedPres.has(pre)) return
    hydratedPres.add(pre)
    const language = diagramLanguageForPre(pre)
    if (language !== null) hydrateDiagramPre(pre, language)
  })
}

let diagramObserver: MutationObserver | null = null

function startDiagramObserver(): void {
  const container = document.getElementById('root')
  if (!container || diagramObserver !== null) return
  diagramObserver = new MutationObserver(() => hydrateDiagrams(container))
  diagramObserver.observe(container, { childList: true, subtree: true, characterData: true })
  hydrateDiagrams(container)
}

const handle: RenderFrameHandle = {
  // The module table is the ONLY way compiled code reaches React. It is local
  // to this frame and contains no host services.
  modules: {
    react: React,
    'react/jsx-runtime': jsxRuntime,
    'react/jsx-dev-runtime': jsxDevRuntime
  },
  mountComponent,
  runScript,
  destroy,
  api
}

window.__rtwikiRender = handle
window.__rtwikiModules = handle.modules
// Script-mode notes use `api` as a free global; component-mode notes receive it
// as a prop. Both are the same three-action object.
window.api = api

window.addEventListener('message', (event: MessageEvent): void => {
  // Check 1 — only the host window may command this frame.
  if (event.source !== parent) return
  const data: unknown = event.data
  if (data === null || typeof data !== 'object') return
  const message = data as Record<string, unknown>
  // Check 2 — strict version and type allowlist.
  if (message.v !== VERSION) return
  if (typeof message.type !== 'string' || !HOST_TYPES.has(message.type)) return
  // Check 3 — exact per-build channel.
  if (message.channel !== CHANNEL) return

  if (message.type === 'rtwiki-render-stop') {
    destroy()
    return
  }
  if (message.type === 'rtwiki-render-response') {
    const id = message.requestId
    if (typeof id !== 'string') return
    const entry = pending.get(id)
    if (!entry) return
    pending.delete(id)
    clearTimeout(entry.timer)
    if (message.ok === true) {
      entry.resolve(message.value)
    } else {
      entry.reject(new Error('The Render Note request was refused.'))
    }
  }
})

window.addEventListener('error', (event: ErrorEvent): void => {
  post('rtwiki-render-error', { op: 'runtime', name: errorName(event.error) })
})
window.addEventListener('unhandledrejection', (event: PromiseRejectionEvent): void => {
  post('rtwiki-render-error', { op: 'promise', name: errorName(event.reason) })
})

// Defense in depth: the sandbox already blocks top navigation and forms, but
// preventing them here too keeps a hostile component from changing this frame's
// own document while it is mounted.
document.addEventListener(
  'click',
  (event: MouseEvent): void => {
    const target = event.target
    const anchor =
      target instanceof Element && typeof target.closest === 'function' ? target.closest('a') : null
    if (anchor) {
      event.preventDefault()
      post('rtwiki-render-error', { op: 'anchor-navigation', name: 'Blocked' })
    }
  },
  true
)
document.addEventListener(
  'submit',
  (event: Event): void => {
    event.preventDefault()
    post('rtwiki-render-error', { op: 'form-submission', name: 'Blocked' })
  },
  true
)

if (CHANNEL.length > 0) {
  heartbeat = setInterval(() => post('rtwiki-render-heartbeat'), RENDER_HEARTBEAT_INTERVAL_MS)
}

startDiagramObserver()
