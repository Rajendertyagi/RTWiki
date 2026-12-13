/**
 * Ambient types for `@plantuml/core`, which ships JavaScript only.
 *
 * The package publishes no `.d.ts`, so importing it would otherwise be an
 * implicit `any` (TS7016). Only the surface RTWiki uses is declared, and it
 * is deliberately narrow: `renderToString` as called by the PlantUML host
 * adapter in `diagram-render.ts`, plus the three side-effect support modules
 * the `PLANTUML_STDLIB_LOADER` hook dynamic-imports on first need.
 *
 * Verified against `@plantuml/core@1.2026.10` (exact-pinned): the engine
 * reads `options.dark` and `options.maxSvgSize` (a number; `0` disables the
 * size cap — see the adapter for why RTWiki passes `0`).
 */
declare module '@plantuml/core' {
  export function renderToString(
    lines: string[],
    onSuccess: (svg: string) => void,
    onError: (message: string) => void,
    options?: { dark?: boolean; maxSvgSize?: number }
  ): void
}

/**
 * Classic scripts that register the global the engine reads once they have
 * run (`PLANTUML_THEMES`, `PLANTUML_EMOJI`, `PLANTUML_OPENICONIC`); they are
 * imported for that side effect only.
 */
declare module '@plantuml/core/themes.js'
declare module '@plantuml/core/emoji.js'
declare module '@plantuml/core/openiconic.js'
