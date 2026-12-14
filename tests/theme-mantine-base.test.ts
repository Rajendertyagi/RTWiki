import { describe, expect, it } from 'bun:test'
import { DEFAULT_THEME } from '@mantine/core'

import { BASE_THEME_OVERRIDES } from '../src/web/theme/mantine-base.js'

/**
 * Guard for the Mantine-owned SSoT (ADR-054): BASE_THEME_OVERRIDES carries the
 * Phase 0 approved compact geometry and component defaults. Fields Mantine
 * owns by default stay deferred so no speculative configuration creeps in.
 */
describe('BASE_THEME_OVERRIDES — Phase 2 geometry', () => {
  it("fontFamilyMonospace is byte-identical to Mantine's current default", () => {
    expect(BASE_THEME_OVERRIDES.fontFamilyMonospace).toBe(DEFAULT_THEME.fontFamilyMonospace)
  })

  it('respectReducedMotion is enabled (owner decision 4)', () => {
    expect(BASE_THEME_OVERRIDES.respectReducedMotion).toBe(true)
  })

  it('carries the Phase 0 approved compact geometry', () => {
    expect(BASE_THEME_OVERRIDES.defaultRadius).toBe('sm')
    expect(BASE_THEME_OVERRIDES.radius).toEqual({
      xs: '4px',
      sm: '6px',
      md: '8px',
      lg: '10px',
      xl: '14px'
    })
    expect(BASE_THEME_OVERRIDES.spacing).toEqual({
      xxs: '4px',
      xxs2: '6px',
      xs: '8px',
      sm: '10px',
      md: '14px',
      lg: '18px',
      xl: '24px'
    })
    expect(BASE_THEME_OVERRIDES.fontWeights).toEqual({
      regular: '400',
      medium: '500',
      bold: '600'
    })
    expect(BASE_THEME_OVERRIDES.autoContrast).toBe(true)
    expect(BASE_THEME_OVERRIDES.luminanceThreshold).toBe(0.3)
    expect(BASE_THEME_OVERRIDES.focusRing).toBe('auto')
    expect(BASE_THEME_OVERRIDES.cursorType).toBe('pointer')
    expect(BASE_THEME_OVERRIDES.shadows).toEqual({
      xs: '0 1px 2px rgba(0, 0, 0, 0.04)',
      sm: '0 2px 8px rgba(0, 0, 0, 0.07)',
      md: '0 6px 20px rgba(0, 0, 0, 0.10)',
      lg: '0 10px 28px rgba(0, 0, 0, 0.14)'
    })
  })

  it('declares component defaults via the Styles API', () => {
    const components = BASE_THEME_OVERRIDES.components ?? {}
    for (const name of [
      'Badge',
      'Card',
      'Paper',
      'Alert',
      'Kbd',
      'SegmentedControl',
      'Combobox',
      'Select',
      'Input',
      'Menu',
      'Popover',
      'Modal',
      'Notifications',
      'Drawer',
      'Tooltip',
      'CloseButton',
      'ScrollArea'
    ]) {
      expect(components[name], `${name} extend must be declared`).toBeDefined()
    }
  })

  it('does not add any of the still-deferred Mantine fields', () => {
    const deferred = [
      'lineHeights',
      'headings',
      'breakpoints',
      'fontSmoothing',
      'white',
      'black',
      'scale',
      'defaultGradient',
      'focusClassName',
      'activeClassName',
      'other'
    ] as const
    for (const field of deferred) {
      expect(Object.hasOwn(BASE_THEME_OVERRIDES, field), `${field} must stay deferred`).toBe(false)
    }
  })
})
