import type { RenderMode } from '../../../shared/schemas/render-content.js'

/**
 * Pure adaptation of oxbox's deterministic ESM output into a classic script
 * the main-app mount can execute with no module fetches (ADR-048): imports
 * are rewritten to reads from the host-provided `__rtwikiModules` table and
 * the finish line calls the host-provided `__rtwikiRender` handle.
 *
 * Shared by the host compiler and the dedicated compiler worker so the module
 * allowlist and rewrite rules have one source of truth.
 */

/** The only module specifiers a Render Note may import. */
export const ALLOWED_MODULES = new Set(['react', 'react/jsx-runtime', 'react/jsx-dev-runtime'])

export interface AdaptResult {
  ok: boolean
  code: string
  error?: string
}

function rewriteSpecifiers(specifiers: string, moduleId: string): string {
  const ref = `__rtwikiModules[${JSON.stringify(moduleId)}]`
  const statements: string[] = []

  const namespace = /\*\s+as\s+([A-Za-z_$][\w$]*)/.exec(specifiers)
  if (namespace) {
    statements.push(`const ${namespace[1]} = ${ref};`)
  }

  const defaultImport = /^([A-Za-z_$][\w$]*)\s*(?:,|$)/.exec(specifiers)
  if (defaultImport && !specifiers.startsWith('*')) {
    statements.push(`const ${defaultImport[1]} = ${ref}.default;`)
  }

  const named = /\{([^}]*)\}/.exec(specifiers)
  if (named) {
    const bindings = named[1]
      .split(',')
      .map((entry) => entry.trim())
      .filter((entry) => entry.length > 0)
      .map((entry) => {
        const parts = entry.split(/\s+as\s+/)
        return parts.length === 2 ? `${parts[0]}: ${parts[1]}` : entry
      })
    if (bindings.length > 0) {
      statements.push(`const { ${bindings.join(', ')} } = ${ref};`)
    }
  }

  return statements.join('\n')
}

export function adaptCompiledModule(code: string, mode: RenderMode): AdaptResult {
  const output: string[] = []

  for (const line of code.split('\n')) {
    const trimmed = line.trim()
    const importMatch = /^import\s+(.+?)\s+from\s+["']([^"']+)["'];?$/.exec(trimmed)
    if (importMatch) {
      const moduleId = importMatch[2]
      if (!ALLOWED_MODULES.has(moduleId)) {
        return {
          ok: false,
          code: '',
          error: `Imports from "${moduleId}" are not allowed in a Render Note. Only react and its JSX runtimes may be imported.`
        }
      }
      output.push(rewriteSpecifiers(importMatch[1], moduleId))
      continue
    }
    if (/^import\s/.test(trimmed) || /^export\s+(?!default\b)/.test(trimmed)) {
      return {
        ok: false,
        code: '',
        error:
          'This Render Note uses module syntax that is not supported. Use a default export and imports from react only.'
      }
    }
    output.push(line)
  }

  let adapted = output.join('\n')
  adapted = adapted.replace(/^[ \t]*export\s+default\s+/m, 'const __rtwikiDefault = ')
  if (/^[ \t]*export\s/m.test(adapted)) {
    return {
      ok: false,
      code: '',
      error: 'This Render Note must use a single default export.'
    }
  }

  const finish =
    mode === 'component'
      ? '__rtwikiRender.mountComponent(__rtwikiDefault);'
      : '__rtwikiRender.runScript();'

  return { ok: true, code: `${adapted}\n${finish}` }
}
