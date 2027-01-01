import { describe, expect, it } from 'bun:test'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { oklchLightnessOf } from '../src/web/theme/contrast.js'
import { DEFAULT_THEME_ID, resolveThemeSurfaces } from '../src/web/theme/tokens.js'
import { loadThemesFromDisk } from './helpers/theme-files.js'

/**
 * The web app discovers themes with Vite's import.meta.glob, which Bun cannot
 * execute. These tests read the same files from disk through the shared factory;
 * tests/theme-discovery.test.ts guards that both methods see the same files.
 */
const APP_THEMES = loadThemesFromDisk()
const DEFAULT_THEME_ID_VALUE = DEFAULT_THEME_ID

function getTheme(id: string) {
  return APP_THEMES[id] ?? APP_THEMES[DEFAULT_THEME_ID_VALUE]
}

function collectSourceFiles(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry)
    if (statSync(full).isDirectory()) {
      collectSourceFiles(full, out)
    } else if (/\.(ts|tsx|css)$/.test(entry)) {
      out.push(full)
    }
  }
  return out
}

describe('theme registry', () => {
  it('exposes a non-empty set of themes', () => {
    expect(Object.keys(APP_THEMES).length).toBeGreaterThan(0)
  })

  it('registers the default theme', () => {
    expect(APP_THEMES[DEFAULT_THEME_ID]).toBeDefined()
  })

  it.each(Object.keys(APP_THEMES))('%s declares both a light and a dark variant', (id) => {
    const theme = getTheme(id)
    expect(theme.surfaces.light).toBeDefined()
    expect(theme.surfaces.dark).toBeDefined()
  })

  it.each(Object.keys(APP_THEMES))('%s resolves every surface in both variants', (id) => {
    const surfaces = resolveThemeSurfaces(getTheme(id))
    for (const variantName of ['light', 'dark'] as const) {
      for (const key of [
        'canvas',
        'chrome',
        'rail',
        'floating',
        'border',
        'text',
        'textMuted',
        'defaultSurface',
        'disabled',
        'disabledBorder'
      ] as const) {
        const value = surfaces[variantName][key]
        expect(typeof value).toBe('string')
        expect(value).not.toBe('')
      }
    }
  })

  it.each(Object.keys(APP_THEMES))('%s keeps the canvas distinct from the chrome', (id) => {
    const surfaces = resolveThemeSurfaces(getTheme(id))
    for (const variantName of ['light', 'dark'] as const) {
      expect(surfaces[variantName].canvas).not.toBe(surfaces[variantName].chrome)
    }
  })

  it.each(Object.keys(APP_THEMES))('%s keeps the rail distinct from the chrome', (id) => {
    const surfaces = resolveThemeSurfaces(getTheme(id))
    for (const variantName of ['light', 'dark'] as const) {
      expect(surfaces[variantName].rail).not.toBe(surfaces[variantName].chrome)
    }
  })

  it.each(Object.keys(APP_THEMES))('%s keeps default distinct from disabled', (id) => {
    const surfaces = resolveThemeSurfaces(getTheme(id))
    for (const variantName of ['light', 'dark'] as const) {
      expect(surfaces[variantName].defaultSurface).not.toBe(surfaces[variantName].disabled)
    }
  })

  it('falls back to the default theme for an unknown id', () => {
    expect(getTheme('no-such-theme').id).toBe(DEFAULT_THEME_ID)
  })

  it('falls back to the default theme for a retired id', () => {
    expect(getTheme('pastel-dreams').id).toBe(DEFAULT_THEME_ID)
    expect(getTheme('pastel-dreams').id).toBe(DEFAULT_THEME_ID)
    expect(getTheme('vercel').id).toBe(DEFAULT_THEME_ID)
  })
})

/**
 * The structural surfaces must be separated by a *perceptible* step, not merely
 * by different values. Lightness is read in Oklab (L) from the resolved hex
 * tuples via contrast.ts.
 */
const MIN_LADDER_STEP = 0.03

describe('surface ladder separation', () => {
  // rail -> chrome -> canvas, ordered so a deeper region is a distinct step
  // from the one above it. `floating` is deliberately excluded: it is a fill
  // for overlays, and in the light scheme it is intentionally the same white
  // as the canvas.
  const ladder = ['rail', 'chrome', 'canvas'] as const

  // W-014 (Phase 5): classic-indigo uses Mantine's built-in Open Color
  // surfaces verbatim (zero custom hexes, rulebook §2.3 same-indices), and
  // two adjacent pairs fall short of MIN_LADDER_STEP: light rail->chrome
  // 0.0215 and dark chrome->canvas 0.0210. Waived for classic-indigo only;
  // every other theme/pair stays gated at 0.03. See docs/theme-waivers.md.
  const LADDER_WAIVER_PAIRS: ReadonlySet<string> = new Set([
    'classic-indigo/light:rail->chrome',
    'classic-indigo/dark:chrome->canvas',
    // W-015 (ADR-056): Catppuccin's own published surface steps are ~0.025.
    'catppuccin/light:rail->chrome',
    'catppuccin/light:chrome->canvas',
    'catppuccin/dark:chrome->canvas'
  ])

  it.each(Object.keys(APP_THEMES))(
    '%s separates rail, chrome and canvas by a perceptible step',
    (id) => {
      const surfaces = resolveThemeSurfaces(getTheme(id))
      for (const variantName of ['light', 'dark'] as const) {
        const variant = surfaces[variantName]
        for (let i = 1; i < ladder.length; i += 1) {
          const upper = ladder[i - 1]
          const lower = ladder[i]
          if (LADDER_WAIVER_PAIRS.has(`${id}/${variantName}:${upper}->${lower}`)) continue
          const step = Math.abs(oklchLightnessOf(variant[lower]) - oklchLightnessOf(variant[upper]))
          expect(
            step,
            `${id}/${variantName}: ${lower} (${variant[lower]}) must differ from ${upper} (${variant[upper]}) by at least ${MIN_LADDER_STEP} in Oklab L`
          ).toBeGreaterThanOrEqual(MIN_LADDER_STEP)
        }
      }
    }
  )

  it('keeps a deeper region darker than the one above it in the dark scheme', () => {
    const surfaces = resolveThemeSurfaces(getTheme(DEFAULT_THEME_ID))
    expect(oklchLightnessOf(surfaces.dark.chrome)).toBeLessThan(
      oklchLightnessOf(surfaces.dark.canvas)
    )
    expect(oklchLightnessOf(surfaces.dark.rail)).toBeLessThan(
      oklchLightnessOf(surfaces.dark.chrome)
    )
  })

  it('makes the document the brightest large surface in both schemes', () => {
    const surfaces = resolveThemeSurfaces(getTheme(DEFAULT_THEME_ID))
    for (const variantName of ['light', 'dark'] as const) {
      expect(oklchLightnessOf(surfaces[variantName].canvas)).toBeGreaterThan(
        oklchLightnessOf(surfaces[variantName].chrome)
      )
      expect(oklchLightnessOf(surfaces[variantName].canvas)).toBeGreaterThan(
        oklchLightnessOf(surfaces[variantName].rail)
      )
    }
  })
})

describe('legacy surface tokens', () => {
  // These names are deleted rather than aliased. An alias would preserve the
  // exact ambiguity that caused F1, so their absence is the contract.
  const legacyTokens = [
    '--rtwiki-background',
    '--rtwiki-surface',
    '--rtwiki-surface-raised',
    '--rtwiki-rail-bg'
  ]

  it('are no longer referenced anywhere in the web sources', () => {
    const offenders: string[] = []
    for (const file of collectSourceFiles(join(import.meta.dir, '..', 'src', 'web'))) {
      const contents = readFileSync(file, 'utf8')
      for (const token of legacyTokens) {
        // Exact-var match: `--rtwiki-surface` must not match the canonical
        // `--rtwiki-surface-chrome`/`-rail`/`-floating`/`-selected` vars.
        const exact = new RegExp(`${token.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?![\\w-])`)
        if (exact.test(contents)) {
          offenders.push(`${file}: ${token}`)
        }
      }
    }
    expect(offenders).toEqual([])
  })
})

describe('inline style objects', () => {
  /**
   * The codebase had 15 `style={{ ... }}` objects that hardcoded layout and
   * paint rules into individual components. All were moved into stylesheets.
   *
   * What may remain is a style object that carries *only* CSS custom
   * properties. That is the modern idiom for handing a data-driven value to
   * CSS - a resized pane width, a tree depth, a zoom level - and it keeps the
   * box model in the stylesheet. A literal property in a style object means
   * the size or colour is now defined in two places, which is the drift this
   * test exists to prevent.
   */
  const LITERAL_STYLE_PROPERTIES = [
    'width',
    'height',
    'minWidth',
    'minHeight',
    'maxWidth',
    'flex',
    'flexBasis',
    'flexShrink',
    'flexGrow',
    'padding',
    'paddingLeft',
    'paddingRight',
    'margin',
    'background',
    'backgroundColor',
    'color',
    'display',
    'position',
    'top',
    'left',
    'right',
    'bottom',
    'border',
    'textAlign',
    'letterSpacing',
    'fontSize',
    'gap'
  ]

  /** Every character of every `style={...}` object, brace-matched. */
  function collectStyleObjects(source: string): string[] {
    const found: string[] = []
    for (const match of source.matchAll(/style=\{\{/g)) {
      let depth = 0
      let i = match.index + 'style='.length
      for (; i < source.length; i += 1) {
        if (source[i] === '{') depth += 1
        else if (source[i] === '}') {
          depth -= 1
          if (depth === 0) {
            found.push(source.slice(match.index, i + 1))
            break
          }
        }
      }
    }
    return found
  }

  it('carry no layout or paint properties, only custom properties', () => {
    const offenders: string[] = []
    for (const file of collectSourceFiles(join(import.meta.dir, '..', 'src', 'web'))) {
      if (!file.endsWith('.tsx')) continue
      const contents = readFileSync(file, 'utf8')
      for (const styleObject of collectStyleObjects(contents)) {
        // Every top-level key in the object literal.
        const keys = [...styleObject.matchAll(/(?:^|[{,])\s*'?([A-Za-z][\w-]*)'?\s*:/g)].map(
          (m) => m[1]
        )
        for (const key of keys) {
          if (key.startsWith('--')) continue
          if (LITERAL_STYLE_PROPERTIES.includes(key)) {
            const line = contents.slice(0, contents.indexOf(styleObject)).split('\n').length
            offenders.push(`${file}:${line} style={{ ${key} }}`)
          }
        }
      }
    }
    expect(offenders).toEqual([])
  })

  it('are gone entirely, or carry only custom properties', () => {
    // A count, not a rule: it makes an accidental additional inline object visible
    // in a diff rather than silently accepted.
    let count = 0
    for (const file of collectSourceFiles(join(import.meta.dir, '..', 'src', 'web'))) {
      if (!file.endsWith('.tsx')) continue
      count += collectStyleObjects(readFileSync(file, 'utf8')).length
    }
    // This count scans `style={{` object literals only. There are currently 2
    // such occurrences, both in `right-sidebar.tsx:78,124`. The `<= 6` bound is
    // deliberate headroom, not a current count. Other custom-property-only
    // styles use the `style={expr}` form and are covered by the allowlist test
    // below.
    expect(count).toBeLessThanOrEqual(6)
  })

  /**
   * The `style={{` checks above only see object-literal forms. This test closes
   * the blind spot by enumerating EVERY `style={` in `src/web/** /*.tsx` (both
   * `style={{ ... }}` and `style={expr}`) and requiring each occurrence to be
   * either (a) a custom-properties-only object literal, or (b) an explicitly
   * allowlisted runtime exception with a documented reason.
   *
   * A future literal like `style={cond ? { height: '100%' } : undefined}` must
   * fail here unless it is added to the allowlist with justification.
   */
  it('every style={...} is custom-property-only or an allowlisted runtime exception', () => {
    const webRoot = join(import.meta.dir, '..', 'src', 'web')

    // Runtime exceptions: genuine values that cannot be expressed as static
    // CSS/custom properties alone. Each entry is keyed by "relative/path:line"
    // and carries a reason so the allowlist is auditable.
    const ALLOWED_RUNTIME_STYLES: Record<string, string> = {
      'src/web/features/visual-pages/diagram-block-card.tsx:124':
        'dnd-kit sortable transform/transition/zIndex plus runtime block width/height custom properties (definition at :110-116)',
      'src/web/features/tabs/tab-strip.tsx:164':
        'dnd-kit sortable transform/transition/zIndex (definition at :147-151)',
      'src/web/features/sidebar/page-tree-row.tsx:197':
        'react-arborist virtualized row positioning (attrs.style) merged with Phase 2 guardrail #1 minWidth: 0 / width: 100% / overflow: hidden',
      'src/web/features/sidebar/tree-context-menu.tsx:502':
        'context-menu anchor positioned at runtime pointer coordinates (definition at :181-187)',
      'src/web/features/file-note/document-viewer.tsx:828':
        'office-engine useThemeRoot host style for the floating ZoomBar: carries only --de-* custom properties from fileNoteEngineTheme (themeStyle output), no layout or paint literals (definition at :655-659)',
      'src/web/features/file-note/document-viewer.tsx:838':
        'office-engine useThemeRoot host style for the SheetTabs strip: carries only --de-* custom properties from fileNoteEngineTheme (themeStyle output), no layout or paint literals (definition at :655-659)',
      'src/web/features/file-note/file-note-workspace.tsx:773':
        'office-engine themeStyle host style for the ADR-053 ebar slot in the shared toolbar row: carries only --de-* custom properties from fileNoteEngineTheme (memoized themeStyle output), no layout or paint literals'
    }

    /** Every `style={...}` JSX expression, brace-matched from the outer `{`. */
    function collectAllStyleExpressions(source: string): Array<{ expr: string; index: number }> {
      const found: Array<{ expr: string; index: number }> = []
      for (const match of source.matchAll(/style=\{/g)) {
        let depth = 0
        let i = match.index + 'style='.length
        for (; i < source.length; i += 1) {
          if (source[i] === '{') depth += 1
          else if (source[i] === '}') {
            depth -= 1
            if (depth === 0) {
              found.push({ expr: source.slice(match.index, i + 1), index: match.index })
              break
            }
          }
        }
      }
      return found
    }

    /**
     * True when the expression is a `style={{ ... }}` object literal whose
     * every top-level key is a CSS custom property (`--*`). Allows a trailing
     * TypeScript type assertion (`as CSSVars`, `as React.CSSProperties`, etc.).
     */
    function isCustomPropertyOnlyObjectLiteral(expr: string): boolean {
      // Strip outer `style={` ... `}`.
      if (!expr.startsWith('style={') || !expr.endsWith('}')) return false
      let inner = expr.slice('style={'.length, -1).trim()
      // Strip trailing type assertion.
      inner = inner.replace(/\s+as\s+[A-Za-z][\w.]*(?:<[^>]*>)?$/, '').trim()
      // Must be an object literal.
      if (!inner.startsWith('{') || !inner.endsWith('}')) return false
      const keys = [...inner.matchAll(/(?:^|[{,])\s*'?((?:--)?[A-Za-z][\w-]*)'?\s*:/g)].map(
        (m) => m[1]
      )
      return keys.length > 0 && keys.every((k) => k.startsWith('--'))
    }

    const offenders: string[] = []
    for (const file of collectSourceFiles(webRoot)) {
      if (!file.endsWith('.tsx')) continue
      const contents = readFileSync(file, 'utf8')
      const rel = file.replace(/\\/g, '/').replace(/^.*\/src\/web\//, 'src/web/')
      for (const { expr, index } of collectAllStyleExpressions(contents)) {
        const line = contents.slice(0, index).split('\n').length
        const key = `${rel}:${line}`
        if (isCustomPropertyOnlyObjectLiteral(expr)) continue
        if (ALLOWED_RUNTIME_STYLES[key]) continue
        offenders.push(
          `${key} — not custom-property-only and not allowlisted: ${expr.replace(/\s+/g, ' ').slice(0, 120)}`
        )
      }
    }

    expect(offenders).toEqual([])
  })
})
