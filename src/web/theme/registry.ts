import { FLOATING, NOTIFICATION, RTWIKI_SCROLL } from './constants.js'
import { buildThemes, resolveTheme } from './theme-collection.js'
import { type AppTheme, DEFAULT_THEME_ID } from './tokens.js'

export type { AppTheme }
export { DEFAULT_THEME_ID, FLOATING, NOTIFICATION, RTWIKI_SCROLL }

/**
 * RTWiki theme registry.
 *
 * Themes are discovered at build time with Vite's standard `import.meta.glob`:
 * dropping a JSON file into `src/web/themes/` makes it available on the next
 * build with no code change. Each file is validated through the same Zod loader
 * the app uses. A malformed theme is skipped with a visible warning rather than
 * breaking the app; the default theme is always present as the fallback.
 * Unknown or retired DB theme IDs auto-fallback to `'default'` (ADR-054).
 */

/**
 * Vite replaces import.meta.glob with static imports at build time. Bun (the
 * test runner) does not implement it, so under Bun we fall back to reading the
 * same directory with node:fs. Both paths feed the same buildThemes() factory,
 * so validation and behaviour are identical.
 */
const themeFiles: Record<string, unknown> =
  import.meta.env !== undefined && 'DEV' in import.meta.env
    ? (import.meta.glob('../themes/*.json', {
        eager: true,
        import: 'default'
      }) as Record<string, unknown>)
    : ((await import('./theme-files-bun.js')).readThemeFilesFromDisk() as Record<string, unknown>)

function idFromPath(path: string): string {
  const name = path.split('/').pop() ?? path
  return name.replace(/\.json$/, '')
}

export const APP_THEMES: Readonly<Record<string, AppTheme>> = buildThemes(
  Object.entries(themeFiles).map(([path, json]) => [idFromPath(path), json] as const)
)

export function getTheme(id: string): AppTheme {
  return resolveTheme(APP_THEMES, id)
}
