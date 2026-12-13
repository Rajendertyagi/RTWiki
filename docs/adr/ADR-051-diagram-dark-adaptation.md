# ADR-051: Diagram Dark-Mode Adaptation (Display-Only SVG Recolour)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-12; implemented in Track J) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner |
| **Supersedes** | Nothing. This ADR records the Track J decision against ADR-038/ADR-047/ADR-049; accepted ADRs are not edited in place. |
| **Remains unchanged** | ADR-047/ADR-049 (inert frame previews keep their `@p10node/*` runtime and its white card), ADR-038 (dispatcher/sanitizer pipeline), ADR-046 (no main-app CSP change). |

## Context

Host PlantUML/Graphviz rendering moved to the official engines (Option B
Phases 1–2: `@viz-js/viz` worker, `@plantuml/core`). Neither engine's host
output is dark-ready by default: Graphviz `svg_inline` paints a white
full-canvas polygon with black ink, and PlantUML light output uses a fixed
light palette. In dark mode the hosts therefore sat on a white card
(`.lightSurface`), which read as a glaring white rectangle in an otherwise
dark page. The original Track J spec derived its palette from the retired
`@p10node/*` packages; the constants were re-measured from the official
engines' real output before implementation.

Measured defaults (2026-12-12, real renders):

- **Graphviz (`svg_inline`):** background `<polygon fill="white">` spanning
  the viewBox; text with **no** `fill` attribute (SVG default black);
  strokes/arrowheads `black`; default node fill `none`; user colours
  verbatim (`red`, `#ffe9a8`, `lightblue`); `fontcolor=white` becomes
  `fill="white"` on `<text>`.
- **PlantUML light (`dark:false`):** text `#000000`, ink stroke `#181818`
  (note path stroke included), class fill `#F1F1F1`, stereotype fills
  `#ADD1B2`/`#84BE84`, note fill `#FEFFDD`, visibility-marker stroke
  `#038048`, transparent canvas (no background rect).
- **PlantUML dark (`dark:true`, already passed by the dispatcher):**
  background rect `#1B1B1B`, text `#FFFFFF`, stroke `#E7E7E7`, class fill
  `#313139`, stereotype `#2E5233`, note `#714137`, visibility-marker
  stroke still `#038048`.

## Decision

1. **Display-only remap after sanitize.** `adaptDiagramSvgForDark`
   (`src/web/features/rich-editor/blocks/diagram-dark-adapt.ts`) runs in the
   dispatcher after `sanitizeDiagramSvg`, for PlantUML/Graphviz only, when
   the theme is dark. It never changes the diagram source or stored bytes.
2. **Measured palette mapping.** Known defaults map to the engine's own
   measured dark equivalents: text `#000000` → `#ffffff`, ink `#181818` /
   `black` strokes → `#e7e7e7`, class fill `#F1F1F1` / white shape fills →
   `#313139`. The full-canvas white background shape (PlantUML `<rect>`,
   Graphviz `<polygon>`) is removed.
3. **Element-awareness.** The same colour means different things by role:
   white `<text>` (a label on a coloured node) stays light; a white shape
   fill goes dark. Graphviz text with no `fill` (implicit black) gains the
   adapted ink fill.
4. **Luminance fallback for unknown colours.** Unknown light shape fills
   are darkened keeping hue/saturation (HSL lightness remapped into
   0.16–0.30); unknown dark text/stroke colours are lightened the same way
   (into 0.68–0.88).
5. **User colours preserved.** Saturated mid-tones (HSL saturation ≥ 0.55
   inside the mid-lightness band) are never remapped by the fallbacks —
   user red survives verbatim, as does PlantUML's `#038048` visibility-marker stroke.
6. **Idempotent.** Every output colour lies outside the band that would
   remap it again, so adapting adapted output (including the engine's own
   `dark:true` palette) is a no-op. Tested.
7. **Cache contract.** The dispatcher cache stores the sanitized
   pre-remap SVG keyed by `(language, theme, source)`; the remap runs on
   return, hit or miss. Remapped output is never cached under a
   theme-less key.
8. **White-card fallback.** Hosts apply `.lightSurface` only when the SVG
   still carries a white full-canvas background
   (`svgHasWhiteFullCanvasBackground`) — i.e. adaptation could not run.
   Adapted output sits directly on the app's dark surface.
9. **Mermaid unchanged** (it has its own dark theme and never enters this
   path). **Inert frame previews unchanged:** the `@p10node/*` runtime
   there keeps its white card; this ADR covers host surfaces only.
10. **Diagram page bar polish (same track):** the `Diagram language`
    selector shows only in edit mode (workspace edit bar; Rich Note block
    edit pane), never in a preview bar. The Diagram page card bar is one
    compact row: title + icons.

## Security

No `SECURITY.md` change: the sanitizer path is unchanged. The remap runs
strictly after `sanitizeDiagramSvg` on the parsed DOM and touches only
colour attributes (`fill`/`stroke`/`color`/`stop-color`, including inline
`style` colour declarations) plus removal of the background shape. It
introduces no elements, references or text, and no attributes other than
the adapted ink `fill` it sets on fill-less Graphviz `<text>` (decision 3);
it returns the input unchanged on parse failure — so nothing the sanitizer
excluded can re-enter, and no new execution or network surface exists.

## Consequences

Easier: PlantUML/Graphviz diagrams read natively on dark surfaces on both
host surfaces (Rich Note blocks and the Diagram page), with user-chosen
colours intact. Harder: the remap is a heuristic over unknown colours —
exotic user palettes may shift lightness (hue/saturation preserved), and
the measured constants must be re-derived if the engines change their
default palettes. Known limits: colours declared in `<style>` elements or
inherited from a parent group are not remapped (measured official output
uses inline attributes); known-palette mappings drop alpha; pale saturated
colours outside the mid-lightness band may still shift.

## Revisit Conditions

An engine release changing default colours, a native dark theme in
`@viz-js/viz`, or owner feedback that specific user colours must never
shift.
