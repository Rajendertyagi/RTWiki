import type { RenderLanguage } from '@rtwiki/shared/schemas/render-content'
import { transformSync } from 'oxbox'

/**
 * One OXC transform for Render Notes, shared by the worker and the direct
 * (non-browser) path.
 *
 * `lang` is the OXC source-language switch and comes from the note's stored
 * `language` field (`'jsx' | 'tsx'`), never from guessing: the same source can
 * be valid under both parsers with different meaning, so a failed parse is
 * reported as a syntax error instead of retried with the other language.
 *
 * `sourceType: 'unambiguous'` lets OXC decide between script and module style,
 * so both `function App() {}` and `export default …` parse without the caller
 * having to know.
 *
 * TypeScript support here means OXC strips TypeScript syntax before execution.
 * It provides no type-checking and installs no external packages.
 *
 * This transform is not a safety boundary — the isolated frame is.
 */
const TRANSFORM_OPTIONS = {
  sourceType: 'unambiguous',
  jsx: {
    runtime: 'automatic',
    importSource: 'react',
    development: false,
    pure: true
  },
  sourcemap: false
} as const

export type RenderTransformResult = { ok: true; code: string } | { ok: false; error: string }

/** Transforms a Render Note source for the isolated frame, never throwing. */
export function transformRenderSource(
  source: string,
  language: RenderLanguage
): RenderTransformResult {
  try {
    const result = transformSync(language === 'tsx' ? 'Note.tsx' : 'Note.jsx', source, {
      ...TRANSFORM_OPTIONS,
      lang: language
    })
    if (result.errors.length > 0) {
      const messages = result.errors
        .map((entry) => entry.message)
        .filter((message) => message.length > 0)
      return {
        ok: false,
        error: messages.length > 0 ? messages.join('\n') : 'The source has syntax errors.'
      }
    }
    return { ok: true, code: result.code }
  } catch (error) {
    return {
      ok: false,
      error: error instanceof Error ? error.message : String(error)
    }
  }
}
