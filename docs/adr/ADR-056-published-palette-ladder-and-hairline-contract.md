# ADR-056: Published Palette Ladder and Hairline Shell Contract

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-14) |
| **Date** | 2026-12-14 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Precisely: [ADR-055](ADR-055-borderless-shell-tonal-separation.md) decision 1's status-bar/footer L1 sentence and its decisions 2, 3 and 4 (their carried-forward parts are restated here: decision 2's L2 region assignments and decision 4's `withBorder={false}`; only the no-border clauses change). [ADR-054](ADR-054-mantine9-native-theme-ssot.md) decision 2's `dark[6..9]` custom-step exception, the `default`/`warm-stone` dark tuple values and the four-theme roster insofar as `catppuccin` is added (decision 2's classic-indigo, `primaryShade` and accent clauses are preserved); decision 7's light-canvas value (now a theme-declared override while the default stays `#ffffff`); decision 8's schema field list and its deletion of `catppuccin.json`. The palette-source sentence at `ADR-054:62` is reconciled: Catppuccin's official palette is a permitted published source. |
| **Remains unchanged** | `schemaVersion: 1`, [ADR-054](ADR-054-mantine9-native-theme-ssot.md) decision 5's resolver stack and decision 6's Styles API, all other ADR-054 and ADR-055 clauses, [ADR-052](ADR-052-file-note-chrome-homogeneity.md) D5 and all other clauses, [ADR-053](ADR-053-office-toolbar-row-placement.md) D3's 40px height/padding fit and all other decisions, [ADR-045](ADR-045-file-note-chrome-ownership.md), [ADR-046](ADR-046-main-app-csp-removal.md), [ADR-048](ADR-048-sandbox-own-code-trust-model.md), [ADR-049](ADR-049-preview-diagram-dispatcher.md), `W-004`, `W-013`, `W-014`. No accepted ADR is edited in place. |

## Context

Real-monitor inspection after ADR-055 found two defects. First, the shell had been flattened into merged slabs: with every structural border gone, L1 Page Tree, Settings Nav, Tab Strip and Status Bar shared one exact colour, and the L2 Toolbar, Editor Header and Document shared another. Second, the hand-adjusted darkest steps (`#0f0d0b`, `#171412`, `#211d1a`, …) sat too close to black, so dark surfaces were muddy and indistinguishable.

A study of open-source systems ([CHROME_SURFACE_AUDIT.md](../CHROME_SURFACE_AUDIT.md), plus VS Code Dark/Light Modern, Zed One, Catppuccin, Obsidian, Nord, Tokyo Night, Radix Colors, Material 3, Primer and shadcn/ui) showed that mature systems either (a) publish every neutral step and separate structural regions by a tone step with a subtle low-alpha hairline only where tones are close, or (b) keep one chrome tone and give the active tab the content tone. RTWiki adopts both: published palettes, and a low-alpha hairline only at the seams the tone ladder cannot separate.

## Decisions

1. **Published dark palettes only.** Every shipped `dark` tuple value is a published step: Tailwind Slate/Stone/Zinc for `default`/`warm-stone`/`mono-zinc` (with `dark[6..9]` = official 700/800/900/950), Mantine Open Color for `classic-indigo`, Catppuccin's official palette for `catppuccin`. No hand-mixed dark hex.
2. **Fifth theme: Catppuccin.** Latte for light, Mocha for dark; `Crust → Mantle → Base → Surface0` maps to rail → chrome → canvas → floating. Accent is Mantine's official `violet` tuple (`primaryShade` starting `{light: 7, dark: 4}`).
3. **Declared canvas.** The compact schema gains optional `canvas: { light?, dark? }`; `resolveThemeSurfaces` reads it from the input or the parsed definition. `catppuccin` declares Latte Base `#eff1f5` as its light canvas. `schemaVersion` stays `1` (optional field; no theme JSON is persisted in the database).
4. **One hairline per unseparable seam.**
   - Utility rail L0, no border.
   - Status bar and AppShell footer: **L0 rail**, with exactly one `1px --rtwiki-chrome-hairline` top edge on the status bar.
   - Sidebar, Settings nav, tab strip, native window band: L1 chrome.
   - Active tab, toolbar row/bar, Office ebar host, editor header/file info bar, document, dashboard (incl. header), Settings content: L2 canvas.
   - `PaneDivider` carries a **resting** `1px` hairline; hover/drag keep their stronger highlight.
   - The tab strip draws one hairline via inset `box-shadow`, covered by the opaque full-height active tab.
   - There is exactly **one** L2 seam per surface: the editor-header bottom on page routes, or the surface's own header bottom on Dashboard/Settings. The toolbar↔editor-header seam stays line-free so the active tab merges through.
5. **`W-015`.** Catppuccin's own published surface steps are just under `MIN_LADDER_STEP = 0.03` for three adjacent pairs (light rail→chrome `0.0275`, light chrome→canvas `0.0243`, dark chrome→canvas `0.0273`); they are registered as a waiver rather than hand-adjusting the palette.

## Consequences

Easier: dark surfaces gain clear steps (0.05–0.11 Oklab L in the lifted themes) from values someone else maintains; the shell has a single documented seam rule; Catppuccin's proven Crust→Mantle→Base ordering arrives intact.

Harder: `W-015` broadens waivers; the declared-canvas field touches the shared schema/tokens path; mono-zinc's primary-as-text falls to `3.08:1` on the lifted canvas (`2.16:1` on floating) with no automated gate for that role; `classic-indigo` keeps its `W-014` near-invisible pair and `1.54:1` border; the 9% hairline may need raising to 12% after real screenshots.

## Revisit Conditions

If a theme's published palette changes upstream, if the ladder threshold or the `W-014`/`W-015` waivers change, if Mantine's variant resolver becomes scheme-aware, if a theme needs a canvas other than the declared field, or if the owner wants the hairline strength or the hover level revisited.
