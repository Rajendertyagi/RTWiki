import { describe, expect, it } from 'bun:test'
import { BASE_THEME_OVERRIDES } from '../src/web/theme/mantine-base.js'
import { parseThemeDefinition } from '../src/web/theme/theme-definition.js'
import { loadThemesFromDisk } from './helpers/theme-files.js'

const themesFromDisk = loadThemesFromDisk()
const getTheme = (id: string) => themesFromDisk[id]

import defaultThemeJson from '../src/web/themes/default.json'

/**
 * Compact schemaVersion:1 gate (ADR-054 decision 8). The default theme JSON
 * must parse to the Studio Blue palettes and reproduce the fixed geometry.
 */
const parsed = parseThemeDefinition(defaultThemeJson)

describe('default theme JSON', () => {
  it('declares the expected identity', () => {
    expect(parsed.id).toBe('default')
    expect(parsed.name).toBe('Studio Blue')
    expect(parsed.primaryColor).toBe('blue')
    expect(parsed.primaryShade).toEqual({ light: 6, dark: 4 })
  })

  it('carries the Phase 0 approved tuples verbatim', () => {
    expect(parsed.colors?.gray).toEqual([
      '#f8fafc',
      '#f1f5f9',
      '#e2e8f0',
      '#cbd5e1',
      '#94a3b8',
      '#64748b',
      '#475569',
      '#334155',
      '#1e293b',
      '#0f172a'
    ])
    expect(parsed.colors?.dark).toEqual([
      '#f1f5f9',
      '#e2e8f0',
      '#cbd5e1',
      '#94a3b8',
      '#64748b',
      '#475569',
      '#334155',
      '#1e293b',
      '#0f172a',
      '#020617'
    ])
    expect(parsed.colors?.blue).toEqual([
      '#eff6ff',
      '#dbeafe',
      '#bfdbfe',
      '#93c5fd',
      '#60a5fa',
      '#3b82f6',
      '#2563eb',
      '#1d4ed8',
      '#1e40af',
      '#1e3a8a'
    ])
  })

  it('reproduces the colour-only Mantine theme data exactly', () => {
    const mantine = getTheme('default').mantine as unknown as {
      primaryColor: string
      primaryShade: { light: number; dark: number }
      colors: Record<string, string[]>
    }
    expect(parsed.primaryColor).toBe(mantine.primaryColor)
    expect(parsed.primaryShade as unknown).toEqual(mantine.primaryShade)
    expect(parsed.colors?.blue as unknown).toEqual(mantine.colors.blue)
  })

  it('supplies the fixed non-colour Mantine values unchanged', () => {
    const mantine = getTheme('default').mantine as unknown as Record<string, unknown>
    expect(mantine.fontFamily).toBe(BASE_THEME_OVERRIDES.fontFamily)
    expect(mantine.fontFamilyMonospace).toBe(BASE_THEME_OVERRIDES.fontFamilyMonospace)
    expect(mantine.respectReducedMotion).toBe(BASE_THEME_OVERRIDES.respectReducedMotion)
    expect(mantine.defaultRadius).toBe(BASE_THEME_OVERRIDES.defaultRadius)
    expect(mantine.radius).toEqual(BASE_THEME_OVERRIDES.radius)
    expect(mantine.spacing).toEqual(BASE_THEME_OVERRIDES.spacing)
    expect(mantine.fontSizes).toEqual(BASE_THEME_OVERRIDES.fontSizes)
    expect(mantine.shadows).toEqual(BASE_THEME_OVERRIDES.shadows)
    expect(mantine.focusRing).toBe(BASE_THEME_OVERRIDES.focusRing)
    expect(mantine.fontWeights).toEqual(BASE_THEME_OVERRIDES.fontWeights)
    expect(mantine.autoContrast).toBe(BASE_THEME_OVERRIDES.autoContrast)
    expect(mantine.luminanceThreshold).toBe(BASE_THEME_OVERRIDES.luminanceThreshold)
    expect(mantine.cursorType).toBe(BASE_THEME_OVERRIDES.cursorType)
  })
})

describe('theme definition validation', () => {
  it('rejects a palette that is not 10 shades', () => {
    const broken = structuredClone(defaultThemeJson) as {
      colors: { gray: string[] }
    }
    broken.colors.gray = broken.colors.gray.slice(0, 9)
    expect(() => parseThemeDefinition(broken)).toThrow()
  })

  it('rejects an invalid theme id', () => {
    const broken = structuredClone(defaultThemeJson) as { id: string }
    broken.id = 'Bad Id'
    expect(() => parseThemeDefinition(broken)).toThrow()
  })

  it('rejects a non-hex colour', () => {
    const broken = structuredClone(defaultThemeJson) as {
      colors: { gray: string[] }
    }
    broken.colors.gray[0] = 'red'
    expect(() => parseThemeDefinition(broken)).toThrow()
  })

  it('rejects the retired DTCG shape', () => {
    expect(() => parseThemeDefinition({ id: 'x', version: 1, tokens: {} })).toThrow()
  })

  it('accepts an optional canvas override and rejects non-hex canvas values', () => {
    const parsed = parseThemeDefinition({
      schemaVersion: 1,
      id: 'catppuccin',
      name: 'Catppuccin',
      primaryColor: 'violet',
      canvas: { light: '#eff1f5' }
    })
    expect(parsed.canvas).toEqual({ light: '#eff1f5' })
    expect(() =>
      parseThemeDefinition({
        schemaVersion: 1,
        id: 'catppuccin',
        name: 'Catppuccin',
        primaryColor: 'violet',
        canvas: { light: 'white' }
      })
    ).toThrow()
  })

  it('accepts a minimal no-colors theme with an accent', () => {
    const minimal = parseThemeDefinition({
      schemaVersion: 1,
      id: 'classic-indigo',
      name: 'Classic Indigo',
      primaryColor: 'accent',
      primaryShade: { light: 7, dark: 6 },
      accent: { light: 'indigo', dark: 'cyan' }
    })
    expect(minimal.colors).toBeUndefined()
    expect(minimal.accent).toEqual({ light: 'indigo', dark: 'cyan' })
  })
})
