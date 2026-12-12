/**
 * Display-only dark-mode adaptation for PlantUML/Graphviz SVG (ADR-051).
 *
 * Applied by the dispatcher (`diagram-render.ts`) AFTER `sanitizeDiagramSvg`,
 * only when the app theme is dark and only for the two languages without a
 * native dark theme of their own. Mermaid is never passed through here — it
 * themes itself. The adaptation recolours the *sanitized* output for display;
 * it never changes the diagram source or any stored bytes, and it runs on the
 * parsed DOM touching colour attributes only (plus removal of the
 * full-canvas background shape), so it cannot introduce elements, scripts or
 * references the sanitizer already excluded.
 *
 * ## Measured palette basis (official engines, 2026-12-12)
 *
 * The constants below were measured from real renders of the engines RTWiki
 * actually ships — `@viz-js/viz` (`svg_inline`) and `@plantuml/core`
 * (`renderToString`) — not from the retired `@p10node/*` packages the
 * original Track J spec was written against:
 *
 * Graphviz (`@viz-js/viz`, `svg_inline`):
 * - background: `<polygon fill="white" stroke="none">` spanning the viewBox
 *   (in the graph group's flipped coordinate space);
 * - text: NO `fill` attribute at all — the SVG default (black) applies;
 * - strokes and arrowheads: `black`; default node fill: `none`;
 * - user colours pass through verbatim (`red`, `#ffe9a8`, `lightblue`, …),
 *   and `fontcolor=white` becomes an explicit `fill="white"` on `<text>`.
 *
 * PlantUML (`@plantuml/core`, light): text fill `#000000`, ink stroke
 * `#181818`, default class fill `#F1F1F1`, stereotype fills `#ADD1B2` /
 * `#84BE84`, note fill `#FEFFDD`, visibility-marker stroke `#038048`, and NO background
 * rect (transparent canvas). With `dark: true` the engine already emits its
 * own dark palette — background rect `#1B1B1B`, text `#FFFFFF`, stroke
 * `#E7E7E7`, class fill `#313139`, stereotype `#2E5233`, note `#714137`,
 * visibility-marker stroke still `#038048` — which this module's rules leave untouched
 * (idempotence over engine-dark output is a tested invariant). The dark
 * equivalents below mirror the engine's own measured dark palette where one
 * exists, so Graphviz and PlantUML diagrams sit on the same dark surfaces.
 *
 * ## Rules
 *
 * Element-aware, because the same colour means different things by role:
 * white `<text>` is a label on a coloured node and must stay light, while a
 * white shape fill is a surface and must go dark.
 *
 * 1. The full-canvas background shape (white fill covering the viewBox) is
 *    removed, so the app's dark surface shows through.
 * 2. Known default palette → measured dark equivalents (see constants).
 * 3. Unknown shape fills that are light are darkened keeping hue and
 *    saturation (HSL lightness remapped into a dark band).
 * 4. Unknown text/stroke colours that are dark are lightened the same way.
 * 5. Saturated mid-tones and user-chosen colours are preserved: a colour
 *    with HSL saturation ≥ 0.55 inside the mid-lightness band is never
 *    remapped by the fallbacks (user red `#ff0000`/`red` survives verbatim).
 * 6. Idempotent: every output colour is outside the input band that would
 *    remap it again, so adapting an adapted SVG is a no-op.
 *
 * Unparseable input (or a parse failure) returns the original string
 * unchanged — the caller's white-card fallback then applies.
 */

interface Rgb {
  r: number
  g: number
  b: number
  a: number
}

/** Engine-dark text colour (measured: PlantUML `dark:true` text `#FFFFFF`). */
const DARK_TEXT_FILL = '#ffffff'
/** Engine-dark ink stroke (measured: PlantUML `dark:true` stroke `#E7E7E7`). */
const DARK_INK_STROKE = '#e7e7e7'
/** Engine-dark default shape fill (measured: PlantUML `dark:true` class `#313139`). */
const DARK_SHAPE_FILL = '#313139'
/** Engine-light default class fill (measured: PlantUML `#F1F1F1`). */
const LIGHT_CLASS_FILL = '#f1f1f1'

/** HSL lightness above which an unknown shape fill counts as "light". */
const LIGHT_FILL_MIN_LIGHTNESS = 0.62
/** HSL lightness below which an unknown text/stroke colour counts as "dark". */
const DARK_INK_MAX_LIGHTNESS = 0.38
/** Saturation at/above which a colour counts as a saturated user choice. */
const SATURATED_MIN_SATURATION = 0.55
/** Saturated fills at/below this lightness are preserved, not darkened. */
const SATURATED_FILL_MAX_LIGHTNESS = 0.72
/** Saturated inks at/above this lightness are preserved, not lightened. */
const SATURATED_INK_MIN_LIGHTNESS = 0.22
/** Darkened fills land in [DARK_FILL_MIN_LIGHTNESS, DARK_FILL_MAX_LIGHTNESS]. */
const DARK_FILL_MIN_LIGHTNESS = 0.16
const DARK_FILL_MAX_LIGHTNESS = 0.3
/** Lightened inks land in [LIGHT_INK_MIN_LIGHTNESS, LIGHT_INK_MAX_LIGHTNESS]. */
const LIGHT_INK_MIN_LIGHTNESS = 0.68
const LIGHT_INK_MAX_LIGHTNESS = 0.88

const TEXT_TAGS = new Set(['text', 'tspan'])

/**
 * CSS named colours Graphviz/PlantUML output can carry. Viz passes user
 * colour names through verbatim and emits `black`/`white` itself; an
 * unlisted name is unparseable here and left unchanged (safe fallback).
 */
const NAMED_COLOURS: Readonly<Record<string, string>> = {
  black: '#000000',
  white: '#ffffff',
  red: '#ff0000',
  green: '#008000',
  blue: '#0000ff',
  yellow: '#ffff00',
  cyan: '#00ffff',
  aqua: '#00ffff',
  magenta: '#ff00ff',
  fuchsia: '#ff00ff',
  gray: '#808080',
  grey: '#808080',
  silver: '#c0c0c0',
  maroon: '#800000',
  olive: '#808000',
  lime: '#00ff00',
  purple: '#800080',
  teal: '#008080',
  navy: '#000080',
  orange: '#ffa500',
  pink: '#ffc0cb',
  brown: '#a52a2a',
  gold: '#ffd700',
  violet: '#ee82ee',
  indigo: '#4b0082',
  coral: '#ff7f50',
  salmon: '#fa8072',
  khaki: '#f0e68c',
  beige: '#f5f5dc',
  ivory: '#fffff0',
  turquoise: '#40e0d0',
  lavender: '#e6e6fa',
  skyblue: '#87ceeb',
  lightblue: '#add8e6',
  lightgrey: '#d3d3d3',
  lightgray: '#d3d3d3',
  darkgrey: '#a9a9a9',
  darkgray: '#a9a9a9',
  dimgrey: '#696969',
  dimgray: '#696969',
  darkred: '#8b0000',
  darkgreen: '#006400',
  darkblue: '#00008b',
  lightgreen: '#90ee90',
  lightyellow: '#ffffe0',
  lightpink: '#ffb6c1',
  lightcoral: '#f08080',
  lightsalmon: '#ffa07a',
  lightsteelblue: '#b0c4de',
  steelblue: '#4682b4',
  royalblue: '#4169e1',
  seagreen: '#2e8b57',
  forestgreen: '#228b22',
  limegreen: '#32cd32',
  crimson: '#dc143c',
  tomato: '#ff6347',
  orchid: '#da70d6',
  plum: '#dda0dd',
  slateblue: '#6a5acd',
  darkslateblue: '#483d8b',
  midnightblue: '#191970',
  firebrick: '#b22222',
  chocolate: '#d2691e',
  peru: '#cd853f',
  tan: '#d2b48c',
  wheat: '#f5deb3',
  snow: '#fffafa',
  ghostwhite: '#f8f8ff',
  whitesmoke: '#f5f5f5',
  gainsboro: '#dcdcdc',
  lightcyan: '#e0ffff',
  palegreen: '#98fb98',
  paleturquoise: '#afeeee',
  powderblue: '#b0e0e6',
  cadetblue: '#5f9ea0',
  darkcyan: '#008b8b',
  darkmagenta: '#8b008b',
  darkorange: '#ff8c00',
  darkviolet: '#9400d3',
  mediumblue: '#0000cd',
  mediumseagreen: '#3cb371',
  springgreen: '#00ff7f',
  chartreuse: '#7fff00',
  aquamarine: '#7fffd4',
  azure: '#f0ffff',
  mintcream: '#f5fffa',
  honeydew: '#f0fff0',
  aliceblue: '#f0f8ff',
  rebeccapurple: '#663399'
}

/** Keywords that are not colours to remap; the attribute is left as-is. */
const UNTOUCHABLE_KEYWORDS = new Set([
  'none',
  'transparent',
  'currentcolor',
  'inherit',
  'initial',
  'unset'
])

function parseHexColour(value: string): Rgb | null {
  const hex = value.slice(1)
  if (!/^[0-9a-f]+$/.test(hex)) return null
  if (hex.length === 3 || hex.length === 4) {
    const r = Number.parseInt(hex[0] + hex[0], 16)
    const g = Number.parseInt(hex[1] + hex[1], 16)
    const b = Number.parseInt(hex[2] + hex[2], 16)
    const a = hex.length === 4 ? Number.parseInt(hex[3] + hex[3], 16) / 255 : 1
    return { r, g, b, a }
  }
  if (hex.length === 6 || hex.length === 8) {
    const r = Number.parseInt(hex.slice(0, 2), 16)
    const g = Number.parseInt(hex.slice(2, 4), 16)
    const b = Number.parseInt(hex.slice(4, 6), 16)
    const a = hex.length === 8 ? Number.parseInt(hex.slice(6, 8), 16) / 255 : 1
    return { r, g, b, a }
  }
  return null
}

function parseColour(raw: string): Rgb | null {
  const value = raw.trim().toLowerCase()
  if (value === '' || UNTOUCHABLE_KEYWORDS.has(value) || value.startsWith('url(')) return null
  if (value.startsWith('#')) return parseHexColour(value)
  const named = NAMED_COLOURS[value]
  if (named !== undefined) return parseHexColour(named)
  const rgbMatch =
    /^rgba?\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})(?:\s*,\s*([\d.]+))?\s*\)$/.exec(value)
  if (rgbMatch !== null) {
    const r = Math.min(255, Number(rgbMatch[1]))
    const g = Math.min(255, Number(rgbMatch[2]))
    const b = Math.min(255, Number(rgbMatch[3]))
    const a = rgbMatch[4] === undefined ? 1 : Math.min(1, Math.max(0, Number(rgbMatch[4])))
    return { r, g, b, a }
  }
  return null
}

function toHex({ r, g, b, a }: Rgb): string {
  const part = (n: number): string => Math.round(n).toString(16).padStart(2, '0')
  const rgb = `#${part(r)}${part(g)}${part(b)}`
  return a >= 1 ? rgb : `${rgb}${part(a * 255)}`
}

interface Hsl {
  h: number
  s: number
  l: number
}

function rgbToHsl({ r, g, b }: Rgb): Hsl {
  const rn = r / 255
  const gn = g / 255
  const bn = b / 255
  const max = Math.max(rn, gn, bn)
  const min = Math.min(rn, gn, bn)
  const l = (max + min) / 2
  if (max === min) return { h: 0, s: 0, l }
  const d = max - min
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min)
  let h: number
  if (max === rn) h = ((gn - bn) / d + (gn < bn ? 6 : 0)) * 60
  else if (max === gn) h = ((bn - rn) / d + 2) * 60
  else h = ((rn - gn) / d + 4) * 60
  return { h, s, l }
}

function hslToRgb({ h, s, l }: Hsl, a: number): Rgb {
  const c = (1 - Math.abs(2 * l - 1)) * s
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1))
  const m = l - c / 2
  let rn = 0
  let gn = 0
  let bn = 0
  if (h < 60) {
    rn = c
    gn = x
  } else if (h < 120) {
    rn = x
    gn = c
  } else if (h < 180) {
    gn = c
    bn = x
  } else if (h < 240) {
    gn = x
    bn = c
  } else if (h < 300) {
    rn = x
    bn = c
  } else {
    rn = c
    bn = x
  }
  return { r: (rn + m) * 255, g: (gn + m) * 255, b: (bn + m) * 255, a }
}

function isWhite({ r, g, b }: Rgb): boolean {
  return r === 255 && g === 255 && b === 255
}

function isBlack({ r, g, b }: Rgb): boolean {
  return r === 0 && g === 0 && b === 0
}

function isEngineInk({ r, g, b }: Rgb): boolean {
  return r === 0x18 && g === 0x18 && b === 0x18
}

type ColourRole = 'text' | 'shape' | 'stroke'

/**
 * The remap for one parsed colour in one role. Returns the replacement hex,
 * or null when the colour must be left exactly as written (white text,
 * saturated user colours, already-dark fills, already-light inks, …).
 */
function remapColour(colour: Rgb, role: ColourRole): string | null {
  if (colour.a === 0) return null
  if (role === 'text') {
    if (isWhite(colour)) return null
    if (isBlack(colour)) return DARK_TEXT_FILL
    if (isEngineInk(colour)) return DARK_INK_STROKE
    return lightenDarkInk(colour)
  }
  if (role === 'stroke') {
    if (isWhite(colour)) return null
    if (isBlack(colour) || isEngineInk(colour)) return DARK_INK_STROKE
    return lightenDarkInk(colour)
  }
  // shape fill / gradient stop
  if (isWhite(colour)) return DARK_SHAPE_FILL
  if (toHex(colour) === LIGHT_CLASS_FILL) return DARK_SHAPE_FILL
  if (isBlack(colour) || isEngineInk(colour)) return DARK_INK_STROKE
  // The ink-stroke output above is itself a very light fill; without this
  // guard the fallback would darken it again on a second pass (arrowheads).
  if (toHex(colour) === DARK_INK_STROKE) return null
  return darkenLightFill(colour)
}

/** Unknown light shape fill → same hue/saturation, lightness in the dark band. */
function darkenLightFill(colour: Rgb): string | null {
  const hsl = rgbToHsl(colour)
  if (hsl.l <= LIGHT_FILL_MIN_LIGHTNESS) return null
  if (hsl.s >= SATURATED_MIN_SATURATION && hsl.l <= SATURATED_FILL_MAX_LIGHTNESS) return null
  const l = Math.min(DARK_FILL_MAX_LIGHTNESS, Math.max(DARK_FILL_MIN_LIGHTNESS, 1 - hsl.l))
  return toHex(hslToRgb({ ...hsl, l }, colour.a))
}

/** Unknown dark text/stroke colour → same hue/saturation, lightness in the light band. */
function lightenDarkInk(colour: Rgb): string | null {
  const hsl = rgbToHsl(colour)
  if (hsl.l >= DARK_INK_MAX_LIGHTNESS) return null
  if (hsl.s >= SATURATED_MIN_SATURATION && hsl.l >= SATURATED_INK_MIN_LIGHTNESS) return null
  const l = Math.min(LIGHT_INK_MAX_LIGHTNESS, Math.max(LIGHT_INK_MIN_LIGHTNESS, 1 - hsl.l))
  return toHex(hslToRgb({ ...hsl, l }, colour.a))
}

function localTagName(element: Element): string {
  return (element.localName ?? element.tagName).toLowerCase()
}

/** The element's own fill colour, from the attribute or an inline `fill:` declaration. */
function ownFillColour(element: Element): Rgb | null {
  const attr = element.getAttribute('fill')
  if (attr !== null) return parseColour(attr)
  const style = element.getAttribute('style')
  if (style !== null) {
    for (const declaration of style.split(';')) {
      const colon = declaration.indexOf(':')
      if (colon > 0 && declaration.slice(0, colon).trim().toLowerCase() === 'fill') {
        return parseColour(declaration.slice(colon + 1))
      }
    }
  }
  return null
}

interface ViewBox {
  x: number
  y: number
  width: number
  height: number
}

function parseViewBox(root: Element): ViewBox | null {
  const raw = root.getAttribute('viewBox')
  if (raw === null) return null
  const parts = raw
    .trim()
    .split(/[\s,]+/)
    .map(Number)
  if (parts.length !== 4 || !parts.every(Number.isFinite) || parts[2] <= 0 || parts[3] <= 0)
    return null
  return { x: parts[0], y: parts[1], width: parts[2], height: parts[3] }
}

/**
 * True when `element` is a white-filled shape covering the whole viewBox —
 * the canvas background both engines paint (PlantUML: a `<rect>`; Graphviz:
 * a `<polygon>` in flipped coordinates, so for polygons the *span* is
 * compared rather than absolute position).
 */
function isWhiteFullCanvasBackground(element: Element, viewBox: ViewBox): boolean {
  const tag = localTagName(element)
  if (tag !== 'rect' && tag !== 'polygon') return false
  const fill = ownFillColour(element)
  if (fill === null || !isWhite(fill)) return false
  const epsilon = 1
  if (tag === 'rect') {
    const x = Number(element.getAttribute('x') ?? 0)
    const y = Number(element.getAttribute('y') ?? 0)
    const width = Number(element.getAttribute('width') ?? 0)
    const height = Number(element.getAttribute('height') ?? 0)
    return (
      x <= viewBox.x + epsilon &&
      y <= viewBox.y + epsilon &&
      x + width >= viewBox.x + viewBox.width - epsilon &&
      y + height >= viewBox.y + viewBox.height - epsilon
    )
  }
  const points = element.getAttribute('points')
  if (points === null) return false
  const numbers = points
    .trim()
    .split(/[\s,]+/)
    .map(Number)
  if (numbers.length < 6 || numbers.length % 2 !== 0 || !numbers.every(Number.isFinite))
    return false
  let minX = Infinity
  let maxX = -Infinity
  let minY = Infinity
  let maxY = -Infinity
  for (let i = 0; i < numbers.length; i += 2) {
    minX = Math.min(minX, numbers[i])
    maxX = Math.max(maxX, numbers[i])
    minY = Math.min(minY, numbers[i + 1])
    maxY = Math.max(maxY, numbers[i + 1])
  }
  return maxX - minX >= viewBox.width - epsilon && maxY - minY >= viewBox.height - epsilon
}

function parseSvgDocument(svg: string): Document | null {
  let doc: Document
  try {
    doc = new DOMParser().parseFromString(svg, 'image/svg+xml')
  } catch {
    return null
  }
  const root = doc.documentElement
  if (
    !root ||
    root.nodeName === 'parsererror' ||
    root.getElementsByTagName('parsererror').length > 0
  ) {
    return null
  }
  return doc
}

/**
 * True when the SVG still paints a white full-canvas background — i.e. the
 * white-card fallback must stay. The dispatcher adapts dark PlantUML/
 * Graphviz output before it reaches a view, so this is false for adapted
 * output (background removed, or the engine's own dark background rect) and
 * true only when adaptation could not run (parse failure passthrough).
 */
export function svgHasWhiteFullCanvasBackground(svg: string): boolean {
  if (typeof svg !== 'string' || svg.length === 0) return false
  const doc = parseSvgDocument(svg)
  if (doc === null) return false
  const root = doc.documentElement
  const viewBox = parseViewBox(root)
  if (viewBox === null) return false
  for (const element of Array.from(root.getElementsByTagName('*'))) {
    if (isWhiteFullCanvasBackground(element, viewBox)) return true
  }
  return false
}

/** Rewrites colour declarations inside an inline `style` value; other declarations pass through verbatim. */
function remapStyleAttribute(
  style: string,
  roleForProperty: (property: string) => ColourRole | null
): string {
  return style
    .split(';')
    .map((declaration) => {
      const colon = declaration.indexOf(':')
      if (colon <= 0) return declaration
      const property = declaration.slice(0, colon).trim().toLowerCase()
      const role = roleForProperty(property)
      if (role === null) return declaration
      const parsed = parseColour(declaration.slice(colon + 1))
      if (parsed === null) return declaration
      const replacement = remapColour(parsed, role)
      if (replacement === null) return declaration
      return `${declaration.slice(0, colon + 1)}${replacement}`
    })
    .join(';')
}

/**
 * Adapts a sanitized PlantUML/Graphviz SVG for display on a dark surface.
 * Colour attributes only (`fill`, `stroke`, `color`, `stop-color`, and the
 * same properties inside inline `style`), plus removal of the full-canvas
 * white background shape. Returns the input unchanged when it cannot be
 * parsed. See the module note for the measured palette and rules.
 */
export function adaptDiagramSvgForDark(svg: string): string {
  if (typeof svg !== 'string' || svg.length === 0) return svg
  const doc = parseSvgDocument(svg)
  if (doc === null) return svg
  const root = doc.documentElement

  const viewBox = parseViewBox(root)
  if (viewBox !== null) {
    for (const element of Array.from(root.getElementsByTagName('*'))) {
      if (isWhiteFullCanvasBackground(element, viewBox)) {
        element.remove()
      }
    }
  }

  const elements = Array.from(root.getElementsByTagName('*'))
  elements.push(root)
  for (const element of elements) {
    const tag = localTagName(element)
    const isText = TEXT_TAGS.has(tag)
    const roleForProperty = (property: string): ColourRole | null => {
      if (property === 'fill') return isText ? 'text' : 'shape'
      if (property === 'stroke') return 'stroke'
      if (property === 'color') return isText ? 'text' : 'stroke'
      if (property === 'stop-color') return 'shape'
      return null
    }

    const remapAttribute = (name: string, role: ColourRole): void => {
      const raw = element.getAttribute(name)
      if (raw === null) return
      const parsed = parseColour(raw)
      if (parsed === null) return
      const replacement = remapColour(parsed, role)
      if (replacement !== null) element.setAttribute(name, replacement)
    }

    remapAttribute('fill', isText ? 'text' : 'shape')
    remapAttribute('stroke', 'stroke')
    remapAttribute('color', isText ? 'text' : 'stroke')
    if (tag === 'stop') remapAttribute('stop-color', 'shape')

    const style = element.getAttribute('style')
    if (style?.includes(':')) {
      const remapped = remapStyleAttribute(style, roleForProperty)
      if (remapped !== style) element.setAttribute('style', remapped)
    }

    // Graphviz `svg_inline` text carries no fill at all: the SVG default is
    // black, which is invisible on a dark surface. Setting the adapted ink
    // is a colour change, not a new attribute kind. `<tspan>` is skipped —
    // it inherits its `<text>` parent's fill.
    if (
      tag === 'text' &&
      element.getAttribute('fill') === null &&
      element.getAttribute('color') === null &&
      ownFillColour(element) === null
    ) {
      element.setAttribute('fill', DARK_TEXT_FILL)
    }
  }

  return new XMLSerializer().serializeToString(root)
}
