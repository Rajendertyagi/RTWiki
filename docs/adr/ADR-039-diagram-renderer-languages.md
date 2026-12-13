# ADR-039: PlantUML and Graphviz Diagram Languages

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (implemented on `feature/office-engine`, Track E1) |
| **Date** | 2026-12-11 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. [ADR-038](ADR-038-office-engine-file-note-viewer.md) remains the File Note viewer record; this ADR records the `@p10node/office-engine` 0.21.0 → 0.21.1 bump (2026-12-11, ADR-038 decision-6 gate rerun passing) without editing ADR-038 in place. |
| **Remains unchanged** | ADR-038 decisions 1–6 (viewer choice, CSP, bundle acceptance, scope, link neutralization, bump gate) except the recorded pin version; the Mermaid pipeline (`mermaid@12.3.0`, `securityLevel: 'strict'`, `htmlLabels: false`, sanitized SVG); ADR-027/016/015/013/014/023/005/024 as recorded in ADR-038. No accepted ADR is edited in place. |

## Context

The Rich diagram block rendered Mermaid only. PlantUML and Graphviz DOT are
the other two diagram languages users routinely paste into notes, and the
p10node standalone packages render both to SVG in the browser with no Java,
no WASM, no server, and no runtime dependencies (MIT). They expose the same
synchronous `render(source)` shape, which fits the existing block view's
render contract without a second pipeline.

## Decision

1. **Adopt `@p10node/plantuml@0.21.1` and `@p10node/graphviz@0.21.0`,
   exact-pinned, as RTWiki's renderers for PlantUML and Graphviz DOT in the
   Rich diagram block.** Mermaid stays on RTWiki's existing `mermaid@12.3.0`
   hardened pipeline (`securityLevel: 'strict'`, `htmlLabels: false`,
   sanitized SVG) and is **not** replaced; there is no second Mermaid
   configuration. Both new packages are MIT with zero runtime dependencies,
   and their licences ship in the portable build (`scripts/copy-viewer-assets.ts`,
   `NOTICE`).

2. **The diagram block gains a `language` prop (default `'mermaid'`) in its
   BlockNote propSchema** — on both the `diagram` spec and the read-only
   `mindMap` alias, which reads the prop if present. No migration: BlockNote
   prop defaults cover old documents, which render unchanged as Mermaid.

3. **All renderer output passes the existing `sanitizeDiagramSvg` before
   reaching the document**, exactly like Mermaid output. The standalone
   packages are lazy-imported by the dispatcher
   (`blocks/diagram-render.ts`), so they stay out of the initial chunk and
   only a block actually using that language pays for them.

4. **The failure contract reuses the Mermaid result shape**
   (`empty_source` / `render_error` / `parse_error` / `cancelled`): blank
   source is `empty_source` before any parser runs, renderer failures are
   `render_error`, and rendering never throws into the editor.

5. **Recorded bump:** `@p10node/office-engine` was bumped 0.21.0 → 0.21.1 on
   2026-12-11 with the ADR-038 decision-6 gate rerun passing (typecheck,
   lint/format, full unit suite, rebuilt bundle measurements within the
   accepted thresholds, and the File Note Playwright spec green). This
   reconciles ADR-038's recorded pin without editing ADR-038 in place;
   ADR-038 remains the viewer record.

6. **Scope: the Rich diagram block only.** The Diagram page surfaces
   (visual-pages schema has no `language` field yet) are a follow-up
   (Phase E2) requiring an optional `language` field in the visual page
   block schema. No claim is made that PlantUML/Graphviz support is
   complete in every surface.

## Consequences

Easier: two more diagram languages in notes through the same block, the
same sanitizer, and the same failure contract — inserting, editing,
switching language, and reloading all behave as they already did for
Mermaid. Harder: two more pre-1.0 exact-pinned dependencies to re-gate on
every bump, and a new persisted block prop whose switching semantics
(source text is kept verbatim across a switch) are now part of the
document contract.

## Risks

Pre-1.0 API churn and bus factor (mitigated by exact pins and the single
dispatcher seam in `blocks/diagram-render.ts`); fidelity differences from
the reference PlantUML/Graphviz implementations — these standalone packages
are RTWiki's renderers of record for the two languages in-block, not the
Java/WASM originals; hostile source markup is contained by the shared
`sanitizeDiagramSvg` pass, the same defence-in-depth Mermaid output gets.

## Revisit Conditions

Phase E2 (Diagram page `language` field), a gate failure on bump, a licence
conflict, upstream abandonment, or an owner decision to drop a language.
