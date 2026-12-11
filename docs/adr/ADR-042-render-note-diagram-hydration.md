# ADR-042: Render Note Diagram Hydration

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (implemented on `feature/office-engine`, Track E6) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. [ADR-041](ADR-041-sandboxed-diagram-hydration.md) remains the HTML-preview frame record; this ADR covers the Render Note frame. |
| **Remains unchanged** | ADR-041 (inline-bootstrap delivery for HTML previews), ADR-039 (renderer choice, sanitizer pass, failure contract), ADR-038 (File Note viewer, CSP), the Render Note bridge protocol, frame CSP/sandbox, and the host-side Mermaid pipeline. No accepted ADR is edited in place. |

## Context

Render Note JSX output runs in an opaque-origin frame whose runtime is a
single local IIFE loaded by a nonce'd `<script src>`. JSX components can
emit `<pre className="plantuml">` / `<pre className="graphviz">` blocks
(or `pre > code.language-*`), but nothing in the frame drew them: they
stayed code text. The HTML preview frame solved the same problem by
inlining a diagram runtime into its bootstrap (ADR-041); the Render Note
frame already ships its runtime as one local asset, so the renderers can
be bundled straight into it.

## Decision

1. **DOM-class contract.** After JSX output renders or mutates, blocks
   matching `pre.plantuml`, `pre.graphviz`, or
   `pre > code.language-{plantuml,puml,graphviz,dot,gv}` are replaced with
   a wrapper carrying `data-rt-diagram-language` and the sanitized SVG.
   Failures become escaped-text error wrappers (`role="alert"`, generic
   title plus bounded renderer detail). Unknown blocks are untouched.

2. **Mermaid is excluded.** `pre.mermaid` blocks are left alone in the
   frame: RTWiki's Mermaid pipeline is host-side, and bundling Mermaid
   measured 5.3 MB raw in the HTML frame runtime (ADR-041). Mermaid
   diagrams in Render Notes remain a host-side concern, not a frame one.

3. **Static bundling, measured.** The PlantUML/Graphviz renderers and
   `sanitizeDiagramSvg` are bundled statically into the single frame IIFE
   (no dynamic import, no chunk URLs — the frame CSP allows only the
   nonce'd local runtime). Measured growth of
   `public/render-frame-runtime.js`: 222,249 B raw / 69,599 B gzip before,
   343,538 B raw / 114,337 B gzip after (+121,289 B raw, +44,738 B gzip —
   the same standalone packages as ADR-041's runtime).

4. **Observer, not one-shot.** A `MutationObserver` scoped to the render
   container hydrates diagrams that appear after React updates and
   disconnects on frame teardown. Replacement removes the `<pre>`, so the
   observer's own writes cannot loop.

5. **Sanitize invariant; no policy change.** Every SVG passes
   `sanitizeDiagramSvg` before insertion, exactly as on host surfaces.
   No CSP, sandbox, bridge, or network change: the frame gains no new
   origin and no new message types.

## Consequences

Easier: JSX notes can draw PlantUML/Graphviz diagrams with the same
contract as HTML previews, including diagrams mounted after first render.
Harder: the frame runtime grows by ~121 KB raw (~45 KB gzip) on every
Render Note load, and the observer must stay scoped and disconnect cleanly
so hydration can never fight React's own DOM ownership.

## Risks

Renderer fidelity differences from the reference implementations (the
standalone packages are the renderers of record in-frame, ADR-039);
observer churn on rapid re-renders (bounded by per-element hydration
tracking and replacement-removes-the-pre); bundle growth on future bumps
(re-measure per decision 3).

## Revisit Conditions

A measured need for Mermaid-in-frame hydration with an accepted bundle
trade-off, a gate failure on bump, a licence conflict, upstream
abandonment, or an owner decision to drop a language.
