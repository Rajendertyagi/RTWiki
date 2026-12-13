# ADR-040: Diagram Languages on Visual Pages

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (implemented on `feature/office-engine`, Track E2) |
| **Date** | 2026-12-11 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. [ADR-039](ADR-039-diagram-renderer-languages.md) remains the renderer-choice record for the Rich diagram block; this ADR extends the same languages to the dedicated Diagram page. |
| **Remains unchanged** | ADR-039 (renderer choice, sanitizer pass, failure contract, lazy loading); ADR-038 (File Note viewer, CSP, bundle acceptance); the visual-page v1/v2 storage versions and the no-migration rule. No accepted ADR is edited in place. |

## Context

ADR-039 added PlantUML and Graphviz to the Rich diagram block behind a
`language` block prop. The dedicated Diagram page (`visual-pages`) still
rendered every block as Mermaid through a direct `renderMermaidSvg` call,
with no per-block language in its stored JSON. The page content is opaque
JSON in an unconstrained TEXT column, so a new optional field needs no
database migration — the same trick the v1→v2 block list already relies on.

## Decision

1. **Optional `language` field on visual-page blocks.** The v2 block schema
   gains `language: z.enum(['mermaid', 'plantuml', 'graphviz']).optional()`
   with **no zod default**. Normalisation on read maps a missing value to
   `'mermaid'` where `NormalisedVisualPage` is produced; serialisation omits
   `mermaid` and writes only `plantuml`/`graphviz`, so existing Mermaid
   pages round-trip byte-identically. No DB migration.

2. **Per-surface dispatch through the one dispatcher.** The Diagram page
   workspace, canvas, and live preview render via
   `renderDiagramSvg(language, …)` (ADR-039) instead of calling
   `renderMermaidSvg` directly; the live render key carries block id +
   language. Mermaid blocks keep the exact existing pipeline. The per-block
   language selector lives in one place only — the block card's bar — and
   switching keeps the source text verbatim.

3. **Light-surface rule for dark mode.** Neither standalone renderer has a
   dark theme; both draw dark-on-transparent for a light surface. In dark
   mode, non-Mermaid SVG hosts in both the Diagram page canvas and the Rich
   diagram block sit on a white card (scoped CSS class, non-Mermaid
   renderings only). Mermaid theming is unchanged. Fixed-dimension renderer
   SVG is capped with scoped `svg { max-width: 100%; height: auto; }` so
   wide diagrams fit their container instead of clipping.

4. **Error detail surfacing.** The shared failure result gains an optional
   bounded `detail` string (Mermaid path unchanged, never set there).
   PlantUML/Graphviz renderer errors capture the renderer's message trimmed
   to ~300 chars and surface it as escaped text beside the generic error
   title in the block and Diagram page card error UI — never as HTML.

5. **Scope: E2 only.** This covers the dedicated Diagram page. Markdown
   hydration, File Note diagram preview, HTML-page and Render Note surfaces
   are later phases (E3+) and are not claimed here.

## Consequences

Easier: one language model (`mermaid` default, omitted on write) now spans
both diagram surfaces, with the same sanitizer, failure contract, and
starter sources. Harder: the visual-page JSON gains a third optional field
whose omit-when-Mermaid rule must be preserved by every future writer, and
dark-mode contrast for the two standalone renderers is now a CSS
responsibility of both surfaces.

## Risks

Pre-1.0 renderer churn (mitigated by exact pins and the single dispatcher
seam, ADR-039); a stored `language` value from a newer build read by an
older one fails schema validation and shows the contained parse error
rather than rendering wrongly; light-surface styling must stay scoped to
non-Mermaid hosts or Mermaid's dark theming regresses.

## Revisit Conditions

Phase E3+ (other surfaces), a gate failure on bump, a licence conflict,
upstream abandonment, or an owner decision to drop a language.
