import { init } from 'oxbox'
import { RENDER_MAX_CODE_BYTES } from '../../../shared/constants/index.js'
import type { RenderLanguage, RenderMode } from '../../../shared/schemas/render-content.js'
import { adaptCompiledModule } from './compiler-adapt.js'
import { transformRenderSource } from './compiler-transform.js'

/**
 * Dedicated compiler worker for Render Notes.
 *
 * Runs oxbox (WASM) off the main thread so compilation cannot block the UI,
 * and so the worker's own narrow HTTP CSP can grant `wasm-unsafe-eval`
 * without widening the app-wide policy. The host validates inputs before
 * posting; this worker still bounds work defensively.
 */

let initPromise: Promise<void> | null = null

function ensureInit(): Promise<void> {
  if (initPromise === null) {
    initPromise = init().catch((error: unknown) => {
      // Allow a later attempt after a transient WASM/init failure instead of
      // caching the rejection forever for the lifetime of this worker.
      initPromise = null
      throw error
    })
  }
  return initPromise
}

export interface CompileWorkerRequest {
  id: number
  source: string
  mode: RenderMode
  language: RenderLanguage
}

export interface CompileWorkerResponse {
  id: number
  ok: boolean
  code?: string
  error?: string
}

async function compile(
  source: string,
  mode: RenderMode,
  language: RenderLanguage
): Promise<CompileWorkerResponse> {
  if (source.length > RENDER_MAX_CODE_BYTES) {
    return { id: -1, ok: false, error: 'The Render source is too large to compile.' }
  }

  try {
    await ensureInit()
  } catch (error) {
    return {
      id: -1,
      ok: false,
      error: `The Render compiler could not start: ${error instanceof Error ? error.message : String(error)}`
    }
  }

  const transformed = transformRenderSource(source, language)
  if (!transformed.ok) {
    return {
      id: -1,
      ok: false,
      error: `The source could not be compiled: ${transformed.error}`
    }
  }

  const adapted = adaptCompiledModule(transformed.code, mode)
  if (!adapted.ok) {
    return {
      id: -1,
      ok: false,
      error: adapted.error ?? 'The compiled source could not be prepared.'
    }
  }
  return { id: -1, ok: true, code: adapted.code }
}

self.onmessage = (event: MessageEvent<CompileWorkerRequest>): void => {
  const data = event.data
  const id = typeof data?.id === 'number' ? data.id : -1
  const source = typeof data?.source === 'string' ? data.source : ''
  const mode: RenderMode = data?.mode === 'script' ? 'script' : 'component'
  const language: RenderLanguage = data?.language === 'tsx' ? 'tsx' : 'jsx'
  void compile(source, mode, language).then((result) => {
    const response: CompileWorkerResponse = { ...result, id }
    self.postMessage(response)
  })
}
