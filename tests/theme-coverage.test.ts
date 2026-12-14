import { describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { DEFAULT_THEME, mergeMantineTheme } from '@mantine/core'
import { THEME_TOKENS } from '@p10node/office-engine'
import { buildThemeBootstrap } from '../src/server/theme/bootstrap.js'
import { fileNoteEngineTheme } from '../src/web/features/file-note/file-note-engine-theme.js'
import { buildBlockNoteTheme } from '../src/web/features/rich-editor/blocknote-theme.js'
import { contrastRatioForColors } from '../src/web/theme/contrast.js'
import { buildPrePaintSurfaceVariables } from '../src/web/theme/css-variables.js'
import { parseThemeDefinition } from '../src/web/theme/theme-definition.js'
import { toAppTheme } from '../src/web/theme/theme-factory.js'
import {
  BUILTIN_DARK_TUPLE,
  BUILTIN_GRAY_TUPLE,
  BUILTIN_TEAL_TUPLE,
  BUILTIN_VIOLET_TUPLE,
  resolvePrimaryFilledHex,
  resolveThemeSurfaces
} from '../src/web/theme/tokens.js'
import catppuccinThemeJson from '../src/web/themes/catppuccin.json'
import classicIndigoThemeJson from '../src/web/themes/classic-indigo.json'
import defaultThemeJson from '../src/web/themes/default.json'
import monoZincThemeJson from '../src/web/themes/mono-zinc.json'
import warmStoneThemeJson from '../src/web/themes/warm-stone.json'
import { loadThemesFromDisk, THEMES_DIR } from './helpers/theme-files.js'

/**
 * Phase 2 coverage gate (ADR-054).
 *
 * The web resolver and the server pre-paint bootstrap both call
 * `buildPrePaintSurfaceVariables`, so asserting that function here covers both
 * paths. Also pins: built-in tuple parity (no-colors fallback), default vs
 * disabled distinctness, and canonical-only emission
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
    expect(themeIds).toEqual(['catppuccin', 'classic-indigo', 'default', 'mono-zinc', 'warm-stone'])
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

      it(`${id}/${scheme}: default vs disabled surfaces are distinct`, () => {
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

  it('hand-rolled teal tuple matches Mantine built-in teal (warm-stone accent)', () => {
    expect([...BUILTIN_TEAL_TUPLE] as string[]).toEqual([...DEFAULT_THEME.colors.teal] as string[])
  })

  it('hand-rolled violet tuple matches Mantine built-in violet (catppuccin accent)', () => {
    expect([...BUILTIN_VIOLET_TUPLE] as string[]).toEqual([
      ...DEFAULT_THEME.colors.violet
    ] as string[])
    // Registration, not just the constant: the pre-paint resolver must find it.
    const input = { primaryColor: 'violet', primaryShade: { light: 7, dark: 4 } }
    expect(resolvePrimaryFilledHex(input, 'light')).toBe(DEFAULT_THEME.colors.violet[7])
    expect(resolvePrimaryFilledHex(input, 'dark')).toBe(DEFAULT_THEME.colors.violet[4])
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

  it('emits no editor bridge vars (Phase 4 BlockNote theme supersedes them)', () => {
    for (const id of themeIds) {
      const built = buildPrePaintSurfaceVariables(themes[id])
      expect(built.variables['--rtwiki-editor-text']).toBeUndefined()
      expect(built.variables['--rtwiki-editor-canvas']).toBeUndefined()
      const surfaces = resolveThemeSurfaces(themes[id])
      for (const scheme of ['light', 'dark'] as const) {
        expect(built[scheme]['--mantine-color-text']).toBe(surfaces[scheme].text)
        expect(built[scheme]['--mantine-color-body']).toBe(surfaces[scheme].canvas)
      }
    }
  })

  it('buildBlockNoteTheme resolves concrete editor colours from the Mantine theme', () => {
    // Production construction per theme: toAppTheme(json).mantine merged over
    // DEFAULT_THEME. Expected selected fills are the exact primaryShade hexes:
    // default blue[6]/blue[4], classic-indigo indigo[7]/cyan[6] (virtual
    // accent), warm-stone teal[9]/teal[5], mono-zinc zinc[8]/zinc[5].
    // (Mantine built-in teal[5] is #20c997; #0ca678 is teal[7].)
    const themeJsons = {
      default: defaultThemeJson,
      'classic-indigo': classicIndigoThemeJson,
      'warm-stone': warmStoneThemeJson,
      'mono-zinc': monoZincThemeJson,
      catppuccin: catppuccinThemeJson
    } as const
    const expectedSelected: Record<string, Record<Scheme, string>> = {
      default: { light: '#2563eb', dark: '#60a5fa' },
      'classic-indigo': { light: '#4263eb', dark: '#15aabf' },
      'warm-stone': { light: '#087f5b', dark: '#20c997' },
      'mono-zinc': { light: '#27272a', dark: '#71717a' },
      catppuccin: { light: '#7048e8', dark: '#9775fa' }
    }
    for (const id of themeIds) {
      const appTheme = toAppTheme(themeJsons[id as keyof typeof themeJsons])
      const theme = mergeMantineTheme(DEFAULT_THEME, appTheme.mantine)
      const pair = buildBlockNoteTheme(theme, id, appTheme.definition.canvas)
      const surfaces = resolveThemeSurfaces(themes[id])
      for (const scheme of ['light', 'dark'] as const) {
        expect(pair[scheme].colors?.editor?.text, `${id}/${scheme} editor text`).toBe(
          surfaces[scheme].text
        )
        expect(pair[scheme].colors?.editor?.background, `${id}/${scheme} editor background`).toBe(
          surfaces[scheme].canvas
        )
        expect(pair[scheme].colors?.border, `${id}/${scheme} border`).toBe(surfaces[scheme].border)
        expect(
          pair[scheme].colors?.highlights?.red?.background,
          `${id}/${scheme} red highlight`
        ).toBeDefined()
        const blue = pair[scheme].colors?.highlights?.blue
        expect(blue?.text, `${id}/${scheme} blue highlight text`).toBeDefined()
        expect(blue?.text, `${id}/${scheme} blue highlight text is concrete hex`).toMatch(
          /^#[0-9a-fA-F]{6}$/
        )
        expect(blue?.background, `${id}/${scheme} blue highlight bg is concrete hex`).toMatch(
          /^#[0-9a-fA-F]{6}$/
        )
        // Visible: highlight must differ from the editor canvas/text it sits on.
        expect(blue?.background, `${id}/${scheme} blue highlight bg != canvas`).not.toBe(
          pair[scheme].colors?.editor?.background
        )
        expect(blue?.text, `${id}/${scheme} blue highlight text != editor text`).not.toBe(
          pair[scheme].colors?.editor?.text
        )
        expect(
          pair[scheme].colors?.selected?.background,
          `${id}/${scheme} selected.background`
        ).toBe(expectedSelected[id]?.[scheme])
      }
      expect(pair.light.borderRadius, `${id} light borderRadius`).toBe(6)
      expect(pair.dark.borderRadius, `${id} dark borderRadius`).toBe(6)
      expect(pair.light.fontFamily, `${id} fontFamily`).toBe(theme.fontFamily)
      // Concrete values only: BlockNote applies them on `.bn-mantine`, whose
      // scope redefines `--mantine-color-*`, so var references would break.
      // This is the classic-indigo virtual-accent regression guard.
      expect(JSON.stringify(pair), `${id} pair has no var(--mantine refs`).not.toContain(
        'var(--mantine'
      )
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
      themeId: 'pastel-dreams',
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

/**
 * Phase 4: the office-engine token partition. Exactly the 60 planned
 * chrome/surface/border/accent/input/grid/src-chrome tokens are mapped to
 * Mantine/RTWiki vars; the other 54 stay engine-owned under `theme.mode`.
 * Pinned against the runtime `THEME_TOKENS` export so an engine upgrade
 * that adds or renames a token fails here instead of silently drifting.
 */
const EXPECTED_MAPPED_TOKENS = [
  'bg',
  'skeleton',
  'chrome',
  'ebar',
  'head',
  'grid',
  'src-bg',
  'src-gutter',
  'pop',
  'toast-bg',
  'tip-bg',
  'backdrop',
  'shadow',
  'pop-shadow',
  'shadow-sm',
  'shadow-md',
  'shadow-lg',
  'border',
  'sep',
  'tb-sep',
  'input-border',
  'swatch-border',
  'head-border',
  'corner-border',
  'input-bg',
  'disabled',
  'text',
  'ink',
  'ink-strong',
  'toast-ink',
  'tip-ink',
  'head-ink',
  'tab-ink',
  'muted',
  'ink-soft',
  'hover',
  'tab-hover',
  'hover-solid',
  'hover-soft',
  'accent',
  'freeze',
  'on',
  'accent-hover',
  'accent-ink',
  'on-ink',
  'on-ink-strong',
  'accent-soft',
  'tab-on',
  'src-sel',
  'danger',
  'danger-border',
  'ok',
  'font',
  'src-font',
  'font-mono',
  'font-size',
  'radius-sm',
  'radius',
  'radius-lg',
  'radius-xl'
] as const

function camelToKebab(key: string): string {
  return key.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase()
}

describe('Phase 4: office-engine token partition', () => {
  it('maps exactly the 60 planned tokens, leaving 54 engine-owned (114 total)', () => {
    const tokens = fileNoteEngineTheme('light').tokens ?? {}
    const mapped = Object.keys(tokens).map(camelToKebab)
    expect([...mapped].sort()).toEqual([...EXPECTED_MAPPED_TOKENS].sort())
    const mappedSet = new Set(mapped)
    expect(mappedSet.size).toBe(60)
    const owned = THEME_TOKENS.filter((token) => !mappedSet.has(token))
    expect(owned).toHaveLength(54)
    expect(mapped.length + owned.length).toBe(THEME_TOKENS.length)
    expect(THEME_TOKENS.length).toBe(114)
    for (const token of THEME_TOKENS) {
      expect(
        mappedSet.has(token) !== owned.includes(token),
        `${token} in exactly one partition`
      ).toBe(true)
    }
  })

  it('every mapped target variable is emitted by the builder, Mantine defaults, or customization.css', () => {
    const built = buildPrePaintSurfaceVariables(themes.default)
    const builderVars = new Set([
      ...Object.keys(built.variables),
      ...Object.keys(built.light),
      ...Object.keys(built.dark)
    ])
    const mantineCss = readFileSync(
      resolve(import.meta.dir, '../node_modules/@mantine/core/styles.css'),
      'utf8'
    )
    const customizationCss = readFileSync(
      resolve(import.meta.dir, '../src/web/theme/customization.css'),
      'utf8'
    )
    const tokens = fileNoteEngineTheme('light').tokens ?? {}
    for (const [key, value] of Object.entries(tokens)) {
      for (const match of value.matchAll(/var\((--[\w-]+)\)/g)) {
        const name = match[1]
        const emitted =
          builderVars.has(name) ||
          mantineCss.includes(`${name}:`) ||
          customizationCss.includes(`${name}:`)
        expect(emitted, `${key} -> ${name} is emitted`).toBe(true)
      }
    }
  })
})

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
