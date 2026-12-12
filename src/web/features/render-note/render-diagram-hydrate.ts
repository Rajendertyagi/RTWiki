import { type DiagramLanguage, renderDiagramSvg } from '../rich-editor/blocks/diagram-render.js'
import type { MermaidRenderResult, MermaidTheme } from '../rich-editor/blocks/mermaid-render.js'

/**
 * Diagram hydration for host-side surfaces (ADR-042 contract, ADR-048 host
 * mount, ADR-049 official dispatcher).
 *
 * JSX output may contain `pre.plantuml` / `pre.graphviz` / `pre.mermaid`
 * blocks (class on the `<pre>` itself, or `pre > code.language-*`). Those are
 * replaced with a wrapper carrying `data-rt-diagram-language` and the
 * sanitized SVG from the official dispatcher (`renderDiagramSvg`:
 * Graphviz worker, PlantUML official engine, Mermaid pipeline, cache,
 * sanitizer) — the same seam every other host surface uses. The inert
 * File Note preview keeps its own inline `@p10node` frame runtime
 * (`diagram-frame-runtime.ts`, ADR-047/ADR-049): this module is host-side
 * only and never runs inside the sandboxed frame. Unknown blocks are
 * untouched.
 *
 * A MutationObserver scoped to the container (not one-shot) hydrates
 * diagrams that appear after React updates (or, for an authored HTML
 * preview frame, after authored scripts mutate the frame document); the
 * caller disconnects it on unmount/navigation. Replacement removes the
 * `<pre>`, so the observer's own writes cannot loop.
 *
 * Theme: PlantUML/Mermaid output is theme-dependent, so the caller passes
 * the current colour scheme in. A theme change re-hydrates: the wrapper
 * keeps its source/language/blockId in a WeakMap (never in the DOM, so the
 * wrapper contract is unchanged), and a scan under a new theme re-renders
 * wrappers recorded under the old one. Render Note callers restart the
 * observer on theme change (see `render-mount.tsx`); authored previews
 * rebuild their srcdoc on theme change and re-hydrate on the new load.
 */

export type DiagramHydrationRender = (
  language: DiagramLanguage,
  source: string,
  opts: {
    blockId: string
    theme: MermaidTheme
    blockType: 'diagram'
    signal: AbortSignal
  }
) => Promise<MermaidRenderResult>

export interface DiagramHydrationOptions {
  /** Current colour scheme, passed straight to the dispatcher. */
  theme?: MermaidTheme
  /** Renderer seam; defaults to the official dispatcher. */
  render?: DiagramHydrationRender
}

const LANGUAGE_BY_CODE_CLASS: Readonly<Record<string, DiagramLanguage>> = {
  'language-plantuml': 'plantuml',
  'language-puml': 'plantuml',
  'language-graphviz': 'graphviz',
  'language-dot': 'graphviz',
  'language-gv': 'graphviz',
  'language-mermaid': 'mermaid'
}

const DIAGRAM_PRE_SELECTOR =
  'pre.plantuml, pre.graphviz, pre.mermaid, pre > code.language-plantuml, pre > code.language-puml, pre > code.language-graphviz, pre > code.language-dot, pre > code.language-gv, pre > code.language-mermaid'

function diagramLanguageForPre(pre: Element): DiagramLanguage | null {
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

/** `<pre>` elements already claimed by a hydration (pending or replaced). */
const handledPres = new WeakSet<Element>()

/** Stable, unique render id per `<pre>` element (Mermaid ids derive from it). */
const blockIdByPre = new WeakMap<Element, string>()
let nextBlockSeq = 0

function blockIdForPre(pre: Element): string {
  const existing = blockIdByPre.get(pre)
  if (existing !== undefined) return existing
  nextBlockSeq += 1
  const blockId = `diagram-hydrate-${nextBlockSeq}`
  blockIdByPre.set(pre, blockId)
  return blockId
}

interface WrapperInfo {
  language: DiagramLanguage
  source: string
  blockId: string
  /** Theme the wrapper's current content was rendered (or attempted) under. */
  theme: MermaidTheme
  /** Theme a render is currently in flight for, or null. */
  pendingTheme: MermaidTheme | null
  controller: AbortController | null
}

/** Source/language/blockId per wrapper, for theme-change re-hydration. */
const wrapperInfo = new WeakMap<Element, WrapperInfo>()

/** Wrappers with a render in flight, so disconnect can abort exactly those. */
const liveWrappers = new Set<Element>()

async function renderIntoWrapper(
  wrapper: Element,
  info: WrapperInfo,
  theme: MermaidTheme,
  renderFn: DiagramHydrationRender
): Promise<void> {
  if (info.pendingTheme === theme) return
  info.controller?.abort()
  const controller = new AbortController()
  info.controller = controller
  info.pendingTheme = theme
  liveWrappers.add(wrapper)
  try {
    const result = await renderFn(info.language, info.source, {
      blockId: info.blockId,
      theme,
      blockType: 'diagram',
      signal: controller.signal
    })
    if (controller.signal.aborted) return
    if (result.ok) {
      wrapper.removeAttribute('role')
      wrapper.innerHTML = result.svg
      info.theme = theme
      return
    }
    // A cancelled render was superseded or disconnected: not a failure, and
    // it must not blank a diagram that is on its way.
    if (result.code === 'cancelled') return
    const rawDetail = result.code === 'empty_source' ? undefined : result.detail
    const detail = rawDetail?.trim().slice(0, 300)
    wrapper.textContent = detail ? `Diagram error: ${detail}` : 'Diagram error'
    wrapper.setAttribute('role', 'alert')
    info.theme = theme
  } catch {
    if (controller.signal.aborted) return
    wrapper.textContent = 'Diagram error'
    wrapper.setAttribute('role', 'alert')
    info.theme = theme
  } finally {
    if (info.controller === controller) {
      info.controller = null
      info.pendingTheme = null
      liveWrappers.delete(wrapper)
    }
  }
}

/**
 * Hydrates every diagram `<pre>` under `container` (an element, or a whole
 * document such as an authored preview frame's) and re-renders wrappers
 * recorded under a different theme. Safe to call repeatedly: claimed
 * `<pre>` elements and in-flight/same-theme wrappers are skipped.
 */
export function hydrateDiagrams(
  container: Element | Document,
  options: DiagramHydrationOptions = {}
): void {
  const theme = options.theme ?? 'default'
  const renderFn = options.render ?? renderDiagramSvg

  const pres = new Set<Element>()
  const matches = container.querySelectorAll(DIAGRAM_PRE_SELECTOR)
  matches.forEach((el) => {
    const pre = el.tagName === 'PRE' ? el : el.closest('pre')
    if (pre) pres.add(pre)
  })
  pres.forEach((pre) => {
    if (handledPres.has(pre)) return
    handledPres.add(pre)
    const language = diagramLanguageForPre(pre)
    if (language === null) return
    const source = pre.textContent ?? ''
    const doc = pre.ownerDocument ?? document
    const wrapper = doc.createElement('div')
    wrapper.setAttribute('data-rt-diagram-language', language)
    const info: WrapperInfo = {
      language,
      source,
      blockId: blockIdForPre(pre),
      theme,
      pendingTheme: null,
      controller: null
    }
    wrapperInfo.set(wrapper, info)
    pre.replaceWith(wrapper)
    void renderIntoWrapper(wrapper, info, theme, renderFn)
  })

  // Theme change: wrappers already replaced keep their source in the
  // WeakMap above, so a scan under a new theme re-renders them in place.
  container.querySelectorAll('[data-rt-diagram-language]').forEach((wrapper) => {
    const info = wrapperInfo.get(wrapper)
    if (info === undefined) return
    if (info.theme !== theme && info.pendingTheme !== theme) {
      void renderIntoWrapper(wrapper, info, theme, renderFn)
    }
  })
}

/**
 * Starts observing `container` for diagram blocks and hydrates any already
 * present. Returns the disconnect function for unmount/navigation cleanup;
 * disconnecting also aborts renders still in flight for this container.
 */
export function startDiagramHydrationObserver(
  container: Element | Document,
  options: DiagramHydrationOptions = {}
): () => void {
  const theme = options.theme ?? 'default'
  const renderFn = options.render ?? renderDiagramSvg
  const doc =
    container.nodeType === Node.DOCUMENT_NODE ? (container as Document) : container.ownerDocument
  const ObserverCtor = doc?.defaultView?.MutationObserver ?? MutationObserver
  const observer = new ObserverCtor(() => hydrateDiagrams(container, { theme, render: renderFn }))
  observer.observe(container, { childList: true, subtree: true, characterData: true })
  hydrateDiagrams(container, { theme, render: renderFn })
  return () => {
    observer.disconnect()
    for (const wrapper of [...liveWrappers]) {
      try {
        if (container.contains(wrapper)) wrapperInfo.get(wrapper)?.controller?.abort()
      } catch {
        wrapperInfo.get(wrapper)?.controller?.abort()
      }
    }
  }
}

/** Render Note entry point (ADR-042 contract, ADR-049 dispatcher). */
export function hydrateRenderDiagrams(container: Element, theme: MermaidTheme = 'default'): void {
  hydrateDiagrams(container, { theme })
}

/** Render Note observer entry point; disconnect on unmount/theme change. */
export function startRenderDiagramObserver(
  container: Element,
  theme: MermaidTheme = 'default'
): () => void {
  return startDiagramHydrationObserver(container, { theme })
}
