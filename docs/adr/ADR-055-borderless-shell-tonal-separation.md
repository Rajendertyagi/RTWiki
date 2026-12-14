# ADR-055: Borderless Shell Tonal Separation

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-14) |
| **Date** | 2026-12-14 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | **Only the surface/border clauses** of [ADR-052](ADR-052-file-note-chrome-homogeneity.md) decisions 2 and 4 (shared row chrome-surface/chrome-border styling; viewer ebar host chrome-surface + single bottom border) and [ADR-053](ADR-053-office-toolbar-row-placement.md) decision 3 (shared row owns the surface and the single bottom border). ADR-052 decision 2's fixed-height skeleton and ADR-053 decision 3's 40px height/padding fit are preserved. |
| **Remains unchanged** | [ADR-052](ADR-052-file-note-chrome-homogeneity.md) decision 5 and all other clauses; [ADR-053](ADR-053-office-toolbar-row-placement.md) all other decisions; [ADR-054](ADR-054-mantine9-native-theme-ssot.md) (ladder values, resolver, palettes); [ADR-045](ADR-045-file-note-chrome-ownership.md), [ADR-046](ADR-046-main-app-csp-removal.md), [ADR-048](ADR-048-sandbox-own-code-trust-model.md), [ADR-049](ADR-049-preview-diagram-dispatcher.md); waivers `W-004`, `W-013`, `W-014`. No accepted ADR is edited in place. |

## Context

The shell accumulated structural `1px` lines between regions that already differ in surface tone: the Mantine `AppShell` Navbar and Footer borders (header was already neutralized), the status bar's own top border stacked on the footer's, the toolbar rows' bottom borders, and the Settings header/stacked-nav rules. At the same time the tab strip painted the canvas while the active tab painted chrome, so the active tab read as a sunken hole in dark mode instead of connecting to the workspace. The Settings navigation and body were left the same chrome colour after the nav's right border was removed.

[UI_UX_ARCHITECTURE.md](../UI_UX_ARCHITECTURE.md) §2.1 already states the rule: separate by tonal step first, use a hairline only where two identical tones meet or for controls/floating layers. §2.3 already assigns the tab strip and status bar to L1 chrome and the workspace to L2 canvas. The code had drifted from that contract.

The owner chose Option A on 2026-12-14 after a read-only audit ([CHROME_SURFACE_AUDIT.md](../CHROME_SURFACE_AUDIT.md)): the outer shell frame is L1 chrome, the workspace is L2 canvas, and the active tab merges down through the toolbar into the document. A prior-art study of open-source systems supports the model: VS Code (`microsoft/vscode`, OSS) paints tab strip/sidebar/status bar in one chrome tone (`#181818` dark / `#F8F8F8` light) and the active tab as the editor surface (`#1F1F1F` / `#FFFFFF`) in both schemes; Radix Colors assigns steps 1–2 to backgrounds, 3–5 to component states and 6–8 to borders; Material 3 uses tonal elevation (lighter with elevation in dark, shadows only when needed); shadcn/ui uses low-alpha (10%) borders in dark; Trilium themes define the active tab as the content tone.

## Decisions

1. **Outer shell frame is L1 chrome.** Utility rail is L0 (`--rtwiki-surface-rail`); sidebar/page tree, tab strip, native window-chrome band, status bar and AppShell footer are L1 (`--rtwiki-surface-chrome`).
2. **The workspace is L2 canvas.** Active tab, toolbar row, toolbar bar, Office ebar host, editor header, document, dashboard (including its header) and Settings content use `--mantine-color-body`. There is no structural border between these regions.
3. **Hairlines are reserved.** A `1px` line is allowed only where two identical tones meet, for interactive control perimeters, and for floating layers. Kept structural examples: the right-sidebar header's low-alpha `--rtwiki-chrome-hairline`, inactive-tab separators, and the calendar's content toolbar. Content/card/input borders are unaffected.
4. **`AppShell` is borderless.** `withBorder={false}`; the Navbar's edge is owned by `PaneDivider` (hover/drag only) and the status bar carries no top border. No section draws a structural border.
5. **Tab states.** Strip = L1 chrome; active tab = L2 canvas; hover = L3 (`--mantine-color-default-hover`) and must never repaint the active tab. The active tab merges into the canvas toolbar below it.
6. **One name per level.** The `--rtwiki-chrome-bg` alias is deleted; L1 consumers reference `--rtwiki-surface-chrome` and the editor header references `--mantine-color-body`.
7. **Dark hairlines stay subtle.** Where a structural hairline is retained in dark mode, prefer the low-alpha `--rtwiki-chrome-hairline` pattern over a solid mid-gray, matching Radix step 6 / shadcn 10% guidance.

## Consequences

Easier: one tone model across desktop and browser modes; fewer stacked lines to keep in sync; the active tab is unambiguous in both schemes; Settings and the workspace share one ladder.

Harder: the active tab now relies entirely on the chrome↔canvas step (1.06–1.10 contrast; `classic-indigo` dark is the `W-014` pair and the weakest seam); hover is lighter than the active tab in dark mode by design; the Office ebar host must be an explicit canvas colour (not transparent) for the existing flush-equality specs; and the toolbar chain (row, bar, ebar host) must all stay on the canvas colour: any leftover chrome paint in it would show as a pill inside the canvas row.

## Revisit Conditions

A Mantine major upgrade that changes `AppShell` section borders or the variant-colour resolver; a ladder or palette change that moves the chrome↔canvas step; a decision to make hover match the active surface (VS Code behaviour); or any future request to reintroduce a structural hairline between shell regions.
