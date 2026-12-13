# ADR-041: Sandboxed Diagram Hydration in HTML Previews

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (implemented on `feature/office-engine`, Track E5) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. [ADR-039](ADR-039-diagram-renderer-languages.md) remains the renderer-choice record; this ADR covers delivery of those renderers inside sandboxed preview frames. |
| **Remains unchanged** | ADR-038 (File Note viewer, CSP widening for `img-src blob:` only), ADR-039 (renderer choice, sanitizer pass, failure contract), ADR-032/035 preview sandbox and bridge semantics, and every CSP header, sandbox attribute, and preview route. No accepted ADR is edited in place. |

## Context

HTML previews run in an opaque-origin sandboxed iframe under two policies:
inert srcdoc previews under a nonce-only CSP, and authored previews served
from a transient route under a preview-only CSP
(`script-src 'unsafe-inline' https:` — no `'self'`, no `http:`). Neither
policy can load a same-origin script URL for diagram rendering, so the
PlantUML/Graphviz renderers from ADR-039 cannot be fetched by the frame.
The preview bootstrap script is already inlined into both documents under
exactly those policies, which makes it the one delivery channel both modes
share.

## Decision

1. **Inline-bootstrap delivery.** A small diagram runtime is built as a
   standalone IIFE (`vite.diagram-frame.config.ts`, mirroring the Render
   Note frame runtime build), generated into
   `src/web/features/html/diagram-runtime-source.ts` by
   `scripts/build-diagram-runtime.ts`, and appended to the existing
   bootstrap script in `preview-document.ts`. Both preview modes therefore
   carry it inside the script element their CSP already allows (nonce'd
   inline in inert mode, `'unsafe-inline'` in authored mode). **No CSP
   header, sandbox attribute, or server route changes.**

2. **Hydration contract.** After `DOMContentLoaded`, the runtime replaces
   `pre.plantuml`, `pre.graphviz`, and
   `pre > code.language-{plantuml,puml,graphviz,dot,gv}` blocks with a
   wrapper carrying `data-rt-diagram-language` and the sanitized SVG.
   Failures replace the block with an escaped-text error (generic title
   plus bounded renderer detail). Unknown blocks are untouched, and
   authored scripts/handlers are never modified. The frame gains no bridge
   and no network access.

3. **Sanitize invariant.** Every SVG the runtime inserts passes the same
   `sanitizeDiagramSvg` as the host surfaces (ADR-039) before it reaches
   the document. Renderer output is never inserted unsanitized, and error
   text is inserted as text, never markup.

4. **Mermaid is not bundled into the frame runtime.** Measured: inlining
   the full Mermaid package produced a 5,337,090-byte IIFE (1,526.52 kB
   gzip), which would blow the authored-preview stored size cap and tax
   every inert rebuild. `pre.mermaid` blocks therefore stay ordinary code
   blocks in HTML previews, exactly as before E5. The shipped runtime
   (PlantUML + Graphviz + sanitizer) measures **120,792 bytes raw /
   44,879 bytes gzip**, and a minimal preview document grows by that amount
   (126,620 bytes raw with the runtime inlined).

5. **Two frame surfaces, one now.** This ADR covers the HTML preview frame
   (inert srcdoc and authored route). The Render Note frame follows the
   same inline-bootstrap pattern as a later phase (E6); nothing here
   pre-empts its separate runtime measurement.

## Consequences

Easier: PlantUML/Graphviz blocks in authored HTML pages draw as diagrams
in both preview modes with no policy change and no new network origin.
Harder: every preview document grows by ~121 KB raw (~45 KB gzip), and an
authored document already near the 2 MB stored-preview cap can exceed it
once the runtime is inlined — that failure surfaces through the existing
preview error path rather than silently.

## Risks

Bundle growth on renderer bumps (re-measure per the build script output);
the stored-preview cap interaction above for near-cap authored documents;
frame-runtime divergence from the host dispatcher (mitigated by sharing
`sanitizeDiagramSvg` and the same standalone packages, with the Mermaid
exclusion recorded in decision 4).

## Revisit Conditions

Phase E6 (Render Note frame), a measured need for Mermaid-in-HTML
hydration with an accepted bundle/cap trade-off, a gate failure on bump,
or an owner decision to drop a language.
