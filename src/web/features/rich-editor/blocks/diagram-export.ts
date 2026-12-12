/**
 * Copy-SVG / Download-PNG for a rendered diagram block.
 *
 * Both actions work from the one sanitized SVG string the block already
 * holds, for every language: by the time an SVG reaches the block view it
 * has been through `sanitizeDiagramSvg`, so what is copied or rasterized is
 * exactly what is on screen — no second render, no second sanitizer pass.
 *
 * Failures reject; the caller owns the user-facing feedback and must never
 * let one reach the editor as a throw.
 */

/** Rasterization scale for Download PNG: the exported picture is 2x the drawing. */
export const DIAGRAM_PNG_SCALE = 2

/**
 * Size used when the sanitized SVG carries neither a usable `viewBox` nor
 * numeric `width`/`height` (the Mermaid `info` template is the known case:
 * the sanitizer removes its percentage width rather than inventing a size).
 * A raster needs *some* intrinsic size; these are the conventional replaced
 * -element defaults, named once here.
 */
const FALLBACK_WIDTH = 800
const FALLBACK_HEIGHT = 600

/**
 * The intrinsic size of a sanitized SVG string, for rasterizing it.
 *
 * Mirrors the sanitizer's own derivation (`svg-sanitize.ts`): a valid
 * `viewBox`'s width/height are the natural size. Without one, numeric
 * `width`/`height` attributes are used; a percentage is not a size and is
 * ignored. Anything else falls back to {@link FALLBACK_WIDTH} x
 * {@link FALLBACK_HEIGHT}.
 */
export function svgIntrinsicSize(svg: string): { width: number; height: number } {
  const viewBox =
    /viewBox\s*=\s*"([^"]*)"/.exec(svg)?.[1] ?? /viewBox\s*=\s*'([^']*)'/.exec(svg)?.[1]
  if (viewBox !== undefined) {
    const parts = viewBox
      .trim()
      .split(/[\s,]+/)
      .map(Number)
    if (
      parts.length === 4 &&
      parts.every((n) => Number.isFinite(n)) &&
      (parts[2] as number) > 0 &&
      (parts[3] as number) > 0
    ) {
      return { width: Math.round(parts[2] as number), height: Math.round(parts[3] as number) }
    }
  }
  const width = numericAttribute(svg, 'width')
  const height = numericAttribute(svg, 'height')
  if (width !== null && height !== null) return { width, height }
  return { width: FALLBACK_WIDTH, height: FALLBACK_HEIGHT }
}

function numericAttribute(svg: string, name: string): number | null {
  const raw = new RegExp(`${name}\\s*=\\s*"([^"]*)"`).exec(svg)?.[1]
  if (raw === undefined) return null
  const trimmed = raw.trim()
  if (trimmed.endsWith('%')) return null
  const value = Number.parseFloat(trimmed)
  return Number.isFinite(value) && value > 0 ? Math.round(value) : null
}

/**
 * The SVG as a standalone document: an `<img>` will not rasterize an SVG
 * blob whose root has no `xmlns` (viz-js `svg_inline` output carries none,
 * and the sanitizer preserves that), so the namespace is supplied when the
 * root `<svg>` tag lacks one.
 */
function withXmlns(svg: string): string {
  const rootTag = /<svg\b[^>]*>/.exec(svg)
  if (rootTag === null || rootTag[0].includes('xmlns=')) return svg
  const withNamespace = rootTag[0].replace('<svg', '<svg xmlns="http://www.w3.org/2000/svg"')
  return svg.slice(0, rootTag.index) + withNamespace + svg.slice(rootTag.index + rootTag[0].length)
}

/** Copies the sanitized SVG string to the clipboard. Rejects when the clipboard refuses. */
export async function copySvgToClipboard(svg: string): Promise<void> {
  await navigator.clipboard.writeText(svg)
}

/**
 * Rasterizes the sanitized SVG to a PNG download at {@link DIAGRAM_PNG_SCALE}:
 * SVG blob -> `Image` -> `<canvas>` -> `toBlob` -> download. Rejects on any
 * failure (image load, canvas, `toBlob` returning null) so the caller can
 * surface it; the object URL is always revoked.
 */
export async function downloadSvgAsPng(svg: string, filename: string): Promise<void> {
  const { width, height } = svgIntrinsicSize(svg)
  const blob = new Blob([withXmlns(svg)], { type: 'image/svg+xml;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  try {
    const image = await loadImage(url)
    const canvas = document.createElement('canvas')
    canvas.width = Math.max(1, Math.round(width * DIAGRAM_PNG_SCALE))
    canvas.height = Math.max(1, Math.round(height * DIAGRAM_PNG_SCALE))
    const context = canvas.getContext('2d')
    if (context === null) throw new Error('Canvas 2D context unavailable')
    context.drawImage(image, 0, 0, canvas.width, canvas.height)
    const png = await canvasToBlob(canvas)
    if (png === null) throw new Error('PNG encoding failed')
    const pngUrl = URL.createObjectURL(png)
    try {
      const anchor = document.createElement('a')
      anchor.href = pngUrl
      anchor.download = filename
      anchor.click()
    } finally {
      URL.revokeObjectURL(pngUrl)
    }
  } finally {
    URL.revokeObjectURL(url)
  }
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image()
    image.onload = () => resolve(image)
    image.onerror = () => reject(new Error('SVG image failed to load'))
    image.src = url
  })
}

function canvasToBlob(canvas: HTMLCanvasElement): Promise<Blob | null> {
  return new Promise((resolve) => {
    canvas.toBlob((blob) => resolve(blob), 'image/png')
  })
}
