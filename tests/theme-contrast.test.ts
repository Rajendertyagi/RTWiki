import { describe, expect, it } from 'bun:test'

import { contrastRatioForColors, oklchLightnessOf } from '../src/web/theme/contrast.js'
import { READABILITY_FLOOR, TEXT_CONTRAST_MIN } from '../src/web/theme/contrast-rules.js'
import { resolveThemeSurfaces } from '../src/web/theme/tokens.js'
import { loadThemesFromDisk } from './helpers/theme-files.js'

/**
 * WCAG AA contrast gate over the resolved surface ladder (ADR-054).
 * Colours are `#hex` in the compact schema; contrast.ts parses hex + oklch.
 * textMuted is de-emphasised secondary text checked at the 3:1 floor.
 */
const AA_BODY = TEXT_CONTRAST_MIN
const AA_SECONDARY = READABILITY_FLOOR

const SURFACES = ['canvas', 'chrome', 'rail', 'floating'] as const
const TEXTS = ['text', 'textMuted'] as const

describe('theme text contrast (WCAG AA)', () => {
  const themes = loadThemesFromDisk()

  it('READABILITY_FLOOR is the 3.0 secondary-text floor', () => {
    expect(READABILITY_FLOOR).toBe(3.0)
  })

  for (const id of Object.keys(themes)) {
    for (const scheme of ['light', 'dark'] as const) {
      for (const surface of SURFACES) {
        for (const text of TEXTS) {
          it(`${id}/${scheme}: ${text} on ${surface} passes WCAG AA`, () => {
            const resolved = resolveThemeSurfaces(themes[id])[scheme]
            const ratio = contrastRatioForColors(resolved[text], resolved[surface])
            const threshold = text === 'text' ? AA_BODY : AA_SECONDARY
            expect(
              ratio,
              `${text} on ${surface} = ${ratio.toFixed(2)}:1 (needs ${threshold}:1)`
            ).toBeGreaterThanOrEqual(threshold)
          })
        }
      }
    }
  }
})

describe('oklch lightness helper', () => {
  it('reads oklch L directly and converts hex', () => {
    expect(oklchLightnessOf('oklch(0.5 0.1 200)')).toBeCloseTo(0.5, 5)
    expect(oklchLightnessOf('#ffffff')).toBeCloseTo(1, 2)
    expect(oklchLightnessOf('#000000')).toBeCloseTo(0, 2)
  })
})
