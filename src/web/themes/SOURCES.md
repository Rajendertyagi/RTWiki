# Theme sources and licenses

Themes in this folder are compact `schemaVersion: 1` colour data (ADR-054).
Their source scales, authors and licenses are recorded here for attribution.

## default ("Studio Blue")

- **Source:** official Tailwind CSS colour scales — Slate for the `gray`/`dark`
  surface tuples and Blue for the primary accent tuple.
- **Upstream project:** https://tailwindcss.com/docs/colors
- **License:** MIT (https://github.com/tailwindlabs/tailwindcss/blob/main/LICENSE)
- **Attribution:** shade values copied verbatim from the Tailwind Slate and
  Blue scales; every `dark` step is an official Slate shade (100–950, with
  `dark[6..9]` = Slate 700/800/900/950 per ADR-056).

## classic-indigo ("Classic Indigo")

- **Source:** Mantine 9 built-in Open Color `gray`/`dark` surfaces and built-in
  `indigo` (light) / `cyan` (dark) accent palettes — no `colors` override in
  JSON; surfaces resolve from Mantine `DEFAULT_THEME` via deep merge.
- **Upstream project:** https://mantine.dev/theming/colors/
- **License:** MIT (https://github.com/mantinedev/mantine/blob/master/LICENSE)
- **Attribution:** zero custom hexes; the server-side fallback tuples in
  `src/web/theme/tokens.ts` are copied verbatim from Mantine `DEFAULT_THEME`
  and parity-tested against it.

## warm-stone ("Warm Stone")

- **Source:** official Tailwind CSS Stone scale for the `gray`/`dark` surface
  tuples (verbatim 50–900) and Mantine built-in `teal` for the primary accent
  (no custom accent tuple).
- **Upstream projects:** https://tailwindcss.com/docs/colors ;
  https://mantine.dev/theming/colors/
- **License:** MIT (Tailwind CSS and Mantine, links above)
- **Attribution:** Stone shade values copied verbatim; every `dark` step is an
  official Stone shade (`dark[6..9]` = Stone 700/800/900/950 per ADR-056).

## mono-zinc ("Mono Zinc")

- **Source:** official Tailwind CSS Zinc scale for the `gray`/`dark` surface
  tuples and the `zinc` accent tuple (verbatim 50–900).
- **Upstream project:** https://tailwindcss.com/docs/colors
- **License:** MIT (https://github.com/tailwindlabs/tailwindcss/blob/main/LICENSE)
- **Attribution:** Zinc shade values copied verbatim; every `dark` step is an
  official Zinc shade (`dark[6..9]` = Zinc 700/800/900/950 per ADR-056).

## catppuccin ("Catppuccin")

- **Source:** official Catppuccin palette v1.8.0 — Latte for the light surface
  tuple and Mocha for the dark surface tuple (Crust → Mantle → Base →
  Surface0 as rail → chrome → canvas → floating), plus Mantine built-in
  `violet` for the primary accent (no custom accent tuple).
- **Upstream projects:** https://github.com/catppuccin/palette ;
  https://mantine.dev/theming/colors/
- **License:** MIT (Catppuccin and Mantine, links above)
- **Attribution:** named Catppuccin colours mapped to Mantine tuple indices;
  the light canvas is declared as Latte Base `#eff1f5` (ADR-056). The id
  `catppuccin` was a retired tweakcn theme in Phase 2 and was re-added as this
  native theme on 2026-12-14 (an old database selecting it now loads the new
  theme instead of falling back to `default`).

## Mapping rule

Every shade comes from a Mantine built-in, official Tailwind, or official
Catppuccin palette. There are no custom dark steps. The former tweakcn-sourced
themes (`pastel-dreams`, `vercel`, and the old `catppuccin`) were removed in
Phase 2; tweakcn is no longer a source for any shipped theme.
