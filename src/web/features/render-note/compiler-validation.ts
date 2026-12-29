import { RENDER_MAX_CODE_BYTES } from '../../../shared/constants/index.js'

export interface CompileSuccess {
  ok: true
  code: string
}

export interface CompileFailure {
  ok: false
  error: string
}

export type CompileResult = CompileSuccess | CompileFailure

/** The size guard, shared so the host pre-flight and the pipeline agree. */
export function renderSourceSizeFailure(source: string): CompileFailure | null {
  return source.length > RENDER_MAX_CODE_BYTES
    ? { ok: false, error: 'The Render source is too large to compile.' }
    : null
}
