import { init, transformSync } from 'oxbox'
import { RENDER_MAX_CODE_BYTES } from '../../../shared/constants/index.js'
import type { RenderMode } from '../../../shared/schemas/render-content.js'
import { adaptCompiledModule } from './compiler-adapt.js'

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
}

export interface CompileWorkerResponse {
  id: number
  ok: boolean
  code?: string
  error?: string
}

async function compile(source: string, mode: RenderMode): Promise<CompileWorkerResponse> {
  if (source.length > RENDER_MAX_CODE_BYTES) {
    return { id: -1, ok: false, error: 'The linked source is too large to compile.' }
  }

  try {
    await ensureInit()
  } catch (error) {
    return {
      id: -1,
      ok: false,
      error: `The JSX compiler could not start: ${error instanceof Error ? error.message : String(error)}`
    }
  }

  let result: ReturnType<typeof transformSync>
  try {
    result = transformSync('Note.jsx', source, {
      lang: 'jsx',
      sourceType: 'module',
      jsx: {
        runtime: 'automatic',
        importSource: 'react',
        development: false,
        pure: true
      },
      sourcemap: false
    })
  } catch (error) {
    return {
      id: -1,
      ok: false,
      error: `The linked source could not be compiled: ${error instanceof Error ? error.message : String(error)}`
    }
  }

  if (result.errors.length > 0) {
    const messages = result.errors
      .map((entry) => entry.message)
      .filter((message) => message.length > 0)
    return {
      id: -1,
      ok: false,
      error: messages.length > 0 ? messages.join('\n') : 'The linked source has syntax errors.'
    }
  }

  const adapted = adaptCompiledModule(result.code, mode)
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
  void compile(source, mode).then((result) => {
    const response: CompileWorkerResponse = { ...result, id }
    self.postMessage(response)
  })
}
