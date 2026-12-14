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

## Mapping rule

Every shade comes from a Mantine built-in or official Tailwind scale only,
except the custom darkest steps `dark[6..9]` following the `default`
derivation pattern. The former tweakcn-sourced themes (`catppuccin`,
`pastel-dreams`, `vercel`) were removed in Phase 2; tweakcn is no longer a
source for any shipped theme.
