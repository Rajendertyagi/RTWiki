/**
 * WCAG contrast checking for theme colours.
 *
 * WCAG contrast is defined on sRGB relative luminance, not on Oklch L. Theme
 * colours are authored as `#hex` (compact schema) and legacy tokens as
 * `oklch()`, so this module parses both, converts to linear sRGB, and
 * computes the ratio. Alpha colours are composited over the surface they sit
 * on, so hover/selected fills can be checked too.
 */

export interface Oklch {
  l: number
  c: number
  h: number
  alpha: number
}

export function parseOklch(value: string): Oklch | null {
  const m = /^oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)(?:\s*\/\s*([\d.]+))?\s*\)$/.exec(
    value.trim()
  )
  if (!m) return null
  return { l: +m[1], c: +m[2], h: +m[3], alpha: m[4] === undefined ? 1 : +m[4] }
}

/** Parses a `#rrggbb` hex colour to 0–1 sRGB channels, or null. */
export function parseHex(value: string): { r: number; g: number; b: number; alpha: number } | null {
  const m = /^#([0-9a-fA-F]{6})$/.exec(value.trim())
  if (!m) return null
  const n = Number.parseInt(m[1], 16)
  return { r: ((n >> 16) & 255) / 255, g: ((n >> 8) & 255) / 255, b: (n & 255) / 255, alpha: 1 }
}

/** Oklch -> linear sRGB (Björn Ottosson's Oklab matrices). */
function oklchToLinearSrgb(color: Oklch): [number, number, number] {
  const h = (color.h * Math.PI) / 180
  const a = color.c * Math.cos(h)
  const b = color.c * Math.sin(h)
  const l_ = color.l + 0.3963377774 * a + 0.2158037573 * b
  const m_ = color.l - 0.1055613458 * a - 0.0638541728 * b
  const s_ = color.l - 0.0894841775 * a - 1.291485548 * b
  const l = l_ * l_ * l_
  const m = m_ * m_ * m_
  const s = s_ * s_ * s_
  return [
    +4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s
  ]
}

function srgbToLinear(channel: number): number {
  return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4
}

/** Parses `#hex` or `oklch()` to linear sRGB + alpha, or null. */
export function parseColorToLinearRgb(
  value: string
): { rgb: [number, number, number]; alpha: number } | null {
  const hex = parseHex(value)
  if (hex) {
    return {
      rgb: [srgbToLinear(hex.r), srgbToLinear(hex.g), srgbToLinear(hex.b)],
      alpha: hex.alpha
    }
  }
  const oklch = parseOklch(value)
  if (oklch) return { rgb: oklchToLinearSrgb(oklch), alpha: oklch.alpha }
  return null
}

/** Composite a possibly-translucent foreground over an opaque background. */
export function composite(foreground: Oklch, background: Oklch): [number, number, number] {
  const fg = oklchToLinearSrgb(foreground)
  const bg = oklchToLinearSrgb(background)
  return fg.map((channel, i) => channel * foreground.alpha + bg[i] * (1 - foreground.alpha)) as [
    number,
    number,
    number
  ]
}

function relativeLuminance(linearRgb: [number, number, number]): number {
  // WCAG relative luminance uses LINEAR sRGB values directly. Do not apply
  // the sRGB gamma transfer function here — that would inflate luminance and
  // understate contrast.
  const [r, g, b] = linearRgb
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

/** WCAG contrast ratio between two composited colours. */
export function contrastRatio(foreground: Oklch, background: Oklch): number {
  const l1 = relativeLuminance(composite(foreground, background))
  const l2 = relativeLuminance(composite(background, background))
  const lighter = Math.max(l1, l2)
  const darker = Math.min(l1, l2)
  return (lighter + 0.05) / (darker + 0.05)
}

/** WCAG contrast ratio between two CSS colour strings (`#hex` or `oklch()`). */
export function contrastRatioForColors(foreground: string, background: string): number {
  const fg = parseColorToLinearRgb(foreground)
  const bg = parseColorToLinearRgb(background)
  if (!fg || !bg) throw new Error(`unparsable colour(s): ${foreground} / ${background}`)
  const composited = fg.rgb.map(
    (channel, i) => channel * fg.alpha + bg.rgb[i] * (1 - fg.alpha)
  ) as [number, number, number]
  const l1 = relativeLuminance(composited)
  const l2 = relativeLuminance(bg.rgb)
  const lighter = Math.max(l1, l2)
  const darker = Math.min(l1, l2)
  return (lighter + 0.05) / (darker + 0.05)
}

/** Oklab lightness (L) of a `#hex` or `oklch()` colour, for ladder-step gates. */
export function oklchLightnessOf(value: string): number {
  const oklch = parseOklch(value)
  if (oklch) return oklch.l
  const hex = parseHex(value)
  if (!hex) throw new Error(`expected a #hex or oklch() colour, got: ${value}`)
  const [r, g, b] = [srgbToLinear(hex.r), srgbToLinear(hex.g), srgbToLinear(hex.b)]
  const l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b
  const m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b
  const s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b
  const l_ = Math.cbrt(l)
  const m_ = Math.cbrt(m)
  const s_ = Math.cbrt(s)
  return 0.2104542553 * l_ + 0.793617785 * m_ - 0.0040720468 * s_
}
