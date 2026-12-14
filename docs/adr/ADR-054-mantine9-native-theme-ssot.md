# ADR-054: Mantine 9 Native Theme Single Source of Truth

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decisions 2026-12-13; accepted at the Hard Checkpoint gate 2026-12-14 before Part 1 merges to `develop`) |
| **Date** | 2026-12-13 |
| **Deciders** | Project Owner, Lead Developer |
| **Modifies** | Partially modifies only the theme clauses of [ADR-003](ADR-003-react-blocknote-mantine.md) (Mantine built-in theme support as the theming mechanism). The React + BlockNote + Mantine + Tabler foundation, pinned-version and no-CDN rules of ADR-003 stand unchanged. This ADR does **not** re-supersede [ADR-053](ADR-053-office-toolbar-row-placement.md): the ebar-placement supersession of ADR-045 decision 1 and ADR-052 decisions 1/4 is already recorded and merged in ADR-053. |
| **Remains unchanged** | [ADR-046](ADR-046-main-app-csp-removal.md) (no main-app CSP header; `bootstrap.ts` `UNSAFE_CSS` unchanged), [ADR-038](ADR-038-office-engine-file-note-viewer.md), [ADR-044](ADR-044-legacy-office-view-only.md), [ADR-048](ADR-048-sandbox-own-code-trust-model.md), [ADR-049](ADR-049-preview-diagram-dispatcher.md), [ADR-053](ADR-053-office-toolbar-row-placement.md), all remaining non-ebar clauses of [ADR-045](ADR-045-file-note-chrome-ownership.md) and [ADR-052](ADR-052-file-note-chrome-homogeneity.md), waiver `W-004` (Mermaid stays scheme-matched `'default' \| 'dark'`), and waiver `W-013` (Windows caption buttons keep OS colors). No accepted ADR is edited in place. |

## Context

The current theming path translates three `tweakcn` themes (`catppuccin`,
`pastel-dreams`, `vercel`) through a custom `component-roles.ts` variant
interceptor that only styles `theme.primaryColor`, so non-default themes show
stock Mantine blue. Ad-hoc styling and hardcoded blue (`51`
`--mantine-color-blue` references and `10` `color="blue"` TSX props at the
`develop @ 13a9e59` baseline) bypass the active theme, unlayered CSS imports
fight in cascade order (`37` `!important` overrides, `8` invalid
self-referential `:root` cycles), and `ThemeProvider` recreates its
`createThemeCssVariablesResolver` unmemoized on every render. The `W-006`
waiver records that the risky Mantine surface keys (`--mantine-color-default`,
`--mantine-color-disabled`, `--mantine-color-disabled-border`) remain unmapped
pending a 4-theme × 2-scheme visual inspection (see
[PENDING_ACTIONABLE.md](../PENDING_ACTIONABLE.md) §3).

The owner confirmed on 2026-12-13 the native Mantine 9 palettes and compact
geometry in [PLAN_UI_UX_OVERHAUL.md](../PLAN_UI_UX_OVERHAUL.md) Phase 0 items
1–3, governed by [UI_UX_ARCHITECTURE.md](../UI_UX_ARCHITECTURE.md) §2–§3. This
ADR records that contract; implementation lands in Part 1 (Phases 1–4) and
Part 2 (Phases 5–7) of the plan.

## Decision

1. **`BASE_THEME_OVERRIDES` is the single theme source.** Immutable geometry
   and component styles live once in `BASE_THEME_OVERRIDES`
   (`MantineThemeOverride`) in `src/web/theme/mantine-base.ts`, at module
   scope (never inline in render). Mantine deep-merges overrides over
   `DEFAULT_THEME` (unspecified keys inherit defaults); built themes compose
   via `createTheme({ ...BASE_THEME_OVERRIDES, ...parsedMantine })`, memoized
   in `ThemeProvider` (`useMemo` for both theme and resolver). The
   `tweakcn` token translation and `component-roles.ts` are deleted.
2. **Native 10-shade palettes, confirmed by the owner 2026-12-13.**
   `default` ("Studio Blue", Phase 0 item 1 verbatim): `gray`
   `['#f8fafc', '#f1f5f9', '#e2e8f0', '#cbd5e1', '#94a3b8', '#64748b', '#475569', '#334155', '#1e293b', '#0f172a']`;
   `dark`
   `['#f1f5f9', '#cbd5e1', '#94a3b8', '#64748b', '#475569', '#334155', '#27303f', '#1a202c', '#131822', '#0d1118']`;
   primary `'blue'`
   `['#eff6ff', '#dbeafe', '#bfdbfe', '#93c5fd', '#60a5fa', '#3b82f6', '#2563eb', '#1d4ed8', '#1e40af', '#1e3a8a']`
   with `primaryShade: { light: 6, dark: 4 }`. Phase 5 palettes are confirmed
   as written in the plan (roster updated by owner decision 2026-12-14,
   replacing `slate-indigo`/`sage-neutral`): `classic-indigo` uses Mantine
   built-in Open Color surfaces (no `colors` override) with built-in
   `indigo` (light) / `cyan` (dark) accent via `virtualColor`
   (`primaryShade: { light: 7, dark: 6 }` starting values, gate-verified);
   `warm-stone` uses official Tailwind Stone `gray` tuple verbatim plus a
   derived `dark` tuple (Stone shades + custom darkest steps per the
   `default` pattern) with Mantine built-in `teal` accent
   (`primaryShade: { light: 9, dark: 5 }` starting values, gate-verified);
   `mono-zinc` (`primaryColor: 'zinc'`, `primaryShade: { light: 8, dark: 5 }` — dark shade corrected from the starting `1` in the Phase 5 bugfix: inverted shades break filled controls under Mantine's default resolver, whose filled text colour comes from the light shade; zinc[5] `#71717a` gives white-on-fill `4.83:1` (AA pass) while still passing the `3.0:1` primary-as-text floor on the dark canvas, which zinc[6] fails — see Risks)
   uses official Tailwind Zinc surfaces + zinc accent per plan Phase 5.
   Every shade comes from Mantine built-in or official Tailwind scales only,
   except custom darkest steps `dark[6..9]` following the `default` pattern.
   Contrast verification alone is not approval — the owner confirmation is.
3. **Compact geometry (Phase 0 item 2).** `defaultRadius: 'sm'`;
   `radius: { xs: '4px', sm: '6px', md: '8px', lg: '10px', xl: '14px' }`;
   `spacing: { xxs: '4px', xxs2: '6px', xs: '8px', sm: '10px', md: '14px', lg: '18px', xl: '24px' }`
   (retaining `xxs2: '6px'` and `xs: '8px'` so steps stay strictly monotonic
   for existing `--mantine-spacing-xxs2` consumers);
   `fontWeights: { regular: '400', medium: '500', bold: '600' }`;
   `shadows: { xs: '0 1px 2px rgba(0, 0, 0, 0.04)', sm: '0 2px 8px rgba(0, 0, 0, 0.07)', md: '0 6px 20px rgba(0, 0, 0, 0.10)', lg: '0 10px 28px rgba(0, 0, 0, 0.14)' }`;
   `autoContrast: true`, `luminanceThreshold: 0.3`, `focusRing: 'auto'`
   (Mantine recommended default — never `'never'`), `cursorType: 'pointer'`
   (owner-picked 2026-12-13).
4. **CSS cascade layers end the cascade wars.** `src/web/theme/layers.css`
   (imported first) declares `@layer third-party, mantine;`. Mantine
   stylesheets use their official `styles.layer.css` variants
   (`@layer mantine`); lazy third-party CSS stays lazy inside per-feature
   wrappers (`@import '...' layer(third-party);` — Wunderbaum, BlockNote,
   office-engine, KaTeX). RTWiki's `customization.css` and CSS Modules stay
   **unlayered**, so Cascade Level 5 gives unlayered RTWiki CSS > `@layer
   mantine` > `@layer third-party`, and reduced-motion rules still govern
   CSS Module transitions.
5. **Official Mantine 9 resolver stack; no migration shim.** The client uses
   Mantine 9's **default** CSS-variables resolver (zero hand-rolled Mantine
   palette/RGBA tables), merged with `buildPrePaintSurfaceVariables(theme)`.
   `v8CssVariablesResolver` is explicitly **not** adopted: Mantine's 8.x→9.x
   migration guide defines it as a migration shim only, and v9 solid `light`
   variants are intended by design (contrast gates verify them as-is; no
   hand-rolled translucent `-light` derivations). Accent theming uses
   official `virtualColor(...)` and `defaultVariantColorsResolver`.
6. **Component styles via the Styles API.** All `12` existing
   `theme-factory.ts` overrides (Badge, Card, Kbd, SegmentedControl,
   Combobox, Input, Menu, Popover, Modal, Tooltip, CloseButton, ScrollArea)
   move into `BASE_THEME_OVERRIDES.components` as official `*.extend(...)`
   calls, plus additions (`Select`, `Notification`, `Drawer`, Dates
   popovers). **Exception:** the global Checkbox/Radio/NavLink rules stay in
   `customization.css` as scoped unlayered CSS — they are scheme-scoped/
   pseudo-state rules the pinned Styles API cannot express (`styles` become
   inline `CSSProperties`; no `:hover`/`:not(:checked)` encoding, and
   props-conditional functions cannot see uncontrolled checked state).
7. **Five-level surface ladder and token rename map.** L0 rail
   `--rtwiki-surface-rail` (`gray[2]` / `dark[9]`), L1 chrome
   `--rtwiki-surface-chrome` (`gray[1]` / `dark[8]`), L2 canvas
   `--mantine-color-body` (`#ffffff` / `dark[7]`), L3 hover/selected
   `--mantine-color-default-hover` / `--rtwiki-surface-selected`, L4 floating
   `--rtwiki-surface-floating` (`#ffffff` / `dark[6]`) — see
   [UI_UX_ARCHITECTURE.md](../UI_UX_ARCHITECTURE.md) §2.3. Legacy aliases
   rename once: `--rtwiki-canvas` → `--mantine-color-body`;
   `--rtwiki-pane`/`--rtwiki-chrome-surface` → `--rtwiki-surface-chrome`;
   `--rtwiki-rail` → `--rtwiki-surface-rail`; `--rtwiki-elevated` →
   `--rtwiki-surface-floating`; `--rtwiki-border`/`--rtwiki-chrome-border` →
   `--mantine-color-default-border`. Theme-invariant tokens are defined once
   in `customization.css` via standard CSS `light-dark(...)`/`color-mix(...)`;
   JS never branches on scheme for colors (scheme is read only via
   `useComputedColorScheme` for props requiring a concrete value).
8. **Compact `schemaVersion: 1` themes; retired IDs fall back.** Build-time
   `src/web/themes/*.json` use the compact schema (`id`, `name`,
   `primaryColor`, optional `primaryShade`, `accent` via `virtualColor`,
   optional `colors.{gray,dark,<brand>}`); `catppuccin.json`,
   `pastel-dreams.json`, `vercel.json`, `theme.schema.json`, and
   `component-roles.ts` are deleted. Unknown or retired DB theme IDs
   auto-fallback to `'default'`; server `listThemes()` reads the declared
   JSON `name` (filename fallback only on read error).
9. **`W-006` stays open through Part 1.** Distinct `default` vs `disabled`
   surfaces land in Phase 2, but formal `W-006` retirement waits for the
   Phase 5 4-theme × 2-scheme visual matrix: retire it there, or keep it
   with evidence recorded in this ADR and
   [PENDING_ACTIONABLE.md](../PENDING_ACTIONABLE.md) §3 (Phase 5 gate governs).
10. **Runtime `data/themes/` is deferred.** This ADR covers build-time
    `src/web/themes/*.json` only. Runtime user-folder theme loading requires
    its own API/security/backup design and a separate future plan/ADR;
    [ADR-005](ADR-005-portable-data-layout.md)'s portable layout is untouched
    by this ADR.

## Consequences

Easier: one theme definition (`BASE_THEME_OVERRIDES` + compact JSON) drives
client rendering, the server pre-paint bootstrap, and contrast gates; accent
color follows `primaryColor`/`virtualColor` everywhere instead of hardcoded
blue; cascade order is declared once instead of fought with `!important`.
Harder: the contract pins Mantine `9.8.2` APIs — `styles.layer.css`
variants, `virtualColor`, `defaultVariantColorsResolver`, and the default
resolver (with the v8 shim deliberately rejected) — so a Mantine major
upgrade must re-verify each pinned surface. The server stays Mantine-free:
`bootstrap.ts` calls only the pure `buildPrePaintSurfaceVariables`, and
parity tests cover the client/server split so pre-paint surfaces cannot
drift from the hydrated theme.

## Risks

Palette contrast is load-bearing: every confirmed tuple must keep passing
the `4.5:1` text / `3.0:1` non-text gates (`READABILITY_FLOOR: 3.0`,
`MIN_LADDER_STEP = 0.03`) across all 4 themes × 2 schemes — except the
`classic-indigo` ladder waiver (its two failing adjacent pairs, recorded
in `theme-waivers.md`) — including the solid v9 `light` variants accepted
as-is. The `@layer` mechanism depends on
Vite preserving lazy `@import ... layer(third-party)` wrappers and relative
asset URLs (e.g. KaTeX fonts); Phase 1 build verification owns the fallback
(PostCSS transform) if resolution breaks. `W-006` was the open risk
until Phase 5 retired it: `default`/`disabled` distinctness built in
Phase 2 was visually proven across the full 4-theme × 2-scheme matrix
in Phase 5 (evidence in `docs/evidence/`).
Inverted primary shades (light shade dark, dark shade light) break filled
controls under Mantine's default resolver: `defaultVariantColorsResolver`
picks the filled text colour from the light primary shade
(`parse-theme-color` defaults `colorScheme` to light), while the filled
background resolves per-scheme — so white text can land on a near-white fill
(pre-fix `mono-zinc`/dark: `zinc[1]` `#f4f4f5` fill, `--button-color` `#fff`,
`1.10:1`). Fixed in the Phase 5 bugfix by setting `mono-zinc`
`primaryShade.dark` to `5`: zinc[5] `#71717a` gives white-on-fill `4.83:1`
(AA pass) and, as primary-as-text on the dark canvas (`#1c1c1f`), `3.52:1`
— still passes the `3.0:1` floor — whereas zinc[6] `#52525b` on that canvas
is `2.20:1` and fails that primary-as-text floor (its white-on-fill `7.73:1`
passes, but the text role fails) — `5` is the only shade satisfying both.
The `default`/dark `blue[4]` white-on-fill `2.54:1` remains the
Mantine-default pattern the C4 rendered
contrast floor (`2.0:1`) is calibrated against. Revisit only if Mantine's
resolver becomes scheme-aware.

## Revisit Conditions

A Mantine major upgrade (any pinned API in decisions 4–6 changes), a palette
change to any confirmed 10-shade tuple or `primaryShade`, a Phase 5 outcome
that keeps `W-006` with evidence (recorded here per decision 9), the
`classic-indigo` ladder waiver (`MIN_LADDER_STEP` exemption for its two
failing adjacent pairs, recorded in `theme-waivers.md`), or a future
runtime `data/themes/` proposal (decision 10) — each requires amending this
ADR or superseding it with a new ADR.
