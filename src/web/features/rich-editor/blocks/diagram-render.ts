import { type MermaidRenderResult, type MermaidTheme, renderMermaidSvg } from './mermaid-render.js'
import { sanitizeDiagramSvg } from './svg-sanitize.js'

/**
 * Language dispatcher for diagram blocks (ADR-038 follow-up).
 *
 * Mermaid keeps its own pipeline untouched (`renderMermaidSvg`: fixed strict
 * config, serialized queue, sanitized output) — this module only routes to
 * it. PlantUML and Graphviz render through their standalone packages
 * (`@p10node/plantuml`, `@p10node/graphviz`: synchronous `render(source)`
 * returning `{ svg, width, height }`, throwing on undrawable source) and
 * their SVG goes through the same `sanitizeDiagramSvg` pass as Mermaid
 * output before it reaches the document. Failures resolve to the same
 * bounded result shape Mermaid uses — never thrown into the editor.
 *
 * The standalone packages are lazy-imported so neither lands in the initial
 * application chunk; only a block actually using that language pays for it.
 *
 * One drawing per block: `render()` (the first drawing) is used deliberately.
 * Both packages also export `renderEach` for sources holding several
 * `@startuml` blocks/graphs, and `toPng` for PNG export — noted as future
 * options, not wired in E2.
 */

export type DiagramLanguage = 'mermaid' | 'plantuml' | 'graphviz'

/** The shared result shape: one failure vocabulary for every language. */
export type DiagramRenderResult = MermaidRenderResult

const DIAGRAM_LANGUAGES: ReadonlySet<string> = new Set(['mermaid', 'plantuml', 'graphviz'])

/** Narrows an unknown stored prop value to a supported diagram language. */
export function isDiagramLanguage(value: unknown): value is DiagramLanguage {
  return typeof value === 'string' && DIAGRAM_LANGUAGES.has(value)
}

export async function renderDiagramSvg(
  language: DiagramLanguage,
  source: string,
  opts: {
    blockId: string
    theme: MermaidTheme
    blockType: 'diagram' | 'mindMap'
    /** Aborts a queued or in-flight render whose caller no longer wants it. */
    signal?: AbortSignal
  }
): Promise<MermaidRenderResult> {
  if (language === 'mermaid') {
    return renderMermaidSvg(source, opts)
  }
  // Same empty-source contract as Mermaid: a cleared block is a legitimate
  // in-progress state, not a render failure.
  if (source.trim().length === 0) {
    return { ok: false, code: 'empty_source' }
  }
  // The standalone renderers are synchronous and cannot abort mid-render;
  // honour the signal at the two points where it can still save the work.
  if (opts.signal?.aborted) {
    return { ok: false, code: 'cancelled' }
  }
  try {
    const svg =
      language === 'plantuml'
        ? (await import('@p10node/plantuml')).render(source).svg
        : (await import('@p10node/graphviz')).render(source).svg
    if (opts.signal?.aborted) {
      return { ok: false, code: 'cancelled' }
    }
    const clean = sanitizeDiagramSvg(svg)
    if (!clean) {
      return { ok: false, code: 'render_error' }
    }
    return { ok: true, svg: clean }
  } catch (err) {
    // Surface the renderer's own message as bounded, escaped display text
    // (callers render it as text, never HTML). Mermaid failures carry no
    // detail; this path is PlantUML/Graphviz only.
    const raw = err instanceof Error ? err.message.trim() : ''
    const detail = raw.length > 0 ? raw.slice(0, 300) : undefined
    return detail
      ? { ok: false, code: 'render_error', detail }
      : { ok: false, code: 'render_error' }
  }
}
