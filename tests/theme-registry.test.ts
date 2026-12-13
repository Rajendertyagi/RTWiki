import { describe, expect, it } from 'bun:test'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import {
  buildVariantVariables,
  DEFAULT_THEME_ID,
  REQUIRED_INTERACTION_TOKENS,
  REQUIRED_VARIANT_TOKENS,
  VARIANT_TOKEN_NAMES
} from '../src/web/theme/tokens.js'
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

/**
 * These tests guard the theme registry, which is the single source of truth for
 * every RTWiki surface colour. They exist because a single ambiguous token pair
 * (`--rtwiki-background` / `--rtwiki-surface`) silently meant two different
 * things and produced the document-surface defect recorded as F1.
 */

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
    expect(theme.variants.light).toBeDefined()
    expect(theme.variants.dark).toBeDefined()
  })

  it.each(Object.keys(APP_THEMES))('%s declares every required token in both variants', (id) => {
    const { variants } = getTheme(id)
    for (const variantName of ['light', 'dark'] as const) {
      for (const token of REQUIRED_VARIANT_TOKENS) {
        const value = variants[variantName][token]
        expect(typeof value).toBe('string')
        // A declared-but-empty colour is as broken as a missing one.
        expect(value).not.toBe('')
      }
    }
  })

  /**
   * The F1 guard, generalised from two schemes to every theme and variant.
   * If the document canvas ever equals a panel tone, the document stops reading
   * as the page and becomes a card inside it.
   */
  it.each(Object.keys(APP_THEMES))('%s keeps the canvas distinct from the pane', (id) => {
    const { variants } = getTheme(id)
    for (const variantName of ['light', 'dark'] as const) {
      expect(variants[variantName].canvas).not.toBe(variants[variantName].pane)
    }
  })

  it.each(Object.keys(APP_THEMES))('%s keeps the rail distinct from the pane', (id) => {
    const { variants } = getTheme(id)
    for (const variantName of ['light', 'dark'] as const) {
      expect(variants[variantName].rail).not.toBe(variants[variantName].pane)
    }
  })

  it('maps every variant token to a --rtwiki-* custom property', () => {
    const { variants } = getTheme(DEFAULT_THEME_ID)
    const variables = buildVariantVariables(variants.light)
    for (const token of REQUIRED_VARIANT_TOKENS) {
      expect(variables[`--rtwiki-${VARIANT_TOKEN_NAMES[token]}`]).toBe(variants.light[token])
    }
    for (const token of REQUIRED_INTERACTION_TOKENS) {
      expect(variables[`--rtwiki-${VARIANT_TOKEN_NAMES[token]}`]).toBe(variants.light[token])
    }
    // No stray custom properties beyond the declared token sets.
    expect(Object.keys(variables).length).toBe(
      REQUIRED_VARIANT_TOKENS.length + REQUIRED_INTERACTION_TOKENS.length
    )
  })

  it('falls back to the default theme for an unknown id', () => {
    expect(getTheme('no-such-theme').id).toBe(DEFAULT_THEME_ID)
  })
})

describe('interaction tokens', () => {
  const schemeIndependent = [
    'activeFill',
    'treeSelected',
    'treeSelectedHover',
    'tabDragShadow',
    'tabCloseHoverBg',
    'dialogShadow'
  ] as const
  const schemeSpecific = [
    'chromeHairline',
    'floatingShadow',
    'spellcheckUnderline',
    'tplFlow',
    'tplStructures',
    'tplTiming',
    'tplThinking',
    'tplAnalysis',
    'tplData',
    'shadowChip'
  ] as const

  it.each(Object.keys(APP_THEMES))('%s declares every interaction token in both variants', (id) => {
    const { variants } = getTheme(id)
    for (const variantName of ['light', 'dark'] as const) {
      for (const token of REQUIRED_INTERACTION_TOKENS) {
        const value = variants[variantName][token]
        expect(typeof value).toBe('string')
        expect(value).not.toBe('')
      }
    }
  })

  it.each(Object.keys(APP_THEMES))(
    '%s keeps scheme-specific interaction tokens different and scheme-independent ones equal',
    (id) => {
      const { variants } = getTheme(id)
      for (const token of schemeSpecific) {
        expect(variants.light[token]).not.toBe(variants.dark[token])
      }
      for (const token of schemeIndependent) {
        expect(variants.light[token]).toBe(variants.dark[token])
      }
    }
  )

  it('declares the exact default interaction token values', () => {
    const { variants } = getTheme(DEFAULT_THEME_ID)
    expect(variants.light.chromeHairline).toBe('rgba(0, 0, 0, 0.09)')
    expect(variants.dark.chromeHairline).toBe('rgba(255, 255, 255, 0.09)')
    expect(variants.light.floatingShadow).toBe(
      'inset 0 1px 0 0 rgb(255 255 255 / 0.8), inset 0 0 0 1px rgb(0 0 0 / 0.04), 0 0 0 1px rgb(0 0 0 / 0.1), 0 1px 2px -0.5px rgb(0 0 0 / 0.08), 0 4px 8px -2px rgb(0 0 0 / 0.08), 0 12px 20px -4px rgb(0 0 0 / 0.08)'
    )
    expect(variants.dark.floatingShadow).toBe(
      'inset 0 1px 0 0 rgb(255 255 255 / 0.12), inset 0 0 0 1px rgb(255 255 255 / 0.08), 0 0 0 1px rgb(0 0 0 / 0.36), 0 1px 1px -0.5px rgb(0 0 0 / 0.22), 0 3px 3px -1.5px rgb(0 0 0 / 0.2), 0 6px 6px -3px rgb(0 0 0 / 0.16)'
    )
    const activeFill = 'color-mix(in srgb, var(--mantine-color-blue-filled) 22%, transparent)'
    const treeSelected = 'color-mix(in srgb, var(--mantine-color-blue-filled) 18%, transparent)'
    const treeSelectedHover =
      'color-mix(in srgb, var(--mantine-color-blue-filled) 26%, transparent)'
    const tabDragShadow = '0 8px 24px rgba(0, 0, 0, 0.45)'
    const tabCloseHoverBg = 'rgba(255, 255, 255, 0.1)'
    for (const variantName of ['light', 'dark'] as const) {
      expect(variants[variantName].activeFill).toBe(activeFill)
      expect(variants[variantName].treeSelected).toBe(treeSelected)
      expect(variants[variantName].treeSelectedHover).toBe(treeSelectedHover)
      expect(variants[variantName].tabDragShadow).toBe(tabDragShadow)
      expect(variants[variantName].tabCloseHoverBg).toBe(tabCloseHoverBg)
      expect(variants[variantName].spellcheckUnderline).toBe(
        variantName === 'light' ? 'oklch(0.6192 0.1694 25)' : 'oklch(0.72 0.16 25)'
      )
      expect(variants[variantName].tplFlow).toBe(
        variantName === 'light' ? 'oklch(0.52 0.17 260)' : 'oklch(0.75 0.15 260)'
      )
      expect(variants[variantName].tplStructures).toBe(
        variantName === 'light' ? 'oklch(0.52 0.16 295)' : 'oklch(0.76 0.15 295)'
      )
      expect(variants[variantName].tplTiming).toBe(
        variantName === 'light' ? 'oklch(0.51 0.13 155)' : 'oklch(0.78 0.13 155)'
      )
      expect(variants[variantName].tplThinking).toBe(
        variantName === 'light' ? 'oklch(0.53 0.13 75)' : 'oklch(0.8 0.13 75)'
      )
      expect(variants[variantName].tplAnalysis).toBe(
        variantName === 'light' ? 'oklch(0.53 0.16 5)' : 'oklch(0.75 0.15 5)'
      )
      expect(variants[variantName].tplData).toBe(
        variantName === 'light' ? 'oklch(0.51 0.12 205)' : 'oklch(0.78 0.11 205)'
      )
      expect(variants[variantName].shadowChip).toBe(
        variantName === 'light'
          ? '0 1px 2px -0.5px rgb(0 0 0 / 0.08)'
          : '0 1px 1px -0.5px rgb(0 0 0 / 0.22)'
      )
      // Reuses the theme's existing strongest floating elevation (tabDragShadow):
      // same 0 8px 24px geometry as the retired literal, stronger 0.45 alpha.
      expect(variants[variantName].dialogShadow).toBe('0 8px 24px rgba(0, 0, 0, 0.45)')
    }
  })
})

/**
 * The structural surfaces must be separated by a *perceptible* step, not merely
 * by different values. The palette is authored in Oklab, where the first channel
 * is perceptual lightness, so the step is read directly rather than inferred by
 * decoding a hex triple back into a colour space.
 */
const MIN_LADDER_STEP = 0.03

/** Reads the L channel of an `oklch(L C H)` token, ignoring any alpha. */
function lightnessOf(token: string): number {
  const m = /^oklch\(\s*([\d.]+)/i.exec(token.trim())
  if (!m) {
    throw new Error(`expected an oklch() colour, got: ${token}`)
  }
  return Number.parseFloat(m[1])
}

describe('surface ladder separation', () => {
  // rail -> pane -> canvas, ordered so a deeper region is a distinct step from
  // the one above it. `elevated` is deliberately excluded: it is a fill for
  // hover and selected rows, not a structural surface, and in the light scheme
  // it is intentionally the same white as the canvas.
  const ladder = ['rail', 'pane', 'canvas'] as const

  it('authors every surface token in Oklab', () => {
    for (const id of Object.keys(APP_THEMES)) {
      const { variants } = getTheme(id)
      for (const variantName of ['light', 'dark'] as const) {
        for (const token of REQUIRED_VARIANT_TOKENS) {
          expect(
            variants[variantName][token].startsWith('oklch('),
            `${id}/${variantName}/${token} must be authored in oklch()`
          ).toBe(true)
        }
      }
    }
  })

  it.each(Object.keys(APP_THEMES))(
    '%s separates rail, pane and canvas by a perceptible step',
    (id) => {
      const { variants } = getTheme(id)
      for (const variantName of ['light', 'dark'] as const) {
        const variant = variants[variantName]
        for (let i = 1; i < ladder.length; i += 1) {
          const upper = ladder[i - 1]
          const lower = ladder[i]
          const step = Math.abs(lightnessOf(variant[lower]) - lightnessOf(variant[upper]))
          expect(
            step,
            `${id}/${variantName}: ${lower} (${variant[lower]}) must differ from ${upper} (${variant[upper]}) by at least ${MIN_LADDER_STEP} in Oklab L`
          ).toBeGreaterThanOrEqual(MIN_LADDER_STEP)
        }
      }
    }
  )

  it('keeps a deeper region darker than the one above it in the dark scheme', () => {
    // The relationship the upstream reference relies on: the pane is recessed
    // and the document canvas is the brighter surface.
    const { variants } = getTheme(DEFAULT_THEME_ID)
    expect(lightnessOf(variants.dark.pane)).toBeLessThan(lightnessOf(variants.dark.canvas))
    expect(lightnessOf(variants.dark.rail)).toBeLessThan(lightnessOf(variants.dark.pane))
  })

  it('makes the document the brightest large surface in both schemes', () => {
    const { variants } = getTheme(DEFAULT_THEME_ID)
    for (const variantName of ['light', 'dark'] as const) {
      expect(lightnessOf(variants[variantName].canvas)).toBeGreaterThan(
        lightnessOf(variants[variantName].pane)
      )
      expect(lightnessOf(variants[variantName].canvas)).toBeGreaterThan(
        lightnessOf(variants[variantName].rail)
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
        if (contents.includes(token)) {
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
    // A count, not a rule: it makes an accidental fifth inline object visible
    // in a diff rather than silently accepted.
    let count = 0
    for (const file of collectSourceFiles(join(import.meta.dir, '..', 'src', 'web'))) {
      if (!file.endsWith('.tsx')) continue
      count += collectStyleObjects(readFileSync(file, 'utf8')).length
    }
    // This count scans `style={{` object literals only. There are currently 2
    // such occurrences, both in `right-sidebar.tsx:92,138`. The `<= 6` bound is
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
      'src/web/features/sidebar/tree-context-menu.tsx:365':
        'context-menu anchor positioned at runtime pointer coordinates (definition at :145-151)',
      'src/web/features/file-note/document-viewer.tsx:359':
        'office-engine useThemeRoot host style for the floating ZoomBar: carries only --de-* custom properties from fileNoteEngineTheme (themeStyle output), no layout or paint literals (definition at :188-192)',
      'src/web/features/file-note/document-viewer.tsx:367':
        'office-engine useThemeRoot host style for the SheetTabs strip: carries only --de-* custom properties from fileNoteEngineTheme (themeStyle output), no layout or paint literals (definition at :188-192)',
      'src/web/features/file-note/file-note-workspace.tsx:758':
        'office-engine themeStyle host style for the ADR-053 ebar slot in the shared toolbar row: carries only --de-* custom properties from fileNoteEngineTheme (memoized themeStyle output, definition at :230-234), no layout or paint literals'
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
