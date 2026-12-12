import type { GraphvizWorkerRequest } from './graphviz-worker.js'
import { type MermaidRenderResult, type MermaidTheme, renderMermaidSvg } from './mermaid-render.js'
import { sanitizeDiagramSvg } from './svg-sanitize.js'

/**
 * Language dispatcher for diagram blocks (ADR-038 follow-up).
 *
 * Mermaid keeps its own pipeline untouched (`renderMermaidSvg`: fixed strict
 * config, serialized queue, sanitized output) — this module only routes to
 * it. PlantUML renders through its standalone package (`@p10node/plantuml`:
 * synchronous `render(source)` returning `{ svg, width, height }`, throwing
 * on undrawable source) and its SVG goes through the same
 * `sanitizeDiagramSvg` pass as Mermaid output before it reaches the
 * document. Failures resolve to the same bounded result shape Mermaid uses
 * — never thrown into the editor.
 *
 * Graphviz renders through the official `@viz-js/viz` engine in a dedicated
 * worker (`graphviz-worker.ts`, Option B Phase 1): dense DOT layout is
 * synchronous CPU work that can run for tens of seconds, so it must never
 * block the main thread, and only a worker can be terminated on timeout.
 * The host adapter below owns the worker lifecycle — lazy spawn, request-id
 * correlation, a 10 s timeout with terminate/respawn, a depth-1 latest-wins
 * queue, in-flight dedup, and stale-reply discard — and the dispatcher owns
 * sanitization and the in-memory SVG cache. The frame runtimes (HTML
 * preview, Render Note) keep their own `@p10node/graphviz` copies; only
 * this host seam changed.
 *
 * The standalone PlantUML package is lazy-imported so it never lands in the
 * initial application chunk; only a block actually using that language pays
 * for it. The Graphviz worker chunk likewise loads only on first use (or
 * during the idle warm-up in `warmGraphvizWorker`).
 *
 * One drawing per block: `render()` (the first drawing) is used deliberately
 * for PlantUML. Both standalone packages also export `renderEach` for
 * sources holding several `@startuml` blocks/graphs, and `toPng` for PNG
 * export — noted as future options, not wired in E2.
 */

export type DiagramLanguage = 'mermaid' | 'plantuml' | 'graphviz'

/** The shared result shape: one failure vocabulary for every language. */
export type DiagramRenderResult = MermaidRenderResult

const DIAGRAM_LANGUAGES: ReadonlySet<string> = new Set(['mermaid', 'plantuml', 'graphviz'])

/** Narrows an unknown stored prop value to a supported diagram language. */
export function isDiagramLanguage(value: unknown): value is DiagramLanguage {
  return typeof value === 'string' && DIAGRAM_LANGUAGES.has(value)
}

/** Bounds a renderer message for display as escaped text (never HTML). */
function boundedDetail(raw: string): string | undefined {
  const trimmed = raw.trim()
  return trimmed.length > 0 ? trimmed.slice(0, 300) : undefined
}

export async function renderDiagramSvg(
  language: DiagramLanguage,
  source: string,
  opts: {
    blockId: string
    theme: MermaidTheme
    blockType: 'diagram' | 'mindMap'
    /** Aborts a queued or in-flight render whose caller no longer wants it. */
    signal?: AbortSignal
  }
): Promise<MermaidRenderResult> {
  if (language === 'mermaid') {
    return renderMermaidSvg(source, opts)
  }
  // Same empty-source contract as Mermaid: a cleared block is a legitimate
  // in-progress state, not a render failure.
  if (source.trim().length === 0) {
    return { ok: false, code: 'empty_source' }
  }
  if (language === 'graphviz') {
    return renderGraphvizSvg(source, opts)
  }
  // The standalone PlantUML renderer is synchronous and cannot abort
  // mid-render; honour the signal at the two points where it can still save
  // the work.
  if (opts.signal?.aborted) {
    return { ok: false, code: 'cancelled' }
  }
  try {
    const svg = (await import('@p10node/plantuml')).render(source).svg
    if (opts.signal?.aborted) {
      return { ok: false, code: 'cancelled' }
    }
    const clean = sanitizeDiagramSvg(svg)
    if (!clean) {
      return { ok: false, code: 'render_error' }
    }
    return { ok: true, svg: clean }
  } catch (err) {
    // Surface the renderer's own message as bounded, escaped display text
    // (callers render it as text, never HTML). Mermaid failures carry no
    // detail; this path is PlantUML only.
    const raw = err instanceof Error ? err.message : ''
    const detail = boundedDetail(raw)
    return detail
      ? { ok: false, code: 'render_error', detail }
      : { ok: false, code: 'render_error' }
  }
}

// ---------------------------------------------------------------------------
// Graphviz host adapter (Option B Phase 1)
// ---------------------------------------------------------------------------

/** Deadline for one worker render before the worker is terminated. */
export const GRAPHVIZ_RENDER_TIMEOUT_MS = 10_000

/** Bounded detail shown when a Graphviz render exceeds its deadline. */
const GRAPHVIZ_TIMEOUT_DETAIL = 'Graphviz render timed out.'

/**
 * The minimal worker surface the host adapter drives.
 *
 * Deliberately narrower than the DOM `Worker` type so unit tests can inject
 * a fake without a real Worker (`tests/diagram-render.test.ts`). Message
 * payloads arrive as `unknown` and are validated by the host before use.
 */
export interface GraphvizWorkerLike {
  postMessage(message: GraphvizWorkerRequest): void
  terminate(): void
  onmessage: ((event: { data: unknown }) => void) | null
  onerror: ((event: unknown) => void) | null
}

/** Creates a fresh worker. May throw; the host treats that as a failed spawn. */
export type GraphvizWorkerFactory = () => GraphvizWorkerLike

/** The outcome of one host render, before dispatcher mapping/sanitization. */
export type GraphvizWorkerOutcome =
  | { kind: 'svg'; svg: string }
  | { kind: 'errors'; messages: string[] }
  | { kind: 'cancelled' }
  | { kind: 'timeout' }
  | { kind: 'worker_error' }

interface PendingGraphvizRequest {
  /** Correlation id, assigned when the request starts on the worker. */
  id: number
  /** Cache/dedup key: `(language, theme, source)` — see `diagramSvgCacheKey`. */
  key: string
  source: string
  promise: Promise<GraphvizWorkerOutcome>
  resolve: (outcome: GraphvizWorkerOutcome) => void
  timer: ReturnType<typeof setTimeout> | null
}

/**
 * Owns the Graphviz worker lifecycle behind the dispatcher seam.
 *
 * - Lazy singleton: the worker spawns on the first render (or `warm()`),
 *   never at module load. A failed spawn forgets the singleton so the next
 *   render retries — the block's Retry button re-attempts through here.
 * - One in-flight render plus a depth-1 queue, latest-wins: a third
 *   distinct request supersedes the queued one, which settles `cancelled`
 *   rather than being silently dropped. The in-flight render is never
 *   superseded (it is already running inside the worker); it can only end
 *   by reply, timeout, or worker error.
 * - In-flight dedup: a concurrent render with the same key as the in-flight
 *   or queued request shares that request's promise — one worker call.
 * - Timeout: 10 s per started render. On expiry the worker is terminated
 *   and forgotten (the next render respawns a fresh one), the in-flight
 *   caller settles `timeout`, and the queued request starts on the fresh
 *   worker. Worker `onerror` does the same with `worker_error`.
 * - Replies are correlated by request id; a reply whose id does not match
 *   the in-flight request (a stale worker answering late, a duplicate) is
 *   discarded.
 *
 * AbortSignals are the caller's concern, handled by the dispatcher racing
 * this promise: an aborted caller settles `cancelled` immediately while a
 * shared worker call continues for any deduped callers still waiting.
 */
export class GraphvizWorkerHost {
  private readonly createWorker: GraphvizWorkerFactory
  private readonly timeoutMs: number
  private worker: GraphvizWorkerLike | null = null
  private inFlight: PendingGraphvizRequest | null = null
  private queued: PendingGraphvizRequest | null = null
  private nextRequestId = 0

  constructor(deps: { createWorker: GraphvizWorkerFactory; timeoutMs?: number }) {
    this.createWorker = deps.createWorker
    this.timeoutMs = deps.timeoutMs ?? GRAPHVIZ_RENDER_TIMEOUT_MS
  }

  /**
   * Spawns the worker (and thereby starts its WASM load) if it is not
   * already running. Silent on failure: the lazy render path retries.
   */
  warm(): void {
    try {
      this.ensureWorker()
    } catch {
      // Prefetch is an optimization only; never surface its failure.
    }
  }

  /** Renders `source` on the worker, applying dedup and the depth-1 queue. */
  render(key: string, source: string): Promise<GraphvizWorkerOutcome> {
    if (this.inFlight?.key === key) return this.inFlight.promise
    if (this.queued?.key === key) return this.queued.promise
    let resolveRequest!: (outcome: GraphvizWorkerOutcome) => void
    const promise = new Promise<GraphvizWorkerOutcome>((resolve) => {
      resolveRequest = resolve
    })
    const request: PendingGraphvizRequest = {
      id: 0,
      key,
      source,
      promise,
      resolve: resolveRequest,
      timer: null
    }
    if (this.inFlight === null) {
      this.start(request)
    } else if (this.queued === null) {
      this.queued = request
    } else {
      // Latest-wins: the queued request is superseded, never dropped silently.
      const superseded = this.queued
      this.queued = request
      this.settleRequest(superseded, { kind: 'cancelled' })
    }
    return promise
  }

  private start(request: PendingGraphvizRequest): void {
    this.inFlight = request
    request.id = ++this.nextRequestId
    let worker: GraphvizWorkerLike
    try {
      worker = this.ensureWorker()
    } catch {
      // Failed spawn: the singleton was never set, so the next render retries.
      this.completeInFlight(request, { kind: 'worker_error' })
      return
    }
    request.timer = setTimeout(() => {
      this.handleTimeout(request)
    }, this.timeoutMs)
    try {
      worker.postMessage({ id: request.id, source: request.source })
    } catch {
      this.resetWorker()
      this.completeInFlight(request, { kind: 'worker_error' })
    }
  }

  private ensureWorker(): GraphvizWorkerLike {
    if (this.worker !== null) return this.worker
    const worker = this.createWorker()
    worker.onmessage = (event) => {
      this.handleWorkerMessage(worker, event.data)
    }
    worker.onerror = () => {
      this.handleWorkerError(worker)
    }
    this.worker = worker
    return worker
  }

  private resetWorker(): void {
    const worker = this.worker
    this.worker = null
    if (worker === null) return
    worker.onmessage = null
    worker.onerror = null
    try {
      worker.terminate()
    } catch {
      // Already gone; forgetting the singleton is the recovery.
    }
  }

  private handleWorkerMessage(worker: GraphvizWorkerLike, data: unknown): void {
    if (worker !== this.worker) return
    const request = this.inFlight
    if (request === null) return
    if (typeof data !== 'object' || data === null) return
    const candidate = data as { id?: unknown; svg?: unknown; errors?: unknown }
    // Stale replies (late, duplicated, or from a superseded id) are discarded.
    if (candidate.id !== request.id) return
    if (typeof candidate.svg === 'string') {
      this.completeInFlight(request, { kind: 'svg', svg: candidate.svg })
      return
    }
    if (Array.isArray(candidate.errors)) {
      const messages = candidate.errors.filter(
        (message): message is string => typeof message === 'string'
      )
      this.completeInFlight(request, { kind: 'errors', messages })
      return
    }
    // Matching id but an unusable payload: the worker cannot be trusted.
    this.resetWorker()
    this.completeInFlight(request, { kind: 'worker_error' })
  }

  private handleWorkerError(worker: GraphvizWorkerLike): void {
    if (worker !== this.worker) return
    this.resetWorker()
    const request = this.inFlight
    if (request !== null) {
      this.completeInFlight(request, { kind: 'worker_error' })
    }
  }

  private handleTimeout(request: PendingGraphvizRequest): void {
    if (this.inFlight !== request) return
    // Terminate + forget: the next render (including the queued one, via
    // `completeInFlight` → `pumpQueue`) respawns a fresh worker.
    this.resetWorker()
    this.completeInFlight(request, { kind: 'timeout' })
  }

  private completeInFlight(request: PendingGraphvizRequest, outcome: GraphvizWorkerOutcome): void {
    if (this.inFlight === request) this.inFlight = null
    this.settleRequest(request, outcome)
    this.pumpQueue()
  }

  private pumpQueue(): void {
    if (this.inFlight !== null || this.queued === null) return
    const next = this.queued
    this.queued = null
    this.start(next)
  }

  private settleRequest(request: PendingGraphvizRequest, outcome: GraphvizWorkerOutcome): void {
    if (request.timer !== null) {
      clearTimeout(request.timer)
      request.timer = null
    }
    request.resolve(outcome)
  }
}

/**
 * The production worker factory: a same-origin Vite worker chunk. The
 * `?worker` URL is transformed by Vite at build time; in Bun unit tests this
 * factory is never invoked (tests inject a fake host instead).
 */
function createGraphvizWorker(): GraphvizWorkerLike {
  const worker = new Worker(new URL('./graphviz-worker.ts?worker', import.meta.url), {
    type: 'module'
  })
  return worker as unknown as GraphvizWorkerLike
}

let graphvizHost = new GraphvizWorkerHost({ createWorker: createGraphvizWorker })

/**
 * Warms the Graphviz worker during idle time (spawn now, pay the WASM load
 * off the critical path). Silent on failure — the lazy render path applies.
 */
export function warmGraphvizWorker(): void {
  graphvizHost.warm()
}

/** Test seam: replaces the module host. `null` restores the production host. */
export function __setGraphvizWorkerHostForTests(host: GraphvizWorkerHost | null): void {
  graphvizHost = host ?? new GraphvizWorkerHost({ createWorker: createGraphvizWorker })
}

// ---------------------------------------------------------------------------
// In-memory SVG cache (dispatcher-level)
// ---------------------------------------------------------------------------

/** Maximum retained sanitized SVGs across all cached languages. */
export const DIAGRAM_SVG_CACHE_MAX_ENTRIES = 50

/** Maximum total retained sanitized SVG bytes across all cache entries. */
export const DIAGRAM_SVG_CACHE_MAX_BYTES = 10 * 1024 * 1024

const utf8Encoder = new TextEncoder()

/**
 * Bounded LRU cache of sanitized diagram SVGs, keyed by
 * `(language, theme, source)`.
 *
 * Theme is part of the key even for Graphviz, whose viz output is
 * theme-independent today: the key is the dispatcher's contract, and a
 * later theme remap applies after retrieval. Stores the SANITIZED svg, so a
 * hit never re-runs the sanitizer. Errors and empty results are never
 * stored (the dispatcher only calls `set` on a non-empty sanitized
 * success). A single entry larger than the byte cap is not stored and
 * evicts nothing. A hit refreshes recency (LRU ordering on hit).
 */
export class DiagramSvgCache {
  private readonly entries = new Map<string, { svg: string; bytes: number }>()
  private totalBytes = 0

  constructor(
    private readonly maxEntries: number = DIAGRAM_SVG_CACHE_MAX_ENTRIES,
    private readonly maxBytes: number = DIAGRAM_SVG_CACHE_MAX_BYTES
  ) {}

  get(key: string): string | undefined {
    const entry = this.entries.get(key)
    if (entry === undefined) return undefined
    // LRU-on-hit: reinsert as most-recently-used.
    this.entries.delete(key)
    this.entries.set(key, entry)
    return entry.svg
  }

  set(key: string, svg: string): void {
    const bytes = utf8Encoder.encode(svg).length
    // Oversize single entry: returned uncached by the caller, evict nothing.
    if (bytes > this.maxBytes) return
    const existing = this.entries.get(key)
    if (existing !== undefined) {
      this.totalBytes -= existing.bytes
      this.entries.delete(key)
    }
    this.entries.set(key, { svg, bytes })
    this.totalBytes += bytes
    while (this.entries.size > this.maxEntries || this.totalBytes > this.maxBytes) {
      const oldestKey = this.entries.keys().next().value
      if (oldestKey === undefined) break
      const oldest = this.entries.get(oldestKey)
      if (oldest === undefined) break
      this.entries.delete(oldestKey)
      this.totalBytes -= oldest.bytes
    }
  }

  clear(): void {
    this.entries.clear()
    this.totalBytes = 0
  }

  get size(): number {
    return this.entries.size
  }
}

const diagramSvgCache = new DiagramSvgCache()

/** Test seam: empties the dispatcher SVG cache. */
export function __resetDiagramSvgCacheForTests(): void {
  diagramSvgCache.clear()
}

function diagramSvgCacheKey(
  language: DiagramLanguage,
  theme: MermaidTheme,
  source: string
): string {
  return JSON.stringify([language, theme, source])
}

// ---------------------------------------------------------------------------
// Graphviz dispatcher branch
// ---------------------------------------------------------------------------

const ABORTED = Symbol('graphviz-render-aborted')

/**
 * Races a promise against an AbortSignal. The underlying promise is never
 * cancelled (a shared worker call may still serve deduped callers); only
 * this caller settles early, as `cancelled`.
 */
function raceWithAbort<T>(promise: Promise<T>, signal?: AbortSignal): Promise<T | typeof ABORTED> {
  if (signal === undefined) return promise
  if (signal.aborted) return Promise.resolve(ABORTED)
  return new Promise<T | typeof ABORTED>((resolve) => {
    const onAbort = (): void => {
      resolve(ABORTED)
    }
    signal.addEventListener('abort', onAbort, { once: true })
    promise.then(
      (value) => {
        signal.removeEventListener('abort', onAbort)
        resolve(value)
      },
      () => {
        signal.removeEventListener('abort', onAbort)
        resolve(ABORTED)
      }
    )
  })
}

async function renderGraphvizSvg(
  source: string,
  opts: {
    blockId: string
    theme: MermaidTheme
    blockType: 'diagram' | 'mindMap'
    signal?: AbortSignal
  }
): Promise<MermaidRenderResult> {
  // Abort is checked before the cache lookup, preserving the existing
  // `cancelled` contract: an aborted caller never receives a cached SVG.
  if (opts.signal?.aborted) {
    return { ok: false, code: 'cancelled' }
  }
  const key = diagramSvgCacheKey('graphviz', opts.theme, source)
  const cached = diagramSvgCache.get(key)
  if (cached !== undefined) {
    return { ok: true, svg: cached }
  }
  const outcome = await raceWithAbort(graphvizHost.render(key, source), opts.signal)
  if (outcome === ABORTED || opts.signal?.aborted) {
    return { ok: false, code: 'cancelled' }
  }
  switch (outcome.kind) {
    case 'cancelled':
      return { ok: false, code: 'cancelled' }
    case 'timeout':
      return { ok: false, code: 'render_error', detail: GRAPHVIZ_TIMEOUT_DETAIL }
    case 'worker_error':
      return { ok: false, code: 'render_error' }
    case 'errors': {
      const detail = boundedDetail(outcome.messages.join(' '))
      return detail
        ? { ok: false, code: 'render_error', detail }
        : { ok: false, code: 'render_error' }
    }
    case 'svg': {
      // Same containment as the pre-worker path: a sanitizer throw is a
      // render_error, never a rejection into the editor.
      let clean: string
      try {
        clean = sanitizeDiagramSvg(outcome.svg)
      } catch {
        return { ok: false, code: 'render_error' }
      }
      if (!clean) {
        return { ok: false, code: 'render_error' }
      }
      diagramSvgCache.set(key, clean)
      return { ok: true, svg: clean }
    }
  }
}
