import type { Theme as BlockNoteTheme } from '@blocknote/mantine'
import { luminance, type MantineTheme } from '@mantine/core'
import {
  type ResolvedSurfaceSet,
  resolvePrimaryFilledHex,
  resolveThemeSurfaces
} from '../../theme/tokens.js'

/**
 * Builds the BlockNote `{ light, dark }` theme pair from the resolved
 * Mantine theme (Phase 4). Every value is concrete — never a
 * `var(--mantine-*)` reference: BlockNote applies Theme values as inline
 * custom properties on the `.bn-mantine` element itself, whose scope
 * redefines `--mantine-color-*`, so var references would resolve to
 * BlockNote's palette instead of RTWiki's (the Phase 3 shadowing class).
 *
 * Surfaces and the primary fill come from the shared Mantine-free
 * derivations (`resolveThemeSurfaces` / `resolvePrimaryFilledHex` over the
 * theme's own colour tuples), so the editor follows the same ladder as the
 * pre-paint bootstrap. Highlights derive from Mantine's own tuples — no
 * BlockNote default palettes. The scheme is selected by the caller via
 * `BlockNoteContext` (`colorSchemePreference`), not by this builder.
 */

/** BlockNote's own default radius, used only when the theme radius is unparseable. */
const FALLBACK_BORDER_RADIUS = 6

/** Parses a Mantine radius value (`'6px'`, `'0.375rem'`, `calc(...)`) to a px number. */
function parseBorderRadius(value: string | number | undefined): number {
  if (typeof value === 'number') return value
  if (value === undefined) return FALLBACK_BORDER_RADIUS
  const trimmed = value.trim()
  const direct = /^([\d.]+)(px|rem|em)?$/.exec(trimmed)
  const match = direct ?? /([\d.]+)(px|rem|em)/.exec(trimmed)
  if (!match) return FALLBACK_BORDER_RADIUS
  const amount = Number.parseFloat(match[1])
  if (!Number.isFinite(amount)) return FALLBACK_BORDER_RADIUS
  return match[2] === 'rem' || match[2] === 'em' ? amount * 16 : amount
}

function tupleAt(tuple: readonly string[] | undefined, index: number, fallback: string): string {
  return tuple?.[index] ?? tuple?.[tuple.length - 1] ?? fallback
}

interface HighlightPair {
  text: string
  background: string
}

function highlightPair(
  tuple: readonly string[] | undefined,
  scheme: 'light' | 'dark',
  surfaces: ResolvedSurfaceSet
): HighlightPair {
  return scheme === 'light'
    ? {
        text: tupleAt(tuple, 7, surfaces.text),
        background: tupleAt(tuple, 1, surfaces.canvas)
      }
    : {
        text: tupleAt(tuple, 2, surfaces.text),
        background: tupleAt(tuple, 8, surfaces.canvas)
      }
}

function schemeTheme(
  theme: MantineTheme,
  scheme: 'light' | 'dark',
  surfaces: ResolvedSurfaceSet,
  inkOnFilled: string
): BlockNoteTheme {
  const filled = resolvePrimaryFilledHex(
    {
      primaryColor: theme.primaryColor,
      primaryShade: theme.primaryShade,
      colors: theme.colors
    },
    scheme
  )
  const colors = theme.colors
  const primaryTuple = colors[theme.primaryColor] ?? colors.blue
  // Hover matches the `--mantine-color-default-hover` derivation (4%/6% of
  // the text colour) but with the resolved hex, so it stays concrete.
  const hoverBackground = `color-mix(in srgb, ${surfaces.text} ${scheme === 'light' ? '4%' : '6%'}, transparent)`
  return {
    colors: {
      editor: { text: surfaces.text, background: surfaces.canvas },
      menu: { text: surfaces.text, background: surfaces.floating },
      tooltip: { text: surfaces.text, background: surfaces.floating },
      hovered: { text: surfaces.text, background: hoverBackground },
      selected: { text: inkOnFilled, background: filled },
      disabled: { text: surfaces.textMuted, background: surfaces.disabled },
      // BlockNote composes `0 4px 12px var(--bn-colors-shadow)`, so the
      // shadow slot is a tint colour, not a full shadow string.
      shadow: scheme === 'light' ? surfaces.border : surfaces.rail,
      border: surfaces.border,
      sideMenu: surfaces.textMuted,
      highlights: {
        gray: highlightPair(colors.gray, scheme, surfaces),
        // Mantine has no brown tuple; orange is the closest warm step.
        brown: highlightPair(colors.orange, scheme, surfaces),
        red: highlightPair(colors.red, scheme, surfaces),
        orange: highlightPair(colors.orange, scheme, surfaces),
        yellow: highlightPair(colors.yellow, scheme, surfaces),
        green: highlightPair(colors.green, scheme, surfaces),
        blue: highlightPair(primaryTuple, scheme, surfaces),
        purple: highlightPair(colors.grape, scheme, surfaces),
        pink: highlightPair(colors.pink, scheme, surfaces)
      }
    },
    borderRadius: parseBorderRadius(
      (theme.radius as Record<string, string | number | undefined>)[theme.defaultRadius]
    ),
    fontFamily: theme.fontFamily
  }
}

/**
 * Returns the `{ light, dark }` BlockNote theme pair for a resolved Mantine
 * theme. The caller passes the pair to `<BlockNoteView theme={...} />` and
 * selects the active scheme with `BlockNoteContext`.
 */
export function buildBlockNoteTheme(
  theme: MantineTheme,
  themeId?: string
): {
  light: BlockNoteTheme
  dark: BlockNoteTheme
} {
  const surfaces = resolveThemeSurfaces({ id: themeId, colors: theme.colors })
  const filledLight = resolvePrimaryFilledHex(
    {
      primaryColor: theme.primaryColor,
      primaryShade: theme.primaryShade,
      colors: theme.colors
    },
    'light'
  )
  const filledDark = resolvePrimaryFilledHex(
    {
      primaryColor: theme.primaryColor,
      primaryShade: theme.primaryShade,
      colors: theme.colors
    },
    'dark'
  )
  // Mantine's autoContrast rule: dark ink on a light fill, light ink on a
  // dark fill. Both inks come from the theme tuples, never literals.
  const inkFor = (filled: string): string =>
    luminance(filled) > theme.luminanceThreshold ? surfaces.light.text : surfaces.dark.text
  return {
    light: schemeTheme(theme, 'light', surfaces.light, inkFor(filledLight)),
    dark: schemeTheme(theme, 'dark', surfaces.dark, inkFor(filledDark))
  }
}
