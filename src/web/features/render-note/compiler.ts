import { RENDER_COMPILER_WORKER_PATH, RENDER_MAX_CODE_BYTES } from '@rtwiki/shared/constants'
import type { RenderLanguage, RenderMode } from '@rtwiki/shared/schemas/render-content'
import { init } from 'oxbox'
import { adaptCompiledModule } from './compiler-adapt.js'
import { transformRenderSource } from './compiler-transform.js'

export { type AdaptResult, adaptCompiledModule } from './compiler-adapt.js'

/**
 * JSX compilation for Render Notes.
 *
 * oxbox is a TRANSFORMATION, not a safety boundary — under the own-code
 * trust model (ADR-048) the compiled output runs in the main app by design,
 * gated only by the note's `enabled` switch. In a browser the compilation
 * runs in a dedicated Web Worker whose HTTP response carries a narrow CSP
 * granting `wasm-unsafe-eval`, so the app-wide CSP stays unchanged. In
 * non-browser environments (tests, Bun) the compiler falls back to direct
 * in-process oxbox.
 */

let initPromise: Promise<void> | null = null

function ensureInit(): Promise<void> {
  if (initPromise === null) {
    initPromise = init().catch((error: unknown) => {
      // Allow a later attempt after a transient WASM/init failure instead of
      // caching the rejection forever for the process lifetime.
      initPromise = null
      throw error
    })
  }
  return initPromise
}

export interface CompileSuccess {
  ok: true
  /** Classic script ready to execute in the main-app mount. */
  code: string
}

export interface CompileFailure {
  ok: false
  /** Human-readable reason, shown in the note. */
  error: string
}

export type CompileResult = CompileSuccess | CompileFailure

interface WorkerRequest {
  id: number
  source: string
  mode: RenderMode
  language: RenderLanguage
}

interface WorkerResponse {
  id: number
  ok: boolean
  code?: string
  error?: string
}

interface PendingRequest {
  resolve: (result: CompileResult) => void
  timer: ReturnType<typeof setTimeout> | null
}

/**
 * Deadline for one worker compile before the worker is terminated and the
 * pending request settles as a timeout. 10 s, matching the Graphviz worker
 * precedent (`GRAPHVIZ_RENDER_TIMEOUT_MS` in diagram-render.ts): a hung
 * worker must never leave a Render Note pending forever, and a compile that
 * legitimately needs longer than this is not a compile the UI can wait for.
 */
export const RENDER_COMPILER_WORKER_TIMEOUT_MS = 10_000

let workerTimeoutMs = RENDER_COMPILER_WORKER_TIMEOUT_MS

/**
 * Test-only override for the worker deadline, following the
 * `__setGraphvizWorkerHostForTests` pattern in diagram-render.ts. Passing
 * `null` restores the production deadline. Production code never calls this.
 */
export function __setRenderCompilerWorkerTimeoutMsForTests(ms: number | null): void {
  workerTimeoutMs = ms ?? RENDER_COMPILER_WORKER_TIMEOUT_MS
}

let worker: Worker | null = null
let workerRequestId = 0
let workerBroken = false
const pendingWorkerRequests = new Map<number, PendingRequest>()

function clearPendingTimer(pending: PendingRequest): void {
  if (pending.timer !== null) {
    clearTimeout(pending.timer)
    pending.timer = null
  }
}

function rejectPendingWorkerRequests(error: string): void {
  for (const pending of pendingWorkerRequests.values()) {
    clearPendingTimer(pending)
    pending.resolve({ ok: false, error })
  }
  pendingWorkerRequests.clear()
}

function resetWorker(): void {
  if (worker !== null) {
    worker.onmessage = null
    worker.onerror = null
    worker.terminate()
    worker = null
  }
  // A terminated worker will never answer, so its timers must not fire
  // later and reject requests belonging to a *fresh* worker. Callers settle
  // the pending requests themselves (onerror / catch / timeout paths).
  for (const pending of pendingWorkerRequests.values()) {
    clearPendingTimer(pending)
  }
}

function canUseCompilerWorker(): boolean {
  return typeof window !== 'undefined' && typeof Worker !== 'undefined'
}

function isWorkerInfraFailure(result: CompileResult): boolean {
  return (
    !result.ok &&
    (result.error === 'The JSX compiler worker stopped unexpectedly.' ||
      result.error.startsWith('The JSX compiler worker could not start'))
  )
}

function getCompilerWorker(): Worker {
  if (worker !== null) return worker
  const nextWorker = new Worker(RENDER_COMPILER_WORKER_PATH, { type: 'module' })
  nextWorker.onmessage = (event: MessageEvent<WorkerResponse>): void => {
    const data = event.data
    if (!data || typeof data.id !== 'number') return
    const pending = pendingWorkerRequests.get(data.id)
    if (!pending) return
    clearPendingTimer(pending)
    pendingWorkerRequests.delete(data.id)
    if (data.ok === true && typeof data.code === 'string') {
      pending.resolve({ ok: true, code: data.code })
      return
    }
    pending.resolve({
      ok: false,
      error: typeof data.error === 'string' ? data.error : 'The JSX source could not be compiled.'
    })
  }
  nextWorker.onerror = (): void => {
    resetWorker()
    rejectPendingWorkerRequests('The JSX compiler worker stopped unexpectedly.')
  }
  worker = nextWorker
  return nextWorker
}

function compileInWorker(
  source: string,
  mode: RenderMode,
  language: RenderLanguage
): Promise<CompileResult> {
  return new Promise<CompileResult>((resolve) => {
    try {
      const activeWorker = getCompilerWorker()
      const id = ++workerRequestId
      const pending: PendingRequest = { resolve, timer: null }
      pendingWorkerRequests.set(id, pending)
      pending.timer = setTimeout(() => {
        // Only the worker that was asked may be reset by this timer: if it
        // has already been replaced, this request was settled by whoever
        // replaced it and the timer is stale.
        if (worker !== activeWorker) return
        resetWorker()
        // The timeout message deliberately does not match
        // `isWorkerInfraFailure`: a hung worker is transient, so the next
        // compile retries with a fresh worker instead of latching
        // `workerBroken`. It still never falls back to compiling on the UI
        // thread — the caller sees this error and nothing else runs.
        rejectPendingWorkerRequests('The JSX compiler worker timed out. Please try again.')
      }, workerTimeoutMs)
      const request: WorkerRequest = { id, source, mode, language }
      activeWorker.postMessage(request)
    } catch (error) {
      resetWorker()
      rejectPendingWorkerRequests('The JSX compiler worker could not start.')
      resolve({
        ok: false,
        error: `The JSX compiler worker could not start: ${error instanceof Error ? error.message : String(error)}`
      })
    }
  })
}

async function compileDirect(
  source: string,
  mode: RenderMode,
  language: RenderLanguage
): Promise<CompileResult> {
  if (source.length > RENDER_MAX_CODE_BYTES) {
    return { ok: false, error: 'The JSX source is too large to compile.' }
  }

  try {
    await ensureInit()
  } catch (error) {
    return {
      ok: false,
      error: `The Render compiler could not start: ${error instanceof Error ? error.message : String(error)}`
    }
  }

  const transformed = transformRenderSource(source, language)
  if (!transformed.ok) {
    return {
      ok: false,
      error: `The linked source could not be compiled: ${transformed.error}`
    }
  }

  const adapted = adaptCompiledModule(transformed.code, mode)
  if (!adapted.ok) {
    return { ok: false, error: adapted.error ?? 'The compiled source could not be prepared.' }
  }
  return { ok: true, code: adapted.code }
}

/** Compiles a Render Note source for the main-app mount. Never throws. */
export async function compileRenderSource(
  source: string,
  mode: RenderMode,
  language: RenderLanguage
): Promise<CompileResult> {
  if (source.length > RENDER_MAX_CODE_BYTES) {
    return { ok: false, error: 'The Render source is too large to compile.' }
  }
  if (canUseCompilerWorker()) {
    if (workerBroken) {
      // A worker failure is never papered over by compiling on the UI thread:
      // the user is told, and a reload retries with a fresh worker.
      return {
        ok: false,
        error: 'The Render compiler worker failed earlier. Reload the page to retry.'
      }
    }
    const result = await compileInWorker(source, mode, language)
    if (isWorkerInfraFailure(result)) {
      // Do not silently compile on the UI thread: a worker failure is
      // reported to the user. Direct compilation stays for non-browser tests.
      workerBroken = true
      resetWorker()
    }
    return result
  }
  return compileDirect(source, mode, language)
}
