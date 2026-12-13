import { instance, type Viz } from '@viz-js/viz'

/**
 * Dedicated Graphviz worker (Option B Phase 1).
 *
 * Holds the single lazy `@viz-js/viz` instance off the main thread: dense
 * DOT layout is synchronous CPU work that can run for tens of seconds
 * (spike-measured complete-50 ≈ 58 s), so it must never block the editor,
 * and only a worker can be terminated when the host's timeout fires.
 *
 * Protocol (request-id correlated):
 * - request:  `{ id, source }`
 * - success:  `{ id, svg }` — the raw `svg_inline` output, unsanitized;
 *   sanitization stays the host dispatcher's job (`diagram-render.ts`).
 * - failure:  `{ id, errors }` — renderer messages as plain strings.
 *
 * `render()` is called directly, never `renderString()`: the structured
 * `errors[]` result is what the host turns into bounded `render_error`
 * detail. `engine` stays `'dot'`; a `layout=<engine>` graph attribute in
 * the source is honored by Graphviz core itself (spike-verified), so no
 * source parsing happens here or in the host.
 *
 * The instance is kicked off eagerly at worker startup, so merely spawning
 * the worker (the host's idle warm-up) pays the WASM load during idle time
 * instead of mid-edit. A failed load clears the cached promise so the next
 * message retries instead of replaying the rejection forever.
 */

export interface GraphvizWorkerRequest {
  id: number
  source: string
}

export type GraphvizWorkerResponse = { id: number; svg: string } | { id: number; errors: string[] }

let vizPromise: Promise<Viz> | null = null

function getViz(): Promise<Viz> {
  if (vizPromise === null) {
    vizPromise = instance().catch((error: unknown) => {
      // Allow a later attempt after a transient WASM/load failure instead of
      // caching the rejection for the lifetime of this worker.
      vizPromise = null
      throw error
    })
  }
  return vizPromise
}

// Warm eagerly: spawning this worker starts the WASM load immediately.
void getViz().catch(() => undefined)

self.onmessage = (event: MessageEvent<GraphvizWorkerRequest>): void => {
  const data = event.data
  const id = typeof data?.id === 'number' ? data.id : -1
  const source = typeof data?.source === 'string' ? data.source : ''
  void (async (): Promise<GraphvizWorkerResponse> => {
    try {
      const viz = await getViz()
      const result = viz.render(source, { format: 'svg_inline', engine: 'dot' })
      if (result.status === 'success') {
        return { id, svg: result.output }
      }
      const messages = result.errors
        .map((entry) => entry.message)
        .filter((message) => typeof message === 'string' && message.length > 0)
      return {
        id,
        errors: messages.length > 0 ? messages : ['Graphviz could not render this source.']
      }
    } catch (error) {
      return {
        id,
        errors: [error instanceof Error ? error.message : 'Graphviz render failed.']
      }
    }
  })().then((response) => {
    self.postMessage(response)
  })
}
