import { render as renderGraphviz } from '@p10node/graphviz'
import { render as renderPlantuml } from '@p10node/plantuml'
import { sanitizeDiagramSvg } from '../rich-editor/blocks/svg-sanitize.js'

/**
 * Diagram hydration inside the sandboxed HTML preview frame (E5, ADR-041).
 *
 * Built as a standalone IIFE (vite.diagram-frame.config.ts), inlined into the
 * preview bootstrap script by `preview-document.ts`, and run in the frame's
 * opaque origin. It adds no bridge and no network access: PlantUML/Graphviz
 * render through their standalone packages, Mermaid through RTWiki's own
 * `renderMermaidSvg`, and every SVG passes `sanitizeDiagramSvg` before it
 * reaches the document — the same dispatcher logic as the host surfaces,
 * bundled for a frame that cannot load same-origin script URLs under either
 * preview CSP.
 *
 * Contract: `pre.plantuml`, `pre.graphviz`, and
 * `pre > code.language-{plantuml,puml,graphviz,dot,gv}` blocks are replaced
 * with a wrapper carrying `data-rt-diagram-language` and the sanitized SVG.
 * Failures replace the block with an escaped-text error (generic title plus
 * bounded renderer detail). Unknown blocks are left untouched, and authored
 * scripts/handlers are never modified.
 *
 * A MutationObserver scoped to `document.body` re-scans after the initial
 * hydration, so diagram blocks injected later (for example by a script that
 * runs in this frame) hydrate too. A WeakSet claims each `<pre>` before its
 * async render starts, so a rescan cannot double-process an entry already
 * in flight (the same guard as the host runtime's `handledPres`). The
 * observer disconnects on page hide/unload; replacement removes the
 * `<pre>`, so the observer's own writes cannot loop.
 *
 * Mermaid is deliberately **not** bundled here: inlining the full Mermaid
 * package measured 5.3 MB raw, which would blow the authored-preview stored
 * size cap and tax every inert rebuild. `pre.mermaid` blocks therefore stay
 * ordinary code blocks in HTML previews, exactly as before E5.
 */

type FrameLanguage = 'mermaid' | 'plantuml' | 'graphviz'

const LANGUAGE_BY_CODE_CLASS: Readonly<Record<string, FrameLanguage>> = {
  'language-plantuml': 'plantuml',
  'language-puml': 'plantuml',
  'language-graphviz': 'graphviz',
  'language-dot': 'graphviz',
  'language-gv': 'graphviz',
  'language-mermaid': 'mermaid'
}

function languageForPre(pre: Element): FrameLanguage | null {
  if (pre.classList.contains('plantuml')) return 'plantuml'
  if (pre.classList.contains('graphviz')) return 'graphviz'
  if (pre.classList.contains('mermaid')) return 'mermaid'
  const code = pre.querySelector('code')
  if (code === null) return null
  for (const cls of Array.from(code.classList)) {
    const language = LANGUAGE_BY_CODE_CLASS[cls]
    if (language !== undefined) return language
  }
  return null
}

async function renderOne(
  language: Exclude<FrameLanguage, 'mermaid'>,
  source: string
): Promise<string> {
  const svg = language === 'plantuml' ? renderPlantuml(source).svg : renderGraphviz(source).svg
  const clean = sanitizeDiagramSvg(svg)
  if (!clean) throw new Error('render_error')
  return clean
}

async function hydrateOne(pre: Element, language: FrameLanguage): Promise<void> {
  // Mermaid is not bundled into the frame runtime (see header): a
  // `pre.mermaid` block stays an ordinary code block, as before E5.
  if (language === 'mermaid') return
  const source = pre.textContent ?? ''
  const wrapper = document.createElement('div')
  wrapper.setAttribute('data-rt-diagram-language', language)
  try {
    wrapper.innerHTML = await renderOne(language, source)
  } catch (err) {
    const raw = err instanceof Error ? err.message.trim() : ''
    const detail = raw.length > 0 ? raw.slice(0, 300) : ''
    wrapper.textContent = detail ? `Diagram error: ${detail}` : 'Diagram error'
    wrapper.setAttribute('role', 'alert')
  }
  pre.replaceWith(wrapper)
}

/** `<pre>` elements already claimed by a hydration (pending or replaced). */
const handledPres = new WeakSet<Element>()

let observer: MutationObserver | null = null

function hydrate(): void {
  const pres = new Set<Element>()
  const matches = document.querySelectorAll(
    'pre.plantuml, pre.graphviz, pre.mermaid, pre > code.language-plantuml, pre > code.language-puml, pre > code.language-graphviz, pre > code.language-dot, pre > code.language-gv, pre > code.language-mermaid'
  )
  matches.forEach((el) => {
    const pre = el.tagName === 'PRE' ? el : el.closest('pre')
    if (pre) pres.add(pre)
  })
  pres.forEach((pre) => {
    if (handledPres.has(pre)) return
    handledPres.add(pre)
    const language = languageForPre(pre)
    if (language !== null) void hydrateOne(pre, language)
  })
}

function startObserving(): void {
  hydrate()
  const root = document.body ?? document.documentElement
  if (root === null || typeof MutationObserver === 'undefined') return
  observer = new MutationObserver(() => hydrate())
  observer.observe(root, { childList: true, subtree: true, characterData: true })
  const disconnect = (): void => {
    observer?.disconnect()
    observer = null
  }
  window.addEventListener('pagehide', disconnect)
  window.addEventListener('beforeunload', disconnect)
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', startObserving)
} else {
  startObserving()
}
