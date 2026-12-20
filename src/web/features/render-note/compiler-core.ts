import { init } from 'oxbox'
import { RENDER_MAX_CODE_BYTES } from '../../../shared/constants/index.js'
import type { RenderLanguage, RenderMode } from '../../../shared/schemas/render-content.js'
import { adaptCompiledModule } from './compiler-adapt.js'
import { transformRenderSource } from './compiler-transform.js'

/**
 * The one compile pipeline shared by the main-thread fallback (`compiler.ts`)
 * and the dedicated compiler worker (`compiler-worker.ts`): size guard, lazy
 * oxbox init, then transform -> adapt -> result shaping. Host orchestration
 * (worker lifecycle, deadline, fallback policy) stays in the host modules.
 *
 * oxbox is a TRANSFORMATION, not a safety boundary — under the own-code trust
 * model (ADR-048) the compiled output runs in the main app by design, gated
 * only by the note's `enabled` switch.
 */

export interface CompileSuccess {
  ok: true
  code: string
}

export interface CompileFailure {
  ok: false
  error: string
}

export type CompileResult = CompileSuccess | CompileFailure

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

/** The size guard, shared so the host pre-flight and the pipeline agree. */
export function renderSourceSizeFailure(source: string): CompileFailure | null {
  return source.length > RENDER_MAX_CODE_BYTES
    ? { ok: false, error: 'The Render source is too large to compile.' }
    : null
}

/** Compiles a Render Note source. Never throws. */
export async function compileRenderSourceCore(
  source: string,
  mode: RenderMode,
  language: RenderLanguage
): Promise<CompileResult> {
  const tooLarge = renderSourceSizeFailure(source)
  if (tooLarge !== null) return tooLarge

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
    // Deliberately ONE message for both hosts. Before this core existed, the
    // worker said "The source could not be compiled" while the host's
    // direct/fallback path said "The linked source could not be compiled".
    // The fallback only runs where no Worker exists (tests, Bun) and is never
    // used to paper over a browser worker failure, so the worker wording is
    // kept everywhere rather than reintroducing a per-host format. No test
    // asserted the old host wording.
    return { ok: false, error: `The source could not be compiled: ${transformed.error}` }
  }

  const adapted = adaptCompiledModule(transformed.code, mode)
  if (!adapted.ok) {
    return { ok: false, error: adapted.error ?? 'The compiled source could not be prepared.' }
  }
  return { ok: true, code: adapted.code }
}
