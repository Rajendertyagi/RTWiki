import type { RenderLanguage, RenderMode } from '../../../shared/schemas/render-content.js'
import { compileRenderSourceCore } from './compiler-core.js'

/**
 * Dedicated compiler worker for Render Notes.
 *
 * Runs oxbox (WASM) off the main thread so compilation cannot block the UI,
 * and so the worker's own narrow HTTP CSP can grant `wasm-unsafe-eval`
 * without widening the app-wide policy. The host validates inputs before
 * posting; this worker still bounds work defensively.
 *
 * The compile pipeline itself lives in `compiler-core.ts`, shared with the
 * host's non-browser fallback; this file is only the message protocol.
 */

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

self.onmessage = (event: MessageEvent<CompileWorkerRequest>): void => {
  const data = event.data
  const id = typeof data?.id === 'number' ? data.id : -1
  const source = typeof data?.source === 'string' ? data.source : ''
  const mode: RenderMode = data?.mode === 'script' ? 'script' : 'component'
  const language: RenderLanguage = data?.language === 'tsx' ? 'tsx' : 'jsx'
  void compileRenderSourceCore(source, mode, language).then((result) => {
    const response: CompileWorkerResponse = { ...result, id }
    self.postMessage(response)
  })
}
