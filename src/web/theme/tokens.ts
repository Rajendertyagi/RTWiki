/**
 * Resolved surface ladder (ADR-054). Mantine-free pure functions over plain
 * 10-shade tuples so the server pre-paint bootstrap can import this module
 * without pulling Mantine into the server bundle.
 *
 * The ladder (rulebook §2.3): L0 rail, L1 chrome, L2 canvas, L3 hover/selected,
 * L4 floating. Each theme derives its ladder from its own `gray`/`dark`
 * tuples by fixed indices; themes with no `colors` override fall back to the
 * hand-rolled built-in Mantine `gray`/`dark` tuples below (parity-tested
 * against Mantine's DEFAULT_THEME in tests/theme-coverage.test.ts).
 */

/** The theme that is always present and is the fallback for unknown ids. */
export const DEFAULT_THEME_ID = 'default'

/** Mantine DEFAULT_THEME `gray` tuple, copied verbatim (server fallback). */
export const BUILTIN_GRAY_TUPLE = [
  '#f8f9fa',
  '#f1f3f5',
  '#e9ecef',
  '#dee2e6',
  '#ced4da',
  '#adb5bd',
  '#868e96',
  '#495057',
  '#343a40',
  '#212529'
] as const

/** Mantine DEFAULT_THEME `dark` tuple, copied verbatim (server fallback). */
export const BUILTIN_DARK_TUPLE = [
  '#C9C9C9',
  '#b8b8b8',
  '#828282',
  '#696969',
  '#424242',
  '#3b3b3b',
  '#2e2e2e',
  '#242424',
  '#1f1f1f',
  '#141414'
] as const

/** Mantine built-in `indigo` tuple (classic-indigo accent, server fallback). */
export const BUILTIN_INDIGO_TUPLE = [
  '#edf2ff',
  '#dbe4ff',
  '#bac8ff',
  '#91a7ff',
  '#748ffc',
  '#5c7cfa',
  '#4c6ef5',
  '#4263eb',
  '#3b5bdb',
  '#364fc7'
] as const

/** Mantine built-in `cyan` tuple (classic-indigo accent, server fallback). */
export const BUILTIN_CYAN_TUPLE = [
  '#e3fafc',
  '#c5f6fa',
  '#99e9f2',
  '#66d9e8',
  '#3bc9db',
  '#22b8cf',
  '#15aabf',
  '#1098ad',
  '#0c8599',
  '#0b7285'
] as const

/** Mantine built-in `blue` tuple (server fallback for the primary fill). */
export const BUILTIN_BLUE_TUPLE = [
  '#e7f5ff',
  '#d0ebff',
  '#a5d8ff',
  '#74c0fc',
  '#4dabf7',
  '#339af0',
  '#228be6',
  '#1c7ed6',
  '#1971c2',
  '#1864ab'
] as const

/** Mantine built-in `teal` tuple (warm-stone accent, server fallback). */
export const BUILTIN_TEAL_TUPLE = [
  '#e6fcf5',
  '#c3fae8',
  '#96f2d7',
  '#63e6be',
  '#38d9a9',
  '#20c997',
  '#12b886',
  '#0ca678',
  '#099268',
  '#087f5b'
] as const

/** Mantine built-in `violet` tuple (Catppuccin accent, server fallback). */
export const BUILTIN_VIOLET_TUPLE = [
  '#f3f0ff',
  '#e5dbff',
  '#d0bfff',
  '#b197fc',
  '#9775fa',
  '#845ef7',
  '#7950f2',
  '#7048e8',
  '#6741d9',
  '#5f3dc4'
] as const

const BUILTIN_TUPLES: Record<string, readonly string[]> = {
  gray: BUILTIN_GRAY_TUPLE,
  dark: BUILTIN_DARK_TUPLE,
  indigo: BUILTIN_INDIGO_TUPLE,
  cyan: BUILTIN_CYAN_TUPLE,
  blue: BUILTIN_BLUE_TUPLE,
  teal: BUILTIN_TEAL_TUPLE,
  violet: BUILTIN_VIOLET_TUPLE
}

/** One scheme's resolved surfaces. */
export interface ResolvedSurfaceSet {
  canvas: string
  chrome: string
  rail: string
  floating: string
  border: string
  text: string
  textMuted: string
  defaultSurface: string
  disabled: string
  disabledBorder: string
}

export interface ResolvedThemeSurfaces {
  light: ResolvedSurfaceSet
  dark: ResolvedSurfaceSet
}

/** Plain-tuple input for {@link resolveThemeSurfaces}. */
export interface ThemeSurfaceInput {
  /** Theme id, keying per-theme derivation overrides (see below). */
  id?: string
  gray?: readonly string[]
  dark?: readonly string[]
  colors?: Record<string, readonly string[]>
  /** Pre-resolved surfaces (AppTheme) — returned as-is, subject to overrides. */
  surfaces?: ResolvedThemeSurfaces
  /** Optional per-theme canvas override (ADR-056). */
  canvas?: { light?: string; dark?: string }
  /** Parsed compact definition — its `colors`/`canvas` drive the derivation. */
  definition?: {
    id?: string
    primaryColor?: string
    primaryShade?: number | { light?: number; dark?: number }
    accent?: { light: string; dark: string }
    colors?: Record<string, readonly string[]>
    canvas?: { light?: string; dark?: string }
  }
}

function tupleAt(tuple: readonly string[], index: number): string {
  return tuple[index] ?? tuple[tuple.length - 1] ?? '#ffffff'
}

/**
 * Derives the 5-level surface ladder from plain `gray`/`dark` tuples.
 * Missing tuples fall back to the built-in Mantine tuples so no-`colors`
 * themes (classic-indigo) resolve identically server- and client-side.
 */
export function resolveThemeSurfaces(input: ThemeSurfaceInput): ResolvedThemeSurfaces {
  const colors = input.colors ?? input.definition?.colors
  const gray = input.gray ?? colors?.gray ?? BUILTIN_GRAY_TUPLE
  const dark = input.dark ?? colors?.dark ?? BUILTIN_DARK_TUPLE
  const canvas = input.canvas ?? input.definition?.canvas
  const base: ResolvedThemeSurfaces = input.surfaces ?? {
    light: {
      canvas: canvas?.light ?? '#ffffff',
      chrome: tupleAt(gray, 1),
      rail: tupleAt(gray, 2),
      floating: '#ffffff',
      border: tupleAt(gray, 3),
      text: tupleAt(gray, 9),
      textMuted: tupleAt(gray, 6),
      defaultSurface: tupleAt(gray, 0),
      disabled: tupleAt(gray, 2),
      disabledBorder: tupleAt(gray, 2)
    },
    dark: {
      canvas: canvas?.dark ?? tupleAt(dark, 7),
      chrome: tupleAt(dark, 8),
      rail: tupleAt(dark, 9),
      floating: tupleAt(dark, 6),
      border: tupleAt(dark, 4),
      text: tupleAt(dark, 0),
      textMuted: tupleAt(dark, 2),
      defaultSurface: tupleAt(dark, 6),
      disabled: tupleAt(dark, 5),
      disabledBorder: tupleAt(dark, 6)
    }
  }
  // Per-theme derivation override, keyed by definition id (Phase 5):
  // classic-indigo's built-in muted steps fail the secondary-text floor
  // (light gray[6] 2.80:1 on rail, 2.99:1 on chrome) and the 4.5:1 text
  // role in dark (dark[2] 4.04:1 on body, 3.53:1 on floating). One step
  // darker in each scheme clears both (min 6.85:1) while preserving the
  // zero-custom-hex roster — the override reuses the theme's own tuples.
  const themeId = input.id ?? input.definition?.id
  if (themeId !== 'classic-indigo') return base
  return {
    light: { ...base.light, textMuted: tupleAt(gray, 7) },
    dark: { ...base.dark, textMuted: tupleAt(dark, 1) }
  }
}

/** Minimal parsed-definition shape needed for the primary-fill derivation. */
export interface PrimaryFillInput {
  primaryColor?: string
  primaryShade?: number | { light?: number; dark?: number }
  accent?: { light: string; dark: string }
  colors?: Record<string, readonly string[]>
}

function shadeFor(input: PrimaryFillInput, scheme: 'light' | 'dark'): number {
  if (typeof input.primaryShade === 'number') return input.primaryShade
  return input.primaryShade?.[scheme] ?? (scheme === 'light' ? 6 : 8)
}

/**
 * The single hex emitted server-side as `--mantine-primary-color-filled` for
 * one scheme, so pre-paint selected/anchor fills match hydrated values.
 * Accent (virtualColor) themes resolve through the accent tuple for the
 * scheme; custom `colors` tuples win over built-ins.
 */
export function resolvePrimaryFilledHex(input: PrimaryFillInput, scheme: 'light' | 'dark'): string {
  const shade = shadeFor(input, scheme)
  const accentName = input.accent?.[scheme]
  const tuple =
    (accentName !== undefined
      ? (input.colors?.[accentName] ?? BUILTIN_TUPLES[accentName])
      : undefined) ??
    (input.primaryColor !== undefined
      ? (input.colors?.[input.primaryColor] ?? BUILTIN_TUPLES[input.primaryColor])
      : undefined) ??
    BUILTIN_BLUE_TUPLE
  return tupleAt(tuple, shade)
}

/** The active theme as built by the factory (client-side shape). */
export interface AppTheme {
  id: string
  name: string
  mantine: import('@mantine/core').MantineThemeOverride
  surfaces: ResolvedThemeSurfaces
  definition: {
    id: string
    name: string
    primaryColor: string
    primaryShade?: number | { light: number; dark: number }
    accent?: { light: string; dark: string }
    colors?: Record<string, readonly string[]>
    canvas?: { light?: string; dark?: string }
  }
}
