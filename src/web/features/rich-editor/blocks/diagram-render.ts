import { adaptDiagramSvgForDark } from './diagram-dark-adapt.js'
import type { GraphvizWorkerRequest } from './graphviz-worker.js'
import { type MermaidRenderResult, type MermaidTheme, renderMermaidSvg } from './mermaid-render.js'
import { sanitizeDiagramSvg } from './svg-sanitize.js'

/**
 * Language dispatcher for diagram blocks (ADR-038 follow-up).
 *
 * Mermaid keeps its own pipeline untouched (`renderMermaidSvg`: fixed strict
 * config, serialized queue, sanitized output) — this module only routes to
 * it. PlantUML renders through the official `@plantuml/core` engine (Option
 * B Phase 2, adapter below): callback `renderToString`, serialized through a
 * single-slot queue with a 15 s watchdog, and its SVG goes through the same
 * `sanitizeDiagramSvg` pass as Mermaid output before it reaches the
 * document. Failures resolve to the same bounded result shape Mermaid uses
 * — never thrown into the editor.
 *
 * Graphviz renders through the official `@viz-js/viz` engine in a dedicated
 * worker (`graphviz-worker.ts`, Option B Phase 1): dense DOT layout is
 * synchronous CPU work that can run for tens of seconds, so it must never
 * block the main thread, and only a worker can be terminated on timeout.
 * The host adapter below owns the worker lifecycle — lazy spawn, request-id
 * correlation, a 10 s timeout with terminate/respawn, a FIFO queue,
 * in-flight dedup, and stale-reply discard — and the dispatcher owns
 * sanitization and the in-memory SVG cache. The inert frame runtime keeps
 * its own `@p10node/graphviz` copy (ADR-047/ADR-049); host surfaces —
 * including Render Notes and authored HTML previews since ADR-049 — render
 * through this dispatcher.
 *
 * The PlantUML engine is lazy-imported so it never lands in the initial
 * application chunk; only a block actually using that language pays for it.
 * The Graphviz worker chunk likewise loads only on first use (or during the
 * idle warm-up in `warmGraphvizWorker` / `warmPlantumlEngine`).
 *
 * The inert frame runtime keeps its own `@p10node/plantuml` /
 * `@p10node/graphviz` copies; host surfaces render through this dispatcher
 * (hybrid, ADR-039 host clauses superseded by the Option B ADR; Render
 * Note + authored-preview hydration moved here by ADR-049).
 *
 * Dark mode (ADR-051): PlantUML/Graphviz output is recoloured for display
 * by `adaptDiagramSvgForDark` AFTER sanitization when the theme is dark.
 * The cache stores the sanitized pre-remap SVG (keyed by
 * `(language, theme, source)`); the remap runs on return, hit or miss, so
 * remapped output is never cached under a theme-less key. Mermaid is
 * untouched — it has its own dark theme.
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
  return renderPlantumlSvg(source, opts)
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
 * - One in-flight render plus a FIFO queue: requests run one at a time in
 *   arrival order, each settling with its own result. Distinct diagrams
 *   never cancel each other. Superseding a re-rendered diagram is the
 *   caller's concern (the dispatcher's AbortSignal race and the view's
 *   generation tokens), not the host's — an aborted caller's queued
 *   request still runs to completion for any deduped callers, and its
 *   result is discarded by the aborted caller.
 * - In-flight dedup: a concurrent render with the same key as the in-flight
 *   or any queued request shares that request's promise — one worker call.
 * - Timeout: 10 s per started render. On expiry the worker is terminated
 *   and forgotten (the next render respawns a fresh one), the in-flight
 *   caller settles `timeout`, and queued requests proceed in FIFO order
 *   on the fresh worker — they never started, so they did not time out.
 *   Worker `onerror` (and an unusable reply payload) does the same with
 *   `worker_error` for the in-flight caller only.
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
  private queue: PendingGraphvizRequest[] = []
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

  /** Renders `source` on the worker, applying dedup and the FIFO queue. */
  render(key: string, source: string): Promise<GraphvizWorkerOutcome> {
    if (this.inFlight?.key === key) return this.inFlight.promise
    const queuedMatch = this.queue.find((request) => request.key === key)
    if (queuedMatch !== undefined) return queuedMatch.promise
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
    this.queue.push(request)
    this.pumpQueue()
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
    // Terminate + forget: the next render (including queued ones, via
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
    if (this.inFlight !== null) return
    const next = this.queue.shift()
    if (next === undefined) return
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
 * The production worker factory: a same-origin Vite worker chunk. Uses
 * Vite's standard `new URL(..., import.meta.url)` worker form — the same
 * `new Worker(url, { type: 'module' })` construction as the office-engine
 * and render-compiler workers — so Vite bundles `graphviz-worker.ts` (and
 * its `@viz-js/viz` import) as a worker entry at build time. In Bun unit
 * tests this factory is never invoked (tests inject a fake host instead).
 */
function createGraphvizWorker(): GraphvizWorkerLike {
  const worker = new Worker(new URL('./graphviz-worker.ts', import.meta.url), {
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
 * theme-independent today: the key is the dispatcher's contract, and the
 * ADR-051 dark remap applies after retrieval. Stores the SANITIZED,
 * PRE-REMAP svg, so a hit never re-runs the sanitizer and remapped output
 * is never cached under a theme-less key. Errors and empty results are
 * never stored (the dispatcher only calls `set` on a non-empty sanitized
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

/**
 * The ADR-051 dark remap, applied to sanitized output on its way out —
 * cache hit or miss — never before caching. Light theme returns the
 * sanitized SVG byte-for-byte.
 */
function forTheme(svg: string, theme: MermaidTheme): string {
  return theme === 'dark' ? adaptDiagramSvgForDark(svg) : svg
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
    return { ok: true, svg: forTheme(cached, opts.theme) }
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
      return { ok: true, svg: forTheme(clean, opts.theme) }
    }
  }
}

// ---------------------------------------------------------------------------
// PlantUML host adapter (Option B Phase 2)
// ---------------------------------------------------------------------------

/** Deadline for one started PlantUML render before its caller times out. */
export const PLANTUML_RENDER_TIMEOUT_MS = 15_000

/** Bounded detail shown when a PlantUML render exceeds its deadline. */
const PLANTUML_TIMEOUT_DETAIL = 'PlantUML render timed out.'

/**
 * The minimal engine surface the host adapter drives: the callback form of
 * `@plantuml/core`'s `renderToString`. Deliberately narrower than the real
 * module type so unit tests can inject a fake engine without the TeaVM
 * build (which cannot run outside a browser).
 */
export interface PlantumlEngineLike {
  renderToString(
    lines: string[],
    onSuccess: (svg: string) => void,
    onError: (message: string) => void,
    options?: { dark?: boolean; maxSvgSize?: number }
  ): void
}

/** Loads the real engine. May reject; the host forgets a failed load. */
export type PlantumlEngineLoader = () => Promise<PlantumlEngineLike>

/**
 * The engine's `PLANTUML_STDLIB_LOADER` hook signature: asked for a support
 * file the first time a diagram needs one (`!theme`, emoji, OpenIconic).
 * Returning `true` means the hook handled the request (via `ok`/`fail`).
 */
export type PlantumlSupportFileLoader = (
  file: string,
  ok: () => void,
  fail: (message: string) => void
) => boolean

/** The outcome of one host render, before dispatcher mapping/sanitization. */
export type PlantumlRenderOutcome =
  | { kind: 'svg'; svg: string }
  | { kind: 'error'; message: string }
  | { kind: 'cancelled' }
  | { kind: 'timeout' }

/**
 * The source the way the engine wants it: inside `@start…` / `@end…` lines.
 *
 * Bare snippets (pasted from notes or AI chats, or left marker-less in a
 * fence) otherwise fail "Diagram not supported". If the trimmed source does
 * not start with `@start`, wrap it in `@startuml` / `@enduml`;
 * `@startgantt` / `@startmindmap` / … already start with `@start` and pass
 * through untouched.
 */
export function withPlantumlMarkers(source: string): string {
  return source.trimStart().startsWith('@start') ? source : `@startuml\n${source}\n@enduml`
}

/**
 * Builds the `PLANTUML_STDLIB_LOADER` hook from a file→importer map.
 *
 * Left to itself, the engine appends `<script src="themes.js">` resolved
 * against the page, and this app has no such file next to its pages.
 * Importing the package's own copy runs the same script as part of this
 * build, which registers the global the engine then reads
 * (`PLANTUML_THEMES`, …) — lazy, first-need only, no network. Anything else
 * (stdlib `!include <C4/…>` bundles, local files) is not shipped in the npm
 * package, so it fails in-diagram and the dispatcher surfaces RTWiki error
 * text for it.
 */
export function createPlantumlSupportFileLoader(
  importers: ReadonlyMap<string, () => Promise<unknown>>
): PlantumlSupportFileLoader {
  return (file, ok, fail) => {
    const load = importers.get(file)
    if (!load) {
      fail(`${file} is not available`)
      return true
    }
    load().then(
      () => ok(),
      (err: unknown) => fail(err instanceof Error ? err.message : String(err))
    )
    return true
  }
}

/** The production support-file importers: the package's own bundled copies. */
const PLANTUML_SUPPORT_IMPORTERS: ReadonlyMap<string, () => Promise<unknown>> = new Map([
  ['themes.js', () => import('@plantuml/core/themes.js')],
  ['emoji.js', () => import('@plantuml/core/emoji.js')],
  ['openiconic.js', () => import('@plantuml/core/openiconic.js')]
])

/** The production `PLANTUML_STDLIB_LOADER` hook. */
export const plantumlSupportFileLoader: PlantumlSupportFileLoader = createPlantumlSupportFileLoader(
  PLANTUML_SUPPORT_IMPORTERS
)

/**
 * Owns the PlantUML engine lifecycle behind the dispatcher seam.
 *
 * - Lazy singleton: the engine (and its `@viz-js/viz` hand-over) loads on
 *   the first render (or `warm()`), never at module load. A failed load is
 *   forgotten, so the next render retries — the block's Retry button
 *   re-attempts through here.
 * - Serialization queue: the TeaVM engine is single-slot (a call made while
 *   another is running steals its module state and one callback never
 *   fires), so renders run one at a time, in order. The queue is chained on
 *   the underlying engine promise; each caller races that promise against
 *   its AbortSignal and the watchdog.
 * - Abort: checked before the engine is called (a queued render whose
 *   caller aborted settles `cancelled` without touching the engine) and
 *   raced during flight (the caller settles `cancelled` immediately, the
 *   underlying render continues, and its result is discarded).
 * - Watchdog: 15 s per started render. On expiry the caller settles
 *   `timeout` and the engine is marked suspect, but the queue does NOT
 *   start a concurrent render — the next run waits for the stale render to
 *   settle, because JS module caching means forgetting the singleton does
 *   not unload a hung engine. Fresh-instance recovery applies only on an
 *   actual engine crash (upstream semantics) and on failed load.
 * - Queued-caller watchdog: a caller still waiting behind a hung render
 *   must not pend forever. When the engine is marked suspect, every queued
 *   caller arms a timer of one watchdog duration; if its run has not
 *   started by then it settles `timeout` without ever touching the engine
 *   (single-slot serialization is preserved — no concurrent render ever
 *   starts). A caller enqueued while the engine is already suspect arms
 *   immediately. If the stale render settles within the grace window, the
 *   queued run starts normally and its own per-render watchdog governs.
 */
export class PlantumlEngineHost {
  private readonly loadEngine: PlantumlEngineLoader
  private readonly supportFileLoader: PlantumlSupportFileLoader
  private readonly timeoutMs: number
  private enginePromise: Promise<PlantumlEngineLike> | null = null
  private queue: Promise<unknown> = Promise.resolve()
  private suspect = false
  /** Armers for callers still queued behind an in-flight render. */
  private queuedArmers = new Set<() => void>()

  constructor(deps: {
    loadEngine: PlantumlEngineLoader
    supportFileLoader?: PlantumlSupportFileLoader
    timeoutMs?: number
  }) {
    this.loadEngine = deps.loadEngine
    this.supportFileLoader = deps.supportFileLoader ?? plantumlSupportFileLoader
    this.timeoutMs = deps.timeoutMs ?? PLANTUML_RENDER_TIMEOUT_MS
  }

  /**
   * Loads the engine (and thereby starts its parse) if it is not already
   * loaded. Silent on failure: the lazy render path retries.
   */
  warm(): Promise<void> {
    return this.loadEngineOnce().then(
      () => undefined,
      () => undefined
    )
  }

  /** True after a watchdog expiry marked the engine suspect. */
  get engineSuspect(): boolean {
    return this.suspect
  }

  /**
   * Renders `source` on the engine, serialized behind earlier renders.
   * `dark` maps the RTWiki theme; `maxSvgSize: 0` disables the upstream
   * size cap, which Phase 0 proved fails legitimately tall diagrams
   * (RTWiki's own bounds are the page-JSON cap and this watchdog).
   */
  render(
    source: string,
    opts: { dark: boolean; signal?: AbortSignal }
  ): Promise<PlantumlRenderOutcome> {
    const { signal } = opts
    if (signal?.aborted) {
      return Promise.resolve({ kind: 'cancelled' })
    }
    let settleTimeout!: (outcome: PlantumlRenderOutcome) => void
    const timeoutPromise = new Promise<PlantumlRenderOutcome>((resolve) => {
      settleTimeout = resolve
    })
    // Queued-caller watchdog (see class doc): armed when the engine is
    // marked suspect — or immediately when enqueued behind an already
    // suspect engine — and disarmed the moment this caller's run starts.
    // Firing settles this caller `timeout` without touching the engine, so
    // a hung render can never wedge the queue behind it forever.
    let queueTimer: ReturnType<typeof setTimeout> | null = null
    let started = false
    let queueTimedOut = false
    const armQueueTimer = (): void => {
      if (started || queueTimer !== null) return
      queueTimer = setTimeout(() => {
        queueTimer = null
        queueTimedOut = true
        this.queuedArmers.delete(armQueueTimer)
        settleTimeout({ kind: 'timeout' })
      }, this.timeoutMs)
    }
    const disarmQueueTimer = (): void => {
      if (queueTimer !== null) {
        clearTimeout(queueTimer)
        queueTimer = null
      }
    }
    this.queuedArmers.add(armQueueTimer)
    if (this.suspect) armQueueTimer()
    const run = async (): Promise<PlantumlRenderOutcome> => {
      started = true
      disarmQueueTimer()
      this.queuedArmers.delete(armQueueTimer)
      if (queueTimedOut) {
        return { kind: 'timeout' }
      }
      if (signal?.aborted) {
        return { kind: 'cancelled' }
      }
      let engine: PlantumlEngineLike
      try {
        engine = await this.loadEngineOnce()
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : '' }
      }
      if (signal?.aborted) {
        return { kind: 'cancelled' }
      }
      const timer = setTimeout(() => {
        this.suspect = true
        // Wake every caller still queued behind this hung render: each arms
        // its one-watchdog grace timer (see class doc).
        for (const arm of [...this.queuedArmers]) arm()
        settleTimeout({ kind: 'timeout' })
      }, this.timeoutMs)
      try {
        return await new Promise<PlantumlRenderOutcome>((resolve) => {
          try {
            engine.renderToString(
              withPlantumlMarkers(source).split(/\r\n|\r|\n/),
              (svg) => {
                this.suspect = false
                resolve({ kind: 'svg', svg })
              },
              (message) => resolve({ kind: 'error', message }),
              { dark: opts.dark, maxSvgSize: 0 }
            )
          } catch (err) {
            resolve({ kind: 'error', message: err instanceof Error ? err.message : '' })
          }
        })
      } finally {
        clearTimeout(timer)
      }
    }
    // The queue chains on the underlying render: the next run starts only
    // once this one has settled, even if this caller already timed out or
    // aborted (its result is then discarded).
    const underlying = this.queue.then(run, run)
    this.queue = underlying.then(
      () => undefined,
      () => undefined
    )
    if (signal === undefined) {
      return Promise.race([underlying, timeoutPromise])
    }
    let resolveAbort!: (outcome: PlantumlRenderOutcome) => void
    const onAbort = (): void => {
      disarmQueueTimer()
      this.queuedArmers.delete(armQueueTimer)
      resolveAbort({ kind: 'cancelled' })
    }
    const abortPromise = new Promise<PlantumlRenderOutcome>((resolve) => {
      resolveAbort = resolve
      signal.addEventListener('abort', onAbort, { once: true })
    })
    return Promise.race([underlying, timeoutPromise, abortPromise]).finally(() => {
      signal.removeEventListener('abort', onAbort)
    })
  }

  private loadEngineOnce(): Promise<PlantumlEngineLike> {
    if (this.enginePromise !== null) return this.enginePromise
    // Register the support-file hook before the engine's first render, so
    // `!theme`/emoji/icon diagrams load the bundled copies offline.
    const host = globalThis as { PLANTUML_STDLIB_LOADER?: PlantumlSupportFileLoader }
    host.PLANTUML_STDLIB_LOADER = this.supportFileLoader
    const loading = this.loadEngine()
    this.enginePromise = loading
    // Forget a failed load, so the next render (a Retry, another block) can
    // try again instead of failing forever.
    loading.catch(() => {
      if (this.enginePromise === loading) this.enginePromise = null
    })
    return loading
  }
}

/**
 * The production engine loader: hand the `@viz-js/viz` **module namespace**
 * to the engine as `globalThis.PLANTUML_VIZ` (and `globalThis.Viz`), then
 * dynamic-import `@plantuml/core`. The namespace — not an instantiated Viz —
 * is required: the engine calls `.instance()` itself and keeps its own
 * instance (Phase 0 correction). The support-file hook is registered by the
 * host before this runs.
 */
async function loadPlantumlEngine(): Promise<PlantumlEngineLike> {
  const host = globalThis as { PLANTUML_VIZ?: unknown; Viz?: unknown }
  const viz = await import('@viz-js/viz')
  host.PLANTUML_VIZ = viz
  host.Viz = viz
  return import('@plantuml/core')
}

let plantumlHost = new PlantumlEngineHost({ loadEngine: loadPlantumlEngine })

/**
 * Warms the PlantUML engine during idle time (import + Viz hand-over, no
 * render), so the first real render is not a cold multi-MB parse mid-edit.
 * Silent on failure — the lazy render path applies.
 */
export function warmPlantumlEngine(): void {
  void plantumlHost.warm()
}

/** Test seam: replaces the module host. `null` restores the production host. */
export function __setPlantumlEngineHostForTests(host: PlantumlEngineHost | null): void {
  plantumlHost = host ?? new PlantumlEngineHost({ loadEngine: loadPlantumlEngine })
}

// ---------------------------------------------------------------------------
// PlantUML error-picture detection (Phase 0 markers)
// ---------------------------------------------------------------------------

/**
 * Markers that identify an official PlantUML error picture in a
 * success-callback SVG (Phase 0): kind-1 source-echo pictures carry literal
 * `$version$` placeholders plus a final `cannot include …` / `Syntax Error?`
 * message; kind-2 unsupported-directive pictures carry `Diagram not
 * supported by this release` (including `@startdot` via the Viz hand-over —
 * an accepted limitation; direct DOT stays available via the Graphviz
 * worker). Kind-3 recoverable syntax produces a marker-less valid-looking
 * SVG and passes through as a success — a documented limitation, not
 * detected here.
 */
const PLANTUML_ERROR_MARKERS = [
  '$version$',
  'cannot include',
  'Syntax Error?',
  'Diagram not supported by this release'
] as const

/** Extracts the text content of every `<text>` element, tags stripped. */
function extractSvgTextContents(svg: string): string[] {
  const texts: string[] = []
  for (const match of svg.matchAll(/<text[^>]*>([\s\S]*?)<\/text>/g)) {
    const inner = match[1].replace(/<[^>]*>/g, '')
    const decoded = inner
      .replace(/&lt;/g, '<')
      .replace(/&gt;/g, '>')
      .replace(/&quot;/g, '"')
      .replace(/&apos;/g, "'")
      .replace(/&#39;/g, "'")
      .replace(/&amp;/g, '&')
    const trimmed = decoded.trim()
    if (trimmed.length > 0) texts.push(trimmed)
  }
  return texts
}

/**
 * Returns the bounded detail for an error picture, or `undefined` when the
 * SVG carries no error marker. Prefers the final message text (the
 * `cannot include …` / `Syntax Error?` line), then the kind-2 unsupported
 * line, then any marker-bearing text.
 */
function plantumlErrorDetail(svg: string): string | undefined {
  if (!PLANTUML_ERROR_MARKERS.some((marker) => svg.includes(marker))) {
    return undefined
  }
  const texts = extractSvgTextContents(svg)
  const preferred = [...texts]
    .reverse()
    .find((text) => text.includes('cannot include') || text.includes('Syntax Error?'))
  const unsupported = texts.find((text) => text.includes('Diagram not supported by this release'))
  const anyMarker = texts.find((text) =>
    PLANTUML_ERROR_MARKERS.some((marker) => text.includes(marker))
  )
  return boundedDetail(preferred ?? unsupported ?? anyMarker ?? 'PlantUML render error.')
}

// ---------------------------------------------------------------------------
// PlantUML dispatcher branch
// ---------------------------------------------------------------------------

async function renderPlantumlSvg(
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
  const key = diagramSvgCacheKey('plantuml', opts.theme, source)
  const cached = diagramSvgCache.get(key)
  if (cached !== undefined) {
    return { ok: true, svg: forTheme(cached, opts.theme) }
  }
  const outcome = await plantumlHost.render(source, {
    dark: opts.theme === 'dark',
    signal: opts.signal
  })
  switch (outcome.kind) {
    case 'cancelled':
      return { ok: false, code: 'cancelled' }
    case 'timeout':
      return { ok: false, code: 'render_error', detail: PLANTUML_TIMEOUT_DETAIL }
    case 'error': {
      const detail = boundedDetail(outcome.message)
      return detail
        ? { ok: false, code: 'render_error', detail }
        : { ok: false, code: 'render_error' }
    }
    case 'svg': {
      // Official error pictures arrive via the success callback; convert
      // them to RTWiki error text (never cached, never inserted).
      const errorDetail = plantumlErrorDetail(outcome.svg)
      if (errorDetail !== undefined) {
        return { ok: false, code: 'render_error', detail: errorDetail }
      }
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
      return { ok: true, svg: forTheme(clean, opts.theme) }
    }
  }
}
