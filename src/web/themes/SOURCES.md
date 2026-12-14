# Theme sources and licenses

Themes in this folder are compact `schemaVersion: 1` colour data (ADR-054).
Their source scales, authors and licenses are recorded here for attribution.

## default ("Studio Blue")

- **Source:** official Tailwind CSS colour scales — Slate for the `gray`/`dark`
  surface tuples and Blue for the primary accent tuple.
- **Upstream project:** https://tailwindcss.com/docs/colors
- **License:** MIT (https://github.com/tailwindlabs/tailwindcss/blob/main/LICENSE)
- **Attribution:** shade values copied verbatim from the Tailwind Slate and
  Blue scales; the darkest `dark[6..9]` steps follow the documented derivation
  pattern (official shades for `dark[0..5]`, custom darkest steps below).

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
- **Attribution:** Stone shade values copied verbatim; the darkest
  `dark[6..9]` steps follow the documented derivation pattern (official
  shades for `dark[0..5]`, custom darkest steps below).

## mono-zinc ("Mono Zinc")

- **Source:** official Tailwind CSS Zinc scale for the `gray`/`dark` surface
  tuples and the `zinc` accent tuple (verbatim 50–900).
- **Upstream project:** https://tailwindcss.com/docs/colors
- **License:** MIT (https://github.com/tailwindlabs/tailwindcss/blob/main/LICENSE)
- **Attribution:** Zinc shade values copied verbatim; the darkest
  `dark[6..9]` steps follow the documented derivation pattern.

## Mapping rule

Every shade comes from a Mantine built-in or official Tailwind scale only,
except the custom darkest steps `dark[6..9]` following the `default`
derivation pattern. The former tweakcn-sourced themes (`catppuccin`,
`pastel-dreams`, `vercel`) were removed in Phase 2; tweakcn is no longer a
source for any shipped theme.
