# RTWiki — Whole-App UI/UX & Mantine 9 Architecture

> **Status:** Target Architecture Specification (`develop @ 13a9e59`, `main @ 42cfbce` identical tree, 2026-12-13)
> **Scope:** Application shell, Mantine `9.8.2` SSoT theming engine, 5-level surface ladder, CSS `@layer` cascade, compact density rules, third-party engine adapters, accessibility, and automated visual/theme verification across web UI and server pre-paint bootstrap.
> **Supersedes:** [UI_UX_PLAN.md](UI_UX_PLAN.md). Governs implementation in [PLAN_UI_UX_OVERHAUL.md](PLAN_UI_UX_OVERHAUL.md). Formal architectural records land in `ADR-054` (Mantine 9 theme SSoT; `Proposed` draft in Phase 0, `Accepted` at the Hard Checkpoint gate before Part 1 merges to `develop` — not Phase 7). Office toolbar row placement is already recorded in `ADR-053` (**Accepted**, merged `1d87e6b`).

---

## 1. Root-Cause Audit Summary (`develop @ 13a9e59`)

| # | Symptom Reported | Verified Codebase Root Cause | Target Resolution |
|---|---|---|---|
| 1 | **Controls ignore active theme (`51` `--mantine-color-blue` refs (45 CSS + 6 `default.json`) + `10` `color="blue"` TSX props + ternary sites; `114` exact-var legacy surface aliases)** | `--mantine-color-blue-*` appears `51` times (45 in CSS, 6 in `default.json`) plus `10` `color="blue"` TSX props (incl. `file-note-workspace.tsx:921,1018,1073` and ternaries in `utility-rail.tsx`, `status-bar.tsx`, `page-tree.module.css`, `markdown-content.css`; toolbar blue already removed in `e91b990` — `document-toolbar.tsx`/`.module.css` now `0`), alongside `114` exact-var legacy `--rtwiki-*` surface-alias refs (substring counting gives `129` incl. `15` legitimate non-alias occurrences retained — `--rtwiki-panel-max-height` ×5, `--rtwiki-panel-max-width` ×3, `--rtwiki-pane-width` ×3, `--rtwiki-rail-width` ×2, `--rtwiki-rail-padding-inline` ×2; exact-var breakdown `--rtwiki-canvas` `16`, `--rtwiki-pane` `35`, `--rtwiki-rail` `1`, `--rtwiki-elevated` `9`, `--rtwiki-border` `30`, `--rtwiki-chrome-surface` `10`, `--rtwiki-chrome-border` `13`). Because `isRtwikiAccent` in `component-roles.ts` (deleted in Phase 2) only styled `theme.primaryColor`, non-default themes showed stock blue. | Purge all interactive/accent `blue` refs -> `--mantine-primary-color-*` / theme default `primaryColor` and replace all `114` exact-var legacy surface aliases with canonical Mantine/RTWiki vars. |
| 2 | **Themes look dim / inconsistent** | Old `tweakcn` themes chose low-contrast lightness (`default.json` light text `oklch(0.38)`, dark canvas `0.27`), `component-roles.ts` stripped accent ink from `light`/`subtle`/`outline` controls, `RISKY_SURFACE_MAPPINGS` (`--mantine-color-default`, `--mantine-color-disabled`, `--mantine-color-disabled-border`) were unmapped under `W-006` (now emitted directly since Phase 2; `W-006` retired in Phase 5), global CSS patched Mantine Checkbox/Radio/NavLink outside `theme.components`, and `listThemes()` in `settings.ts` ignored JSON `"name"` fields. | Replace `tweakcn` JSONs + `component-roles.ts` with native Mantine `default` (`gray`/`dark`/`primary` 10-shade palettes, `dark[0]` on `dark[7]` `14.9:1`), `autoContrast: true`, `defaultVariantColorsResolver`, default CSS-variables resolver (not the `v8CssVariablesResolver` migration shim), `virtualColor`, official `theme.components.*.extend` Styles API, JSON-backed `listThemes()`, distinct `default` vs `disabled` surfaces in Phase 2, and retire `W-006` in Phase 5 (retired: distinctness tests + 4-theme × 2-scheme visual matrix, evidence in `docs/evidence/`). |
| 3 | **Cascade wars & `!important` (`37`) + CSS cycles (`8`)** | [main.tsx](../src/web/main.tsx) imports unlayered Mantine/BlockNote/KaTeX CSS while lazy features import unlayered `wunderbaum.css` and `@p10node/office-engine/styles.css`. `customization.css` lines 75–85 declare 8 invalid self-referential CSS cycles and duplicate `LAYOUT` numbers at lines 131 & 140. | Declare `@layer third-party, mantine;`, use `@mantine/*/styles.layer.css` + lazy feature `@import ... layer(third-party);` wrappers (leaving RTWiki CSS unlayered above both layers), delete invalid cycles, derive layout tokens from `LAYOUT`. |
| 4 | **Too many heavy borders (`65` `1px solid`) & raw controls** | Stacked borders across `window-chrome`, `toolbarRow`, `editor-header`, `settings`, `calendar` (hardcoded `gray-3`), `page-card`, and `withBorder` wrappers; `10` interactive `<button>` sites bypass Mantine focus/hover primitives. | Apply tonal surface separation + `1px` `--mantine-color-default-border` hairline only on controls/matching seams; use flat cards; migrate chrome `<button>`s to `UnstyledButton`/`ActionIcon`. |
| 5 | **Startup bloat, unmemoized resolver & partial engine bridges** | `main.tsx` + `rich-editor.tsx` import unused `inter.css`; `App.tsx` statically imports `@blocknote/core` + `rtwikiBlockSchema`; `ThemeProvider` recreates `cssVariablesResolver` unmemoized every render; BlockNote only sets `--bn-colors-editor-text`; Office Engine maps `12` of `114` `--de-*` tokens in `THEME_TOKENS`. | Lazy-load `@blocknote/core` + `rtwikiBlockSchema`, drop `inter.css`, memoize `ThemeProvider`, unify BlockNote/Office Engine (`60` mapped + `54` engine-owned)/Wunderbaum/CodeMirror/Markdown/HTML adapters. |

---

## 2. Visual Language & Single Source of Truth (SSoT)

### 2.1 Separation Precedence
1. **Tonal Surface Step (Zero Border):** Adjacent structural regions separate cleanly by lightness step (`Rail` -> `Chrome/Sidebar` -> `Canvas`). No `1px` border is needed where two distinct tones meet.
2. **Hairline Border (`1px solid var(--mantine-color-default-border)`):** Used strictly for interactive input/button perimeters, floating popovers, or where two identical surface tones meet (e.g., editor/preview split or status-bar edge). Zero borders on resting documents.
3. **Flat Inline Surfaces + Soft Floating Shadows:** Inline panels, dashboard cards, and alerts are flat (`box-shadow: none`). Light shadows appear **only** on elevated floating layers (`.rtwiki-floating`: `Menu`, `Popover`, `Modal`, `Combobox`, `Select` dropdown (like `Combobox`; `Select` used in `11` files), `Tooltip`, `Notification`, `Drawer` (`page-history-panel.tsx:140`), Dates popovers (`schedule-form.tsx` `DateInput`)) using solid `--rtwiki-surface-floating` with hairline border and soft shadow (no custom frosted-glass blur CSS; `Modal` may optionally use Mantine's native `overlayProps={{ blur: 6 }}`).

### 2.2 Strict Density, Radius & SSoT Rules
- **Zero inline layout/paint styles:** Zero static `style={{...}}` in TSX (only dynamic custom properties such as `--rtwiki-pane-width`, `--rtwiki-indent-level`, and `--swatch-*` theme preview vars are permitted; enforced by `tests/theme-consumers.test.ts` and `tests/theme-registry.test.ts`).
- **Zero hardcoded literals outside `LAYOUT` / tokens (`SG1` gate):** All chrome/row/panel sizes live in `LAYOUT` ([src/web/config/index.ts](../src/web/config/index.ts)) and are published as CSS variables by `buildPrePaintSurfaceVariables`.
  - Chrome rows (tabs, toolbars, headers): `LAYOUT.tabStripHeight` (`40px`)
  - Status bar: `LAYOUT.statusBarHeight` (`28px`)
  - Panel max-height: `LAYOUT.panelMaxHeight` (`320px`)
- **Shape & spacing scale ([mantine-base.ts](../src/web/theme/mantine-base.ts)):**
  - `defaultRadius: 'sm'`
  - `radius: { xs: '4px', sm: '6px', md: '8px', lg: '10px', xl: '14px' }`
  - `spacing: { xxs: '4px', xxs2: '6px', xs: '8px', sm: '10px', md: '14px', lg: '18px', xl: '24px' }` (`xxs2` retained for existing consumers)
  - `fontWeights: { regular: '400', medium: '500', bold: '600' }`
  - `autoContrast: true`, `luminanceThreshold: 0.3`, `focusRing: 'auto'` (recommended default, never `'never'`), `cursorType: 'pointer'` (owner-picked Phase 0, 2026-12-13)
  - `shadows: { xs: '0 1px 2px rgba(0, 0, 0, 0.04)', sm: '0 2px 8px rgba(0, 0, 0, 0.07)', md: '0 6px 20px rgba(0, 0, 0, 0.10)', lg: '0 10px 28px rgba(0, 0, 0, 0.14)' }` (scheme shadows emitted via `--rtwiki-floating-shadow` and `--rtwiki-dialog-shadow`)

### 2.3 Canonical 5-Level Surface Elevation Ladder

Hex values in this table are the `default` (Studio Blue) theme's; each theme derives its ladder from its own `gray`/`dark` tuples by the same indices (`classic-indigo` uses built-in Open Color values).

| Level | Semantic Role | Canonical CSS Variable | Light Source (`gray`) | Dark Source (`dark`) | Structural Purpose |
|---|---|---|---|---|---|
| **L0** | Outer Chrome | `--rtwiki-surface-rail` | `gray[2]` (`#e2e8f0`) | `dark[9]` (`#0d1118`) | Utility rail (`48px`), deepest chrome band |
| **L1** | Sidebar & Chrome | `--rtwiki-surface-chrome` | `gray[1]` (`#f1f5f9`) | `dark[8]` (`#131822`) | Tree sidebar, settings nav, right sidebar, tab strip, toolbar, status bar, source pane |
| **L2** | Reading/Writing Canvas | `--mantine-color-body` | `#ffffff` | `dark[7]` (`#1a202c`) | **Always brightest large surface** across Dashboard, Settings form area, and all 7 note types |
| **L3** | Interactive Hover/Selected | `--mantine-color-default-hover` / `--rtwiki-surface-selected` | `rgba(textRGB, 0.04)` / `color-mix` (`--mantine-primary-color-filled` `12%`) | `rgba(textRGB, 0.06)` / `color-mix` (`18%`) | Hovered rows/controls and active tree/nav selection fill (`rgba(textRGB, …)` is pseudocode — runtime-derived `color-mix(in srgb, var(--mantine-color-text) 4%/6%, transparent)`, never emit literal `rgba()`) |
| **L4** | Floating Overlay | `--rtwiki-surface-floating` | `#ffffff` | `dark[6]` (`#27303f`) | Menus, popovers, tooltips, Quick Finder, modals (+ `.rtwiki-floating` hairline border + shadow) |

---

## 3. Native Mantine 9 Theme Architecture

### 3.1 CSS Cascade Architecture (`src/web/theme/layers.css` & Feature Wrappers)
Declared once at the top of `src/web/theme/layers.css` (imported first in [src/web/main.tsx](../src/web/main.tsx)):

```css
@layer third-party, mantine;
```

1. **`third-party` (lowest):** Lazy third-party stylesheets wrapped cleanly in per-feature CSS files using `@import "<pkg>.css" layer(third-party);` so Vite preserves async code splitting (`wunderbaum-layered.css`, `blocknote-layered.css`, `office-engine-layered.css`, `katex-layered.css`; or Vite/PostCSS `node_modules` `@layer third-party` transform if `url(...)` font rebasing/exports need it during Phase 1 build verification).
2. **`mantine` (middle):** `@mantine/core/styles.layer.css`, `@mantine/dates/styles.layer.css`, `@mantine/schedule/styles.layer.css`, `@mantine/notifications/styles.layer.css` in `main.tsx`.
3. **RTWiki CSS (unlayered — highest precedence in CSS Cascade Level 5):** `src/web/theme/customization.css` and all CSS Modules stay unlayered so they automatically outrank both `@layer third-party` and `@layer mantine`, and `@media (prefers-reduced-motion: reduce)` transitions cleanly govern CSS Module transitions.

### 3.2 Official Mantine 9 Client Stack & Thin Pre-Paint Surface Bootstrap (`css-variables.ts` & `bootstrap.ts`)
RTWiki uses official Mantine 9 primitives cleanly rather than reimplementing Mantine's color engine:
- [ThemeProvider](../src/web/theme/theme-provider.tsx) builds a memoized (`useMemo`) Mantine theme via `createTheme({ ...BASE_THEME_OVERRIDES, ...parsedMantine })` using official **`virtualColor`**, **`defaultVariantColorsResolver`** (`component-roles.ts` deleted), **`autoContrast: true`**, and official `components.*.extend` Styles API for the 12 `theme-factory` overrides plus additions (Checkbox/Radio/NavLink global rules stay in `customization.css` as a documented exception — scheme/pseudo-state rules the Styles API cannot express). Theme override stored at module scope (never inline `createTheme` in render); Mantine deep-merges overrides over `DEFAULT_THEME` (unspecified keys inherit defaults); client full-theme resolution outside components via `mergeMantineTheme(DEFAULT_THEME, override)`.
- Client `cssVariablesResolver` spreads Mantine 9's **default** CSS-variables resolver output (zero duplicated Mantine palette/RGBA tables in `tokens.ts`; do NOT adopt `v8CssVariablesResolver` — Mantine's migration guide defines it as an 8.x shim only, and v9 `light` variants are solid by design) merged with `buildPrePaintSurfaceVariables(theme)`. Scheme rule: never branch on scheme in JS for colors — `light`/`dark` variable groups or `light-dark()` via `data-mantine-color-scheme`; JS reads scheme only via `useComputedColorScheme` for props requiring a concrete scheme value (BlockNote `theme`, Mermaid scheme-matched). Client contrast checks may use Mantine `luminance()`/`alpha()`; server-safe `css-variables.ts` keeps hand-rolled equivalents (no Mantine import server-side).
- Server [bootstrap.ts](../src/server/theme/bootstrap.ts) calls only pure Mantine-free `buildPrePaintSurfaceVariables` from [css-variables.ts](../src/web/theme/css-variables.ts) for flash-free initial paint (`data-mantine-color-scheme`, 10-shade custom `gray`/`dark`, 5-level surface ladder, text/border, and distinct `--mantine-color-default` (`gray[0]` / `dark[6]`) vs `--mantine-color-disabled` (`gray[2]` / `dark[5]`) + `--mantine-color-disabled-border` (`gray[2]` / `dark[6]`); `W-006` retired in Phase 5 after 4-theme × 2-scheme validation (distinctness tests + visual matrix, evidence in `docs/evidence/`)). All values pass `UNSAFE_CSS = /[<>{};`'"\\]/`. For no-`colors` themes (`classic-indigo`), the server derivation uses hand-rolled built-in `gray`/`dark` tuples in server-safe `css-variables.ts` (copied from Mantine `DEFAULT_THEME` values as constants, parity-tested against the client resolved theme) so pre-paint and hydrated surfaces cannot diverge.
- Static app-chrome, tree/tab selection, diagram family palette (`--rtwiki-tpl-flow..data`), and spellcheck variables live once in unlayered [customization.css](../src/web/theme/customization.css) via **standard CSS `light-dark(...)`** and official `--mantine-primary-color-*` / `--mantine-shadow-*` variables (`REQUIRED_INTERACTION_TOKENS` retired from `tokens.ts`).
- `adjustments.ts` (`Glass Opacity` & `Contrast` sliders + `--rtwiki-floating-bg` / `--rtwiki-glass-blur`) is **retired** (Phase 0 Decision #4, Option 1), removing runtime OKLCH slider rewrites and keeping all floating menus solid `--rtwiki-surface-floating`.
- Moves `theme-factory.ts`'s 12 component overrides into `BASE_THEME_OVERRIDES.components` (`mantine-base.ts`), pins `MIN_LADDER_STEP = 0.03` via `parseColor`/`hexToOklch`, updates `preview-frame.tsx` in Phase 2 to drop `.variants`, fixes server `listThemes()` to read JSON `name`, and exports `LAYOUT`/`MOTION`/`Z_INDEX` tokens from [src/web/config/index.ts](../src/web/config/index.ts).

### 3.3 Compact Native Theme Schema (`schemaVersion: 1`, Build-Time `src/web/themes/*.json`)
Replaces legacy 280-line DTCG/TweakCN JSONs with compact Mantine-native JSON files discovered at build time via `import.meta.glob('../themes/*.json')` (client) and `themesDir` disk read (server `bootstrap.ts`):

```json
{
  "schemaVersion": 1,
  "id": "classic-indigo",
  "name": "Classic Indigo",
  "primaryColor": "accent",
  "primaryShade": { "light": 7, "dark": 6 },
  "accent": { "light": "indigo", "dark": "cyan" }
}
```

- **Minimal theme (5 lines):** `schemaVersion`, `id`, `name`, `primaryColor` — no `colors` override; surfaces resolve from Mantine `DEFAULT_THEME` built-in `gray`/`dark` scales via deep merge (the `classic-indigo` pattern above; themes wanting `default.json` surfaces must declare `colors` explicitly — `default.json` itself does). Display name comes from JSON `"name"` via `listThemes()` in `settings.ts`.
- **Custom palettes:** Optional `colors.gray`, `colors.dark`, `colors.<brand>` (exact 10-element tuples from `mantine.dev/colors-generator/`) and optional `accent: { light, dark }` (`virtualColor`).
- **Validation:** Strict Zod schema (`id` validated by `THEME_ID_PATTERN` (single definition in `@rtwiki/shared`, imported by server + web schema — `/^[a-z0-9][a-z0-9-]*$/`, no length cap) — safe CSS colors only). Unknown or retired DB theme IDs fall back to `'default'`.
- **Built-in Catalog (Phase 2 + Phase 5):** `default` ("Studio Blue" — official Tailwind Slate + Blue), `classic-indigo` ("Classic Indigo" — Mantine built-in Open Color surfaces + built-in `indigo`/`cyan` accent, zero custom hexes), `warm-stone` ("Warm Stone" — official Tailwind Stone surfaces + Mantine built-in `teal` accent), `mono-zinc` ("Mono Zinc" — official Tailwind Zinc surfaces + zinc accent). Roster updated by owner decision 2026-12-14 (replaces `slate-indigo`/`sage-neutral`): every shade comes from Mantine built-in or official Tailwind scales only, except custom darkest steps `dark[6..9]` following the `default` derivation pattern. *(Runtime `data/themes/` loader is deferred to its own future ADR/plan so portable SQLite backup and security boundaries stay separate.)*

---

## 4. Shell Layout, Chrome & Embedded Engine Adapters

- **Shell Chrome & Workspaces:** Zero stacked double horizontal lines across `window-chrome`, `tab-strip`, `.toolbarRow`, `editor-header`, and `status-bar`. `editor-header` sits seamlessly on `--mantine-color-body`. One shared `WorkspaceState` primitive (`src/web/components/workspace-state.tsx`) handles loading, empty, and error states across Dashboard, File Note (loading; empty attachment is a documented exception retaining `Alert` + quick-create actions), Trash, History, and Pending views; Settings uses interactive `<ThemePreviewSwatch>` radio cards driven purely by `--swatch-*` custom properties (no duplicate `MantineProvider` trees), with theme display names taken from theme JSON data (not `UI_TEXT`) and all other new labels centralized in `UI_TEXT`. Scheme-only elements use Mantine `lightHidden`/`darkHidden` props instead of CSS display rules where applicable (requires `withGlobalClasses` enabled — Mantine default, do not disable). **Toolbar contract (WAI-ARIA APG + Mantine 9.8.2) — implemented, merged `e91b990` + `98fc179`:** `Tooltip.Group` (`openDelay 400` / `closeDelay 100`) around the shared bar; unavailable controls use `data-disabled` + `aria-disabled="true"` (tooltips stay live, controls remain discoverable); formatting buttons prevent mousedown focus theft (`onMouseDown` preventDefault); `aria-pressed` only on true toggles (control-model kind); horizontal roving is `ArrowLeft`/`ArrowRight`/`Home`/`End` only (`ArrowDown` opens menu buttons); overflow width cache keyed by stable control key + theme `cacheKey` with re-measure on items change (`itemsKey`). Mantine `Toolbar` primitive and `OverflowList` were evaluated and rejected with evidence in code comments (`use-toolbar-overflow.ts:39-62`); the hand-rolled `role="toolbar"` bar is retained.
- **Embedded Engine Contracts:**
  - **BlockNote (`@blocknote/mantine`):** Full typed `Theme` object (`buildBlockNoteTheme(theme)` + `rich-editor.module.css`) mapping editor, menu, tooltip, hovered, selected, disabled, sideMenu, highlights, border, shadow, fontFamily, and numeric borderRadius to *concrete resolved values* from the Mantine theme object (never `var(--mantine-*)` references — BlockNote applies Theme values on the `.bn-mantine` element itself, whose scope redefines `--mantine-color-*`); scheme via `{light, dark}` pair + `<BlockNoteContext.Provider value={{colorSchemePreference: useComputedColorScheme('light')}}>` from `@blocknote/react` (fallback: scheme-string prop + bridge vars, recorded in Phase 4 report). Static `rtwikiBlockSchema` / `@blocknote/core` and eager `inter.css` removed from app startup (lazy Inter kept).
  - **Office Engine (`@p10node/office-engine`):** `file-note-engine-theme.ts` currently maps **`12`** tokens (verified at `13a9e59`); the target is **`60`** enumerated chrome/border/text/accent/tab/tip/toast/grid/font/radius/shadow/source-chrome tokens from Mantine vars (complete list in plan Phase 4) while keeping the remaining **`54`** tokens — paper/badge/comment/find/presenter/status/placeholder/syntax tokens (`page*`, `sheet*`, `kind-*`, `avatar-ink`, `cm-*`, `find*`, `present-*`, `status-*`, `ph-*`, `src-comment..src-type`, `code-*`) — engine-owned under `theme.mode` (`114` total in `THEME_TOKENS`); Tabler `icons` + Mantine `Button` (`onMouseDown`), `Separator`, `Dialog`, `Toast` wiring remains pending (preserving native `Select` for selection-focus safety per `ui.d.ts`). `controller` is already lifted (`document-viewer.tsx:183`). **Row order (2026-12-13 Owner Decision, recorded in `ADR-053` (**Accepted**, merged `1d87e6b`) superseding `ADR-045` Decision 1 ebar placement and `ADR-052` Decisions 1/4 ebar mechanisms only; ADR-052 D5 stands — relocation keeps headless top-bar suppression):** **tabs → toolbar → file info bar → document → info strip** — **implemented**: the full `.de-ebar-host` is DOM-relocated into the shared toolbar row slot (`ebarSlotRef`) above the file info bar with a `40px` restyle (ADR-052 D2 unchanged; view-only row = `40px`, no jump), focus retention, popup visibility, and `inert` save-flight parity. Spike outcome (`S1`–`S4`, recorded in ADR-053): DOM relocation chosen (S2 passed), suppression combo ruled out (S3), `<FormatBar>` fallback not triggered (S4). All remaining `ADR-045`/`ADR-052` clauses stay intact (`Save`/`•••`, flush viewer, `ZoomBar`, `SheetTabs`, `StatusText`).
  - **Wunderbaum:** `wunderbaum-layered.css` in `@layer third-party`; bridges `--wb-*` cleanly to `--rtwiki-surface-chrome`, `--rtwiki-surface-selected`, and `--mantine-primary-color-*` without `!important`.
  - **CodeMirror & Shiki & Markdown & Mermaid & HTML:** CodeMirror/Markdown interactive accents use `--mantine-primary-color-*`; Shiki & Mermaid stay light/dark scheme-matched (`W-004` preserved for Mermaid); HTML preview resolves active canvas/text via `resolveThemeSurfaces()` from Phase 2 onward.

---

## 5. Quality Gates & Non-Goals

- **Contrast floors ([contrast-rules.ts](../src/web/theme/contrast-rules.ts)):** Text `>= 4.5:1` (`TEXT_CONTRAST_MIN`, targeting `>= 10:1` for primary body ink on canvas), non-text UI/focus `>= 3.0:1` (`UI_CONTRAST_MIN`), readability floor `>= 3.0:1` (`READABILITY_FLOOR` in `contrast-rules.ts`, asserted by `theme-contrast.test.ts` — the Contrast slider itself is retired per §3.2, no runtime slider; the constant's former reader `theme-adjustments-coverage.test.ts` is deleted in Phase 2).
- **Allowlisted exceptions:** Windows caption close hover/glyph (`#e81123`, `#c50f1f`, `#fff`, `W-013`), OS `prefers-reduced-motion: reduce`, Mermaid scheme-only mode (`W-004`).
- **Explicit non-goals:** No CDN dependencies, no runtime `data/themes/` filesystem feature in this overhaul, no HTML/Render sandbox changes (`ADR-048`), no main-app CSP additions (`ADR-046`).
