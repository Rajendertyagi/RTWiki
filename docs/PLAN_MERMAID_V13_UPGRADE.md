# Superseded: Mermaid v13 Upgrade Plan

| Field | Value |
|---|---|
| Status | Superseded — historical planning record |
| Date | 2026-12-18 |
| Replacement | [RTWiki Diagram Studio — Visual-First Diagram System Plan](PLAN_DIAGRAM_STUDIO.md) |

## Direction change

The original plan treated Mermaid as RTWiki's primary diagram authoring model and proposed expanding the source editor and renderer around it.

The product direction has since changed to a **visual-first Diagram Studio**. New diagrams use a native, versioned, editable scene as their source of truth. Mermaid, PlantUML and Graphviz remain important for compatibility, source editing, import and export, but are no longer the canonical model for new visual documents.

The replacement plan includes:
- A full editable canvas and object model.
- An Excalidraw-first canvas-engine spike, with React Flow and React Konva as comparison/fallback candidates.
- Editable conversion for Mermaid v13 diagram families, with original source and conversion provenance preserved.
- Trusted-local Mermaid HTML labels, interactions and callbacks.
- RTWiki page links, backlinks, assets, autosave, revisions and backup integration.
- AI-assisted structured visual editing, advanced layouts, libraries, presentation and export.

## Implementation instruction

**Do not implement the M0–M9 phases in this superseded document.** Use [PLAN_DIAGRAM_STUDIO.md](PLAN_DIAGRAM_STUDIO.md) as the current roadmap. It defines D0–D10 and makes the canvas choice, document model and conversion architecture subject to explicit technical gates.

This file remains so existing links continue to resolve. Accepted ADRs are historical decision records and must be superseded through new ADRs when implementation changes their decisions. No application code or stored diagram content is changed by this documentation update.
