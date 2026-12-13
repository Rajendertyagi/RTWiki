import { describe, expect, it } from 'bun:test'
import { DEFAULT_THEME } from '@mantine/core'
import { buildThemeBootstrap } from '../src/server/theme/bootstrap.js'
import { contrastRatioForColors } from '../src/web/theme/contrast.js'
import { buildPrePaintSurfaceVariables } from '../src/web/theme/css-variables.js'
import { parseThemeDefinition } from '../src/web/theme/theme-definition.js'
import {
  BUILTIN_DARK_TUPLE,
  BUILTIN_GRAY_TUPLE,
  resolvePrimaryFilledHex,
  resolveThemeSurfaces
} from '../src/web/theme/tokens.js'
import defaultThemeJson from '../src/web/themes/default.json'
import { loadThemesFromDisk, THEMES_DIR } from './helpers/theme-files.js'

/**
 * Phase 2 coverage gate (ADR-054).
 *
 * The web resolver and the server pre-paint bootstrap both call
 * `buildPrePaintSurfaceVariables`, so asserting that function here covers both
 * paths. Also pins: built-in tuple parity (no-colors fallback), default vs
 * disabled distinctness (W-006 build half), and canonical-only emission
 * (Phase 3 retired the legacy `--rtwiki-*` surface aliases).
 */
const themes = loadThemesFromDisk()
const themeIds = Object.keys(themes).sort()

/** Canonical vars emitted since the Phase 3 legacy-alias sweep. */
const CANONICAL_KEYS = [
  '--mantine-color-text',
  '--mantine-color-body',
  '--mantine-color-default-border',
  '--mantine-color-dimmed',
  '--mantine-color-placeholder',
  '--mantine-color-default-hover',
  '--mantine-color-default-color',
  '--mantine-color-bright',
  '--mantine-color-disabled-color'
] as const

/** Legacy aliases retired in Phase 3; must never be emitted again. */
const LEGACY_ALIASES = [
  '--rtwiki-canvas',
  '--rtwiki-pane',
  '--rtwiki-chrome-surface',
  '--rtwiki-rail',
  '--rtwiki-elevated',
  '--rtwiki-border',
  '--rtwiki-chrome-border',
  '--rtwiki-text',
  '--rtwiki-text-muted',
  '--rtwiki-hover',
  '--rtwiki-selected'
] as const

type Scheme = 'light' | 'dark'

describe('Phase 2: pre-paint surface variables', () => {
  it('covers the expected theme set', () => {
    expect(themeIds).toEqual(['default'])
  })

  for (const id of themeIds) {
    for (const scheme of ['light', 'dark'] as const) {
      it(`${id}/${scheme}: canonical overrides present, legacy aliases absent`, () => {
        const map = buildPrePaintSurfaceVariables(themes[id])[scheme]
        for (const key of CANONICAL_KEYS) {
          expect(map[key], `${key} is present`).toBeDefined()
        }
        for (const legacy of LEGACY_ALIASES) {
          expect(map[legacy], `${legacy} must not be emitted`).toBeUndefined()
        }
        expect(map['--mantine-color-anchor']).toBe(map['--mantine-primary-color-filled'])
        expect(map['--mantine-primary-color-filled']).toMatch(/^#[0-9a-fA-F]{6}$/)
      })

      it(`${id}/${scheme}: default vs disabled surfaces are distinct (W-006 build half)`, () => {
        const map = buildPrePaintSurfaceVariables(themes[id])[scheme]
        expect(map['--mantine-color-default']).toBeDefined()
        expect(map['--mantine-color-disabled']).toBeDefined()
        expect(map['--mantine-color-disabled-border']).toBeDefined()
        expect(map['--mantine-color-default']).not.toBe(map['--mantine-color-disabled'])
      })

      it(`${id}/${scheme}: surface ladder tokens are emitted`, () => {
        const map = buildPrePaintSurfaceVariables(themes[id])[scheme]
        for (const key of [
          '--rtwiki-surface-chrome',
          '--rtwiki-surface-rail',
          '--rtwiki-surface-floating',
          '--rtwiki-surface-selected'
        ]) {
          expect(map[key], `${key} is present`).toBeDefined()
        }
        expect(map['--rtwiki-surface-selected']).toContain('color-mix')
        expect(map['--rtwiki-surface-selected']).toContain('var(--mantine-primary-color-filled)')
        expect(map['--mantine-color-default-hover']).toContain('color-mix')
        expect(map['--mantine-color-default-hover']).toContain('var(--mantine-color-text)')
      })
    }
  }

  it('is deterministic for identical inputs', () => {
    for (const id of themeIds) {
      expect(buildPrePaintSurfaceVariables(themes[id])).toEqual(
        buildPrePaintSurfaceVariables(themes[id])
      )
    }
  })

  it('produces the same maps from the JSON the bootstrap parses', () => {
    const parsed = parseThemeDefinition(defaultThemeJson)
    const fromBootstrap = buildPrePaintSurfaceVariables({ ...parsed, id: parsed.id })
    const fromResolver = buildPrePaintSurfaceVariables(themes.default)
    expect(fromBootstrap).toEqual(fromResolver)
  })

  it('emits no retired glass/contrast variables', () => {
    const css = buildPrePaintSurfaceVariables(themes.default)
    for (const scheme of ['light', 'dark'] as const) {
      expect(css[scheme]['--rtwiki-floating-bg']).toBeUndefined()
      expect(css[scheme]['--rtwiki-glass-blur']).toBeUndefined()
    }
    expect(css.variables['--rtwiki-contrast']).toBeUndefined()
    expect(css.variables['--rtwiki-glass-opacity']).toBeUndefined()
  })
})

describe('Phase 2: built-in tuple parity (no-colors fallback)', () => {
  it('hand-rolled gray/dark tuples match Mantine DEFAULT_THEME', () => {
    expect([...BUILTIN_GRAY_TUPLE] as string[]).toEqual([...DEFAULT_THEME.colors.gray] as string[])
    expect([...BUILTIN_DARK_TUPLE] as string[]).toEqual([...DEFAULT_THEME.colors.dark] as string[])
  })

  it('no-colors themes resolve surfaces from the built-in tuples', () => {
    const surfaces = resolveThemeSurfaces({})
    expect(surfaces.light.chrome).toBe(BUILTIN_GRAY_TUPLE[1])
    expect(surfaces.light.text).toBe(BUILTIN_GRAY_TUPLE[9])
    expect(surfaces.dark.canvas).toBe(BUILTIN_DARK_TUPLE[7])
    expect(surfaces.dark.text).toBe(BUILTIN_DARK_TUPLE[0])
  })

  it('accent primary fill resolves through the accent tuple per scheme', () => {
    const input = {
      primaryColor: 'accent',
      primaryShade: { light: 7, dark: 6 },
      accent: { light: 'indigo', dark: 'cyan' }
    }
    expect(resolvePrimaryFilledHex(input, 'light')).toBe(DEFAULT_THEME.colors.indigo[7])
    expect(resolvePrimaryFilledHex(input, 'dark')).toBe(DEFAULT_THEME.colors.cyan[6])
  })
})

describe('Phase 3: legacy alias retirement', () => {
  it('emits canonical surface vars only, in both schemes', () => {
    for (const id of themeIds) {
      const built = buildPrePaintSurfaceVariables(themes[id])
      for (const scheme of ['light', 'dark'] as const) {
        const map = built[scheme]
        expect(map['--mantine-color-body'], `${id}/${scheme} body`).toBeDefined()
        expect(map['--rtwiki-surface-chrome'], `${id}/${scheme} chrome`).toBeDefined()
        expect(map['--rtwiki-surface-rail'], `${id}/${scheme} rail`).toBeDefined()
        expect(map['--rtwiki-surface-floating'], `${id}/${scheme} floating`).toBeDefined()
        expect(map['--mantine-color-default-border'], `${id}/${scheme} border`).toBeDefined()
        for (const legacy of LEGACY_ALIASES) {
          expect(map[legacy], `${id}/${scheme} ${legacy} retired`).toBeUndefined()
        }
      }
    }
  })

  it('emits editor bridge vars referencing the canonical text/body vars', () => {
    for (const id of themeIds) {
      const built = buildPrePaintSurfaceVariables(themes[id])
      expect(built.variables['--rtwiki-editor-text']).toBe('var(--mantine-color-text)')
      expect(built.variables['--rtwiki-editor-canvas']).toBe('var(--mantine-color-body)')
      const surfaces = resolveThemeSurfaces(themes[id])
      for (const scheme of ['light', 'dark'] as const) {
        expect(built[scheme]['--mantine-color-text']).toBe(surfaces[scheme].text)
        expect(built[scheme]['--mantine-color-body']).toBe(surfaces[scheme].canvas)
      }
    }
  })
})

describe('Phase 2: bootstrap', () => {
  it('emits both scheme blocks with no adjustment datasets', () => {
    const warnings: string[] = []
    const result = buildThemeBootstrap({
      themesDir: THEMES_DIR,
      themeId: 'default',
      colorScheme: 'light',
      warn: (message) => warnings.push(message)
    })
    expect(warnings).toHaveLength(0)
    expect(result.themeId).toBe('default')
    expect(result.style).toContain('--mantine-color-body:')
    expect(result.style).toContain('--rtwiki-surface-floating:')
    expect(result.script).not.toContain('rtwikiContrast')
    expect(result.script).not.toContain('rtwikiGlassOpacity')
  })

  it('falls back to default for a retired theme id', () => {
    const warnings: string[] = []
    const result = buildThemeBootstrap({
      themesDir: THEMES_DIR,
      themeId: 'catppuccin',
      colorScheme: 'light',
      warn: (message) => warnings.push(message)
    })
    expect(result.themeId).toBe('default')
    expect(warnings.length).toBeGreaterThan(0)
  })
})

/**
 * Decision 1: status colours must stay readable on every theme surface.
 * Semantic mapping: error -> red, success/info -> teal, warning -> orange.
 * Shade index is scheme-specific: 9 (darkest) on light surfaces, 5 on dark.
 */
const STATUS_COLOR_NAMES = ['red', 'teal', 'orange'] as const
const STATUS_SHADE: Record<Scheme, number> = { light: 9, dark: 5 }
const WCAG_UI_MIN = 3.0
// Status colours render on the canvas and floating surfaces (alerts/toasts),
// not on the recessed rail/chrome bands.
const SURFACES = ['canvas', 'floating'] as const

describe('Decision 1: status colour readability', () => {
  for (const id of themeIds) {
    for (const scheme of ['light', 'dark'] as const) {
      it(`${id}/${scheme}: red/teal/orange pass WCAG UI contrast on all surfaces`, () => {
        const resolved = resolveThemeSurfaces(themes[id])[scheme]
        for (const name of STATUS_COLOR_NAMES) {
          const hex = DEFAULT_THEME.colors[name][STATUS_SHADE[scheme]]
          for (const surface of SURFACES) {
            const ratio = contrastRatioForColors(hex, resolved[surface])
            expect(
              ratio,
              `${name} ${hex} on ${surface} = ${ratio.toFixed(2)}:1 (needs ${WCAG_UI_MIN}:1)`
            ).toBeGreaterThanOrEqual(WCAG_UI_MIN)
          }
        }
      })
    }
  }
})
