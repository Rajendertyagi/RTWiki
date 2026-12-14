# Shell Chrome, Surface Ladder & Structural Border Audit

- **Branch / commit:** `develop` @ `0da80f5` (2026-12-14)
- **Mode:** read-only audit — no files changed, no builds run
- **Method:** line-level source read; Oklab L and WCAG contrast computed with the repo's own `oklchLightnessOf` / `contrastRatioForColors` against the shipped theme JSONs; Mantine 9.8.2 behaviour read from the pinned `node_modules` source.
- **Design goal:** borderless / tonal separation per [UI_UX_ARCHITECTURE.md](UI_UX_ARCHITECTURE.md) §2.1–§2.3.

> **Resolution (ADR-055, 2026-12-14):** the owner accepted Option A and this audit's recommendations were implemented: tab strip/native band/status bar/sidebar L1 chrome; active tab → toolbar → editor header → document L2 canvas with zero borders; `AppShell` borderless; tab hover L3; Settings content L2; dashboard header L2. This snapshot's source-find "Keep" recommendation (`:31`) is superseded: the dialog now uses `--rtwiki-surface-floating` (L4). See [ADR-055](adr/ADR-055-borderless-shell-tonal-separation.md).

## Surface ladder reference (dark)

| Theme | L0 rail | L1 chrome | L2 canvas | L4 floating |
|---|---|---|---|---|
| default | `#0d1118` L .1768 | `#131822` L .2088 | `#1a202c` L .2433 | `#27303f` L .3075 |
| classic-indigo | `#141414` L .1913 | `#1f1f1f` L .2393 | `#242424` L .2603 | `#2e2e2e` L .3012 |
| warm-stone | `#0f0d0b` L .1607 | `#171412` L .1940 | `#211d1a` L .2342 | `#2e2a26` L .2879 |
| mono-zinc | `#0b0b0d` L .1505 | `#141416` L .1921 | `#1c1c1f` L .2277 | `#2a2a2e` L .2866 |

Light: canvas `#ffffff` for every theme; chrome `#f1f5f9` / `#f1f3f5` / `#f5f5f4` / `#f4f4f5`; rail `#e2e8f0` / `#e9ecef` / `#e7e5e4` / `#e4e4e7` (default / classic-indigo / warm-stone / mono-zinc).

## Findings

| Region | File:Line | Current Computed Surface & Border | Defect / Mismatch | Recommended Fix |
|---|---|---|---|---|
| **1. Token** `--rtwiki-chrome-bg` | `src/web/theme/customization.css:98` | `var(--mantine-color-body)` = **L2 canvas**: light `#ffffff` (all themes); dark `dark[7]` — default `#1a202c` L .2433, classic-indigo `#242424` L .2603, warm-stone `#211d1a` L .2342, mono-zinc `#1c1c1f` L .2277 | Misnamed: it is the canvas, not chrome. Rulebook §2.3 (`docs/UI_UX_ARCHITECTURE.md:49`) assigns **tab strip and status bar to L1 chrome**. Added in `fff890b` with no recorded rationale ("Surfaces and separators.") | Decide one: rename to `--rtwiki-canvas-bg` and repoint L1 consumers to `--rtwiki-surface-chrome`, or redefine `chrome-bg` = `surface-chrome` and give `editor-header` an explicit body background |
| Consumer: window-chrome band | `src/web/components/window-chrome.module.css:30` | canvas L2 (contains tab strip) | Band hosting tabs is L2; rulebook tab strip = L1 | L1 chrome (or deliberate canvas with rulebook update) |
| Consumer: tab strip | `src/web/features/tabs/tab-strip.module.css:14` | canvas L2 | Same as above; see §3 inversion | L1 chrome |
| Consumer: status bar | `src/web/features/workspace/status-bar.module.css:12` | canvas L2 | Rulebook `:49` says status bar L1 | L1 chrome (then its `border-top` is unnecessary) |
| Consumer: footer host | `src/web/layout/app-shell.module.css:105` | canvas L2 | Same as status bar | L1 chrome |
| Consumer: editor-header | `src/web/features/pages/editor-header.module.css:9` | canvas L2 | **Intentional** — Phase 6 plan orders "seamlessly on `--mantine-color-body`" | Keep |
| Consumer: source-find dialog | `src/web/features/html-editor/source-find-dialog.module.css:9` | `chrome-bg` w/ body fallback | Not a shell region; harmless | Keep |
| **2. AppShell** Navbar border | `src/web/layout/app-shell.tsx:81` + `node_modules/@mantine/core/styles.css:2393`, `:2331-2334` | `1px solid var(--app-shell-border-color)` = theme `gray[3]` light / `dark[4]` dark (== `--mantine-color-default-border`), full height, right edge | No `withBorder={false}`; AppShell default `withBorder: true` (`AppShell.mjs:25`). Duplicates the `PaneDivider` (`src/web/layout/pane-divider.module.css:24-34`, transparent until hover) and the existing chrome→canvas tonal step | Pass `withBorder={false}` on `<AppShell>` (or `<AppShell.Navbar withBorder={false}>`) |
| AppShell Footer border | `src/web/layout/app-shell.tsx:130` + `styles.css:2505` + `src/web/features/workspace/status-bar.module.css:11` | Two stacked `1px` top borders at the same seam (2px total): footer `--app-shell-border-color`, status bar `--mantine-color-default-border` | **Double line** | Keep exactly one (status bar's own is rulebook-sanctioned §2.1 `:25`; then drop footer's, or vice versa) |
| AppShell Header border | `src/web/layout/app-shell.module.css:34-36` | Stripped (`border-bottom: 0`) | None — correct | None |
| **3. Tabs** `.strip` | `src/web/features/tabs/tab-strip.module.css:14` | Light `#ffffff` L 1.0000; dark default `#1a202c` L .2433 | Rulebook L1; see next row | Align with decision in §1 |
| `.tabActive` | `tab-strip.module.css:152` | `--rtwiki-surface-chrome`: light `#f1f5f9` L .9683; dark default `#131822` L .2088 (classic `#1f1f1f` .2393, warm `#171412` .1940, mono `#141416` .1921) | **Inverted**: active tab is *darker* than the strip in both schemes (ΔL −0.0317 light, −0.0345 dark) → sunken "hole" in dark mode instead of connecting to canvas. Hover (`:143`, floating L4, dark `#27303f` L .3075) is *lighter* than the strip, so one control row shows three levels: hover L4 > strip L2 > active L1 | If active should connect to the document: active = L2 canvas. If it should merge into the toolbar (current comment `:147-150`): set strip = L1 chrome too. Pick one intent |
| Inactive tab separator | `tab-strip.module.css:97-106` | 1px `default-border`, fades on hover | Minor: a line between tabs, not shell | Optional removal |
| **4. Settings** `.workspace` | `src/web/features/settings/settings.module.css:10` | chrome L1 (all themes) | Correct for nav | None |
| `.nav` | `settings.module.css:27` | chrome L1 | After Phase 6 removed `border-right`, identical to content | Keep L1 |
| `.content` | `settings.module.css:126` | **No background** → inherits `.workspace` chrome L1 | **Flat-surface bug confirmed**: nav and body are the same colour; rulebook `:50` assigns "Settings form area" to L2 canvas | Add `background: var(--mantine-color-body)` |
| `.header` | `settings.module.css:145` | 1px `border-bottom` `default-border` | Structural line across the content top | Remove (or keep only as scroll boundary with rationale) |
| Stacked nav | `settings.module.css:109` | 1px `border-bottom` | Redundant once content is L2 (tonal step suffices) | Remove in stacked mode too |
| **5. Inventory** Toolbar row | `src/web/features/pages/page-workspace.module.css:27` | chrome L1 + 1px `border-bottom` against L2 content | Hairline between two different tones — rulebook §2.1 says none needed | Remove border (tone separates) |
| Rich toolbar area | `src/web/features/rich-editor/rich-editor.module.css:26` | chrome + 1px `border-bottom` | Same pattern | Remove if same role as toolbar row |
| File Note ebar (viewer scope) | `src/web/features/file-note/file-note-workspace.module.css:133` | 1px `border-bottom`; dropped in slot scope `:159` (row owns it) | Pre-relocation scope only; steady state clean | None (verify) |
| Right sidebar header | `src/web/features/workspace/right-sidebar.module.css:26` | 1px `--rtwiki-chrome-hairline` (black/white 9% mix, `customization.css:177-180`) | Within one L1 surface → rulebook-allowed hairline | Keep |
| Calendar toolbar | `src/web/features/calendar/calendar.module.css:11` | 1px `default-border` | Content region, not shell | Keep |
| Utility rail | `src/web/layout/utility-rail.module.css:11,42` | `border-right: none`, `border-top: none` | Clean | None |
| **6. Dark ladder** default | `src/web/theme/tokens.ts:173-184` | `#0d1118` → `#131822` → `#1a202c` → `#27303f` (Δ .0320/.0345/.0642; contrast 1.06/1.09/1.23) | Adjacent steps pass the project's `MIN_LADDER_STEP` .03 | None |
| classic-indigo dark | same | `#141414` → `#1f1f1f` → `#242424` → `#2e2e2e` (Δ .0480/.0210/.0409; contrast 1.12/1.06/1.14) | chrome→canvas **.0210 / 1.06** = the waived pair (`W-014`); swatch bands likely merge on real screens | Accepted waiver; optionally add 1px band separators inside the swatch graphic |
| warm-stone dark | same | `#0f0d0b` → `#171412` → `#211d1a` → `#2e2a26` (Δ .0333/.0402/.0537; contrast 1.06/1.10/1.18) | Lowest base lightness; steps perceptually comparable (Oklab-normalized) | None |
| mono-zinc dark | same | `#0b0b0d` → `#141416` → `#1c1c1f` → `#2a2a2e` (Δ .0416/.0356/.0589; contrast 1.07/1.08/1.19) | None | None |
| Swatch geometry | `src/web/components/theme-preview-swatch.module.css:8-40` | Preview 38px tall (`xl` 24 + `md` 14) minus 2px frame → ~12px per band; accent dot 10px | Bands are 12px tall with 1.06–1.15 contrast between adjacent ones; distinguishable for default/warm/mono, marginal for classic-indigo dark | Optional: taller bands or hairline separators |

## Affected tests (if these borders/surfaces change)

- `tests/browser/window-chrome.pwspec.ts:212-248` — band `borderBottomWidth` 0 and band ≠ `--rtwiki-surface-chrome` (would fail if band becomes chrome).
- `tests/browser/chrome-rows.pwspec.ts:41-70` — tablist/toolbar 0 borders and tint difference.
- `tests/browser/theme-s2-conformance.pwspec.ts:414-436` (status bar bg = `--rtwiki-chrome-bg`, border color), `:471-479` (settings workspace bg = `--rtwiki-surface-chrome`), `:704-718` (tab strip bg = `--rtwiki-chrome-bg`, active tab = `--rtwiki-surface-chrome`).
- `tests/browser/theme-c4-components.pwspec.ts:878,908,992,1004` — root `--rtwiki-surface-chrome` consumers.
- `tests/browser/theme-third-party.pwspec.ts:343-358` — `--rtwiki-surface-chrome` layer-precedence probe.
- `tests/browser/dashboard-chrome.pwspec.ts:161-224` (calendar border), `:102-137` (4×2 theme loop).
- `tests/browser/file-note-edit.pwspec.ts:696-699` — ebar host/row/preview border widths.
- `tests/browser/tree-geometry.pwspec.ts:425-427,588` — tree pane border widths (Navbar border change may shift readings).
- `tests/browser/document-surfaces.pwspec.ts:115,159`; `tests/browser/rich-workspace.pwspec.ts:305`; `tests/browser/markdown-appearance.pwspec.ts:174,561`; `tests/browser/diagram-workspace-layout.pwspec.ts:86` — top/bottom border width readings.
- `tests/browser/settings-nav.pwspec.ts` — swatch band/accent values (only if the swatch changes).
- `tests/theme-coverage.test.ts:98-99,175-176` — surface token emission; `tests/file-note-ui-helpers.test.ts:237` — chrome token mapping.
- `tests/theme-registry.test.ts:184` — comment only (no assertion).

## Open questions / tradeoffs

1. **Rulebook vs code for the tab strip** (L1 per `UI_UX_ARCHITECTURE.md:49` vs L2 in code): `AGENTS.md` says code is authoritative when they disagree, but the rulebook may express the intended design. Needs an owner call before touching it.
2. **Active-tab direction is mutually exclusive**: merge into toolbar (current, sunken in dark) or connect to document (VS Code-style, elevated in dark). One chrome tone cannot do both.
3. **Pure borderless vs hairline at the status bar**: rulebook §2.1 explicitly allows a hairline at the status-bar edge *if* the tones are identical; if the status bar moves to L1 chrome, no line is needed. Pick the surface first, then the border.
4. **Hover level**: tab hover currently uses L4 floating (`tab-strip.module.css:143`); L3 `default-hover` would keep hover below active elevation and avoid the three-level row.
5. **`withBorder={false}` on AppShell is one knob for all sections** (Header border already neutralized, Footer would lose its border too, which is desirable here).
6. **Swatch perceptibility**: classic-indigo dark chrome→canvas is 0.0210 (the waived pair); a 12px band at 1.06 contrast will merge on many displays. Options: taller bands, hairline separators inside the swatch (a graphic, not shell chrome), or accept the waiver.
7. **`--rtwiki-chrome-bg` may be deliberately canvas** (Trilium-style chrome = body colour, `fff890b` "compact chrome"); if so, the rulebook table should be corrected rather than the code.
