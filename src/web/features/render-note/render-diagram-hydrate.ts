import { render as renderGraphviz } from '@p10node/graphviz'
import { render as renderPlantuml } from '@p10node/plantuml'
import { sanitizeDiagramSvg } from '../rich-editor/blocks/svg-sanitize.js'

/**
 * Diagram hydration for main-app Render Note output (ADR-042 contract,
 * ADR-048 host mount).
 *
 * JSX output may contain `pre.plantuml` / `pre.graphviz` blocks (class on the
 * `<pre>` itself, or `pre > code.language-*`). Those are replaced with a
 * wrapper carrying `data-rt-diagram-language` and the sanitized SVG from the
 * standalone renderers — the same synchronous p10node path the retired frame
 * runtime used, now running host-side. `pre.mermaid` is deliberately left
 * alone: RTWiki's Mermaid pipeline is host-side elsewhere, and bundling
 * Mermaid here measured 5.3 MB in the old frame runtimes (ADR-041). Unknown
 * blocks are untouched.
 *
 * A MutationObserver scoped to the mount container (not one-shot) hydrates
 * diagrams that appear after React updates; the caller disconnects it on
 * unmount. Replacement removes the `<pre>`, so the observer's own writes
 * cannot loop.
 */
type DiagramLanguage = 'plantuml' | 'graphviz'

const LANGUAGE_BY_CODE_CLASS: Readonly<Record<string, DiagramLanguage>> = {
  'language-plantuml': 'plantuml',
  'language-puml': 'plantuml',
  'language-graphviz': 'graphviz',
  'language-dot': 'graphviz',
  'language-gv': 'graphviz'
}

function diagramLanguageForPre(pre: Element): DiagramLanguage | null {
  if (pre.classList.contains('plantuml')) return 'plantuml'
  if (pre.classList.contains('graphviz')) return 'graphviz'
  const code = pre.querySelector('code')
  if (code === null) return null
  for (const cls of Array.from(code.classList)) {
    const language = LANGUAGE_BY_CODE_CLASS[cls]
    if (language !== undefined) return language
  }
  return null
}

const hydratedPres = new WeakSet<Element>()

function hydrateDiagramPre(pre: Element, language: DiagramLanguage): void {
  const source = pre.textContent ?? ''
  const wrapper = document.createElement('div')
  wrapper.setAttribute('data-rt-diagram-language', language)
  try {
    const svg = language === 'plantuml' ? renderPlantuml(source).svg : renderGraphviz(source).svg
    const clean = sanitizeDiagramSvg(svg)
    if (!clean) throw new Error('render_error')
    wrapper.innerHTML = clean
  } catch (err) {
    const raw = err instanceof Error ? err.message.trim() : ''
    const detail = raw.length > 0 ? raw.slice(0, 300) : ''
    wrapper.textContent = detail ? `Diagram error: ${detail}` : 'Diagram error'
    wrapper.setAttribute('role', 'alert')
  }
  pre.replaceWith(wrapper)
}

export function hydrateRenderDiagrams(container: Element): void {
  const pres = new Set<Element>()
  const matches = container.querySelectorAll(
    'pre.plantuml, pre.graphviz, pre > code.language-plantuml, pre > code.language-puml, pre > code.language-graphviz, pre > code.language-dot, pre > code.language-gv'
  )
  matches.forEach((el) => {
    const pre = el.tagName === 'PRE' ? el : el.closest('pre')
    if (pre) pres.add(pre)
  })
  pres.forEach((pre) => {
    if (hydratedPres.has(pre)) return
    hydratedPres.add(pre)
    const language = diagramLanguageForPre(pre)
    if (language !== null) hydrateDiagramPre(pre, language)
  })
}

/**
 * Starts observing `container` for diagram blocks and hydrates any already
 * present. Returns the disconnect function for unmount cleanup.
 */
export function startRenderDiagramObserver(container: Element): () => void {
  const observer = new MutationObserver(() => hydrateRenderDiagrams(container))
  observer.observe(container, { childList: true, subtree: true, characterData: true })
  hydrateRenderDiagrams(container)
  return () => observer.disconnect()
}
