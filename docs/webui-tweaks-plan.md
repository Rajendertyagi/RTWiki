# RTWiki Web UI Tweaks Plan (Queued)

Status: **Saved & locked (read-only research complete; waiting for Rust modularization pass to finish and pass audit before editing `D:\Temp\RTWiki`).**

## 0. Locked Stack Audit & Execution Order (Verified 2026-12-20)
Full audit of `package.json`, `src-tauri/Cargo.toml`, `docs/adr/ADR-047-diagram-official-engines.md`, and 2026 ecosystem alternatives completed before building further UI features.

### Package Decisions
- **KEEP (already best-in-class — do not replace):**
  - **Rust backend (`Cargo.toml`):** Tauri `2.12`, Axum `0.8`, `rusqlite` `0.43` (bundled+cache), Tokio, `anydoc`, `pdf_oxide`, `scraper`, `utoipa`.
  - **Core & UI:** React `19.3`, Vite `8.4`, TypeScript `7.0`, Biome `2.6`, Zod `4.6`, Mantine `9.8`, Tabler Icons `3.52`.
  - **Editors & Viewers:** BlockNote `0.57` (best React 19 + Mantine Notion-style block editor), CodeMirror `6`, Shiki `4.6`, Micromark `4`, `oxbox` (WASM JSX/TSX worker compiler), `pdfjs-dist` `6.5`, `@p10node/office-engine`.
  - **Official Diagram Engines:** Keep `@viz-js/viz@3.32.0` (Graphviz 16.1.3 WASM worker) and `@plantuml/core@1.2026.10` (official PlantUML TeaVM JS, MIT) as the single engines across ALL surfaces.
  - **Scoped keep:** retain exact `@dnd-kit/core@6.3.1` as the selected `react-arborist@5.3.1` peer and for diagram-block reordering; do not add a second DnD framework.
- **REPLACE / UPGRADE (only 3 foundation changes needed):**
  1. **Sidebar Tree (§12):** Replace `wunderbaum` (`0.15.0`) → **exact `react-arborist@5.3.1`**. The authoritative implementation requirements are in `docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md` §0A `WP-3A`; that decision supersedes the older headless-tree research in this file.
  2. **Workspace Tabs & Split Panes (§13):** Replace custom `TabStrip` → **`dockview-react` (`8.11.1`, MIT)** for Trilium/Obsidian-grade tabs, splits, colored tab groups, maximize, and `toJSON`/`fromJSON` persistence.
  3. **Diagrams (§9D + §9G):** Upgrade `mermaid` `12.3.0` → **`13.0.x`** (DOM-free core, lazy 34-diagram loading or `@mermaid-js/mermaid-max` if HTML labels/math/ELK plugins are needed), **AND retire duplicate `@p10node/graphviz` + `@p10node/plantuml`** by switching the last remaining inert HTML preview path (`preview-document.ts:258`) to host-side `DOMParser` pre-rendering through the single official dispatcher (`renderDiagramSvg`).

### Locked Execution Order (Zero Throwaway Work)
1. **Finish Rust backend migration (Phases 1–3)** on `feature/rust-backend-migration`.
2. **Land the 3 frontend foundation upgrades** in isolated commits:
   - Step A: `wunderbaum` → exact `react-arborist@5.3.1` (authoritative details in the unified roadmap §0A `WP-3A`)
   - Step B: Custom `TabStrip` → `dockview-react` + slim `WindowChrome` + per-panel flush `Map` (§1, §5, §13)
   - Step C: `mermaid` `12.3.0` → `13.0.x` + retire `@p10node/graphviz` & `@p10node/plantuml` via inert host-side pre-rendering (§9D, §9G)
3. **Apply all visual/UX tweaks (§2–§11)** cleanly on top of the final foundation.

## 1. Slim Top Window Chrome Bar (No "RTWiki" Label) + Home Watermark / Default Root State
*(Aligned with §13 Dockview architecture.)*
- **Current code:** `src/web/components/window-chrome.tsx:144-146` renders `<span className={classes.titleText} data-tauri-drag-region>{UI_TEXT.appName}</span>` beside the legacy topbar `tabSlot`.
- **Change:**
  - Remove the `titleText` span (and its unused CSS rule in `window-chrome.module.css`).
  - Turn `WindowChrome` into a **slim Tauri top bar** (window drag region + Back/Forward + Quick Finder trigger + Windows min/max/close controls) sitting cleanly above `DockviewReact`, so OS caption buttons never collide with split-pane tab headers.
  - Default startup / empty workspace state shows **Home / Root** cleanly (via Dockview's `watermarkComponent` when no note tabs are open, or a default Root/Home anchor tab on fresh boot).
- **Files to check before coding:** `src/web/components/window-chrome.tsx`, `src/web/components/window-chrome.module.css`, `src/web/layout/app-shell.tsx`, `src/web/App.tsx`.

## 2. Replace Left-Hand Rail Home Icon with a Better RTWiki Icon
- **Current code:** `src/web/layout/utility-rail.tsx:78-90` renders `<IconHome size={18} />` inside the top button calling `onHome`.
- **Change:**
  - Design a clean, sharp inline SVG **RTWiki brand mark** (crisp at 18–20px in both light and dark modes, matching the rail's stroke/fill aesthetic).
  - Replace `<IconHome size={18} />` with the new RTWiki icon while keeping it linked to `onHome` (home page / root folder) and preserving `activeHome` visual state + tooltip/accessible label.
- **Files to check before coding:** `src/web/layout/utility-rail.tsx`, `src/web/layout/utility-rail.module.css`, and any existing RTWiki SVG/icon assets in `public/` or `src-tauri/icons/`.

## 3. Status Bar Overhaul (Unified, Taller, Trilium-Style Right Side, Better Breadcrumb)
- **Why it currently looks like two bars:**
  - `src/web/features/workspace/status-bar.tsx` is a single `<AppShell.Footer>` bar using `justify-content: space-between` to push `.left` (page icon, page type label, duplicate Home button, breadcrumb) and `.actions` (word count, modified time, backlinks, outgoing links, note info, save state) to opposite edges.
  - Because `LAYOUT.statusBarHeight` is only `28px` (`src/web/config/index.ts:134`) with `font-size: 0.85em` and `1px` vertical crumb padding, it feels squished and visually fragmented.
- **Locked decisions:**
  - **Keep ALL right-side info & actions (Trilium style):** Keep word/char count, modified time, backlinks dropdown, outgoing links dropdown, note-info popover, and save state cleanly grouped on the right side (plus any future Trilium-style status info).
  - **Height & typography:** Bump `LAYOUT.statusBarHeight` from `28` to `34`–`36px` (adjust `statusBarFontSize`, `statusBarActionHeight`, and padding tokens in `src/web/config/index.ts` and `status-bar.module.css`).
  - **Clean up left-side duplication:** Drop or simplify the duplicate Home icon (`status-home`) and redundant `pageTypeLabel` next to the breadcrumb (keep page type in Note Info popover and via the page's icon badge).
  - **Breadcrumb polish:**
    - Replace raw Unicode `›` (`status-bar.tsx:190-192`) with Tabler `<IconChevronRight size={13} stroke={1.75} />`.
    - Make `.crumb` `display: inline-flex; align-items: center; gap: 4px;` so ancestor icons and text sit on the exact same vertical midline.
    - Give ancestor crumbs muted color with clean hover pill, and make the current page title slightly bolder (`font-weight: 500`) and full contrast.
- **Files to check before coding:** `src/web/features/workspace/status-bar.tsx`, `src/web/features/workspace/status-bar.module.css`, `src/web/config/index.ts`, `src/web/layout/app-shell.tsx`.

## 4. Left-Hand Tree Pane Redesign (Synced with Unified Roadmap `WP-3A`)
Confirmed from screenshots (`image_99db7b.png`, `image_a76858.png`, Trilium reference `image_a7601d.png`) and live disk inspection of `src/web/layout/sidebar.tsx`, `src/web/layout/sidebar.module.css`, `src/web/features/sidebar/page-tree.module.css`, and `src/web/theme/customization.css`:

### 4A. Ghost scrollbar arrows (`▲`/`▼`) & scrollbar stuck below "Root"
- **Verified root causes:**
  1. Wunderbaum forces `overflow-y: scroll` on its container (`src/web/features/sidebar/` has zero `overflow-y` rules), so even an **empty 0-page tree** renders a dead vertical scrollbar starting below `Root` and `"Create your first page to get started."`.
  2. `.rtwiki-scroll` (`src/web/theme/customization.css:380-412`) omits `::-webkit-scrollbar-button { display: none; }`, leaving Windows WebView2 native arrow buttons visible app-wide.
  3. `Root` (`sidebar.tsx:369-382`) sits as a separate `<UnstyledButton>` outside `<PageTree>`, using a fake `--wb-icon-outer-width` spacer hack (`sidebar.module.css:105`).
- **Planned fix (`WP-3A`):**
  - Add `.rtwiki-scroll::-webkit-scrollbar-button { display: none; }` in `src/web/theme/customization.css` (fixes phantom arrows app-wide).
  - Replace Wunderbaum with `react-arborist@5.3.x` (latest `5.3.4` checked in `WP-3A` Step 1) with a **pinned `Root` row** directly above Arborist's single `overflow-y: auto; overflow-x: hidden;` virtualized scroll list — mount **no** scrollable `<Tree>` when `pages.length === 0`.
  - Keep `Root` outside sorting/filtering/`Ctrl+A`/drag-reordering while driving both `Root` and every Arborist row from **one shared RTWiki row token set** (zero `--wb-*` leftovers).

### 4B. Replace the 4-icon row with one quiet bottom-right `⋮` button (Trilium style)
- **What's currently cluttering the top (`sidebar.tsx:222-319`):** `.treeToolbar` renders 4 buttons (`Locate active`, bright blue `Follow active` square, `Collapse all`, `Settings` gear) directly under `Search pages...`.
- **Planned fix (`WP-3A`):**
  - Delete `.treeToolbar` completely (saves vertical space and removes the distracting filled active toggle).
  - Anchor **one subtle circular `⋮` trigger** in the **bottom-right corner** of the tree pane (with bottom scroll padding inside the tree list so the last row always scrolls clear of the button — avoiding SiYuan `#9750`).
  - Clicking it opens a clean, grouped popover menu: **Actions** (`Locate active`, `Expand all`, `Collapse all`), **Behavior** (`Follow active` switch, `Backlink counts` switch, **`Tree guide lines` switch** to show/hide indent lines, persisted in `layout-preferences.ts`), and **View** (`Sort order`, `Row density`).
  - Row UX details (Trilium + SiYuan benchmarks + preview sign-off): crisp rotating Tabler SVG chevrons on every parent (`node.children.length > 0`, equal-width invisible spacer on leaves), subtle toggleable vertical indent guide lines, quiet collapsed child counts on folded parents, quiet hover/focus **`+`** (add child) and **`⋯`** (menu) actions without shifting titles, clear drag-drop zones (row middle = nest as child; hairline between rows = reorder as sibling), live search highlighting, and native React JSX escaping for titles/tooltips.

### 4C. Sleeker tree search box (alone at the top)
- **Current code:** Bare `SearchInput` (`src/web/components/search-input.tsx`) sitting above the old 4-icon row.
- **Planned fix:**
  - Soft borderless tonal surface with subtle focus ring, crisp search icon, clear (`×`) button when non-empty, and subtle shortcut hint (`Ctrl+F` / `Ctrl+K`) when empty — sitting cleanly alone at the top of the pane.

## 5. Clear Surface Separation: Window Bar → Dockview Tab Header → Toolbar → Info Bar → Page Canvas
*(Aligned with §13 Dockview architecture.)*
- **Why everything merges right now:**
  - Currently the tab bar, toolbar (`src/web/features/workspace/document-toolbar.module.css`), info bar, and page surface share nearly identical flat tones with no clear step or hairline between layers—collapsing into one indistinguishable slab.
- **Planned surface hierarchy (works in both light & dark themes, using `--rtwiki-surface-*` tokens mapped to Dockview `--dv-*` theme variables):**
  1. **Slim Window Bar + Dockview tab header backdrop:** Quietest/recessed chrome tone (`--rtwiki-surface-chrome`), inactive tabs muted with subtle separation; active split group gets a clear subtle accent so focused vs. unfocused split panes are obvious at a glance.
  2. **Active Dockview tab + Document Toolbar row:** One distinct lifted surface step (`--rtwiki-surface-elevated`) so the active tab connects cleanly to its pane's toolbar, clearly separated from both the tab backdrop above and the page canvas below.
  3. **Info bar row:** Slightly quieter secondary strip directly under the toolbar with a crisp `1px` bottom hairline (`--rtwiki-chrome-hairline`) framing the start of the document.
  4. **Page canvas:** Clean primary reading surface (`--mantine-color-body`), clearly distinct from the chrome/header rows above it.
- **Files to check before coding:** Dockview theme stylesheet / CSS variables, `src/web/features/workspace/document-toolbar.module.css`, `src/web/theme/css-variables.ts`, `src/web/theme/customization.css`.

## 6. Unified Info Bar & Page Details Across All Page Types
- **Problems reported:**
  - The info bar doesn't feel polished/distinct.
  - The **Page Details / Page Info** icon currently appears *on the page body* on some pages—needs to move into the **info bar**.
  - Not all page types render the info bar—**every** page type needs the info bar and access to Page Details consistently.
- **Planned changes:**
  - Render one shared **Info Bar** host at the workspace shell level for **all** page types (Rich Note, Markdown, HTML, Diagram, Mind Map, attachment/legacy, etc.) instead of letting individual editors opt in/out.
  - Move the **Page Details / Page Info** trigger icon from the page body into the Info Bar (consistent position, right-aligned or paired cleanly with title/metadata controls, wired to the existing Page Info / right-sidebar details view).
  - Keep Info Bar height, padding, font, and subtle hairline consistent across all page types so switching tabs never makes the header jump.
- **Files to check before coding:** `src/web/App.tsx`, `src/web/features/workspace/right-sidebar.tsx`, `src/web/features/workspace/document-toolbar.tsx`, and individual page/editor view wrappers under `src/web/features/`.

## 7. Home / Dashboard Cards, Header & App-Wide Borderless Aesthetic
Confirmed from screenshot (`image_a4397b.png`) and read-only inspection (`src/web/features/dashboard/dashboard.tsx`, `src/web/features/dashboard/dashboard.module.css`).

### 7A. App-wide design direction (apply across all queued tweaks)
- **Borderless / hairline-only with tonal color variation:** Move away from visible boxed `1px` borders around cards, panels, and inputs. Separate surfaces using subtle stepped background colors (recessed chrome -> neutral canvas -> softly elevated cards/popovers), reserving faint hairlines only where two similar surfaces meet.

### 7B. Dashboard header (`Pages` / `RTWiki — 22 pages`)
- **Current issue:** Bare, static text (`Pages` and `RTWiki — 22 pages`) with no useful info or quick actions.
- **Planned upgrade:**
  - Replace `RTWiki — 22 pages` with richer at-a-glance info (e.g., total count + compact breakdown by type, like `22 pages · 20 notes · 1 diagram · 1 HTML`, or `Updated today` when applicable).
  - Add a clean compact header bar with quick actions: e.g., **New Page** button, **Sort** (Recent / Title / Type), and optional **Grid / List** view toggle.

### 7C. Home page cards (shape, info, borderless styling)
- **Current issues:**
  - Heavy visible box borders around every card (and bright blue border ring on hover/active).
  - Too much tall empty space inside empty cards repeating `"No content yet"`.
  - Sparse metadata jammed into bottom-right (`Rich Note` + raw `11/27/2026` date).
- **Planned upgrade:**
  - **Borderless tonal cards:** Remove boxed borders; give cards a slightly lifted background tint vs. the dashboard canvas, gentle hover lift/tint shift (no harsh blue outline box), and soft rounded corners (`10–12px`).
  - **Tighter, smarter shape:** Shorter, balanced card proportions so empty notes don't look like giant empty rectangles; cleaner compact preview (2–3 lines max) with a very subtle muted placeholder or icon-first layout for empty notes.
  - **Better card info:**
    - Top row: crisp page type/identity icon + title + subtle `⋮` menu (fade in cleanly on hover/focus).
    - Optional middle: concise preview snippet (or miniature diagram indicator for Diagrams).
    - Bottom row: compact page-type pill (or subtle dot + label) on the left, **relative date** (`2h ago`, `Dec 13`) on the right (with full timestamp on hover), plus parent/folder hint when nested.
- **Files to check before coding:** `src/web/features/dashboard/dashboard.tsx`, `src/web/features/dashboard/dashboard.module.css`, page card component & `UI_TEXT.emptyPagePreview` in `src/web/config/index.ts`.

### 7D. Trilium Notes Grid View Reference (from `docs.triliumnotes.org` & `TriliumNext` GitHub)
- **Empty notes show child links, not dead whitespace:** If a note has no body text, list its child pages right inside the card for quick navigation instead of repeating `"No content yet"`.
- **Type-aware previews:** Rich/Markdown notes show a clean text snippet; code/HTML shows a plain formatted snippet; diagrams show a compact diagram preview/indicator; files/PDFs show compact file metadata. (Always keep previews plain-text or sanitized—never inject raw unsanitized HTML.)
- **Calm, scannable typography & padding:** Generous internal padding (~`16px 18px`), slightly bolder title hierarchy, comfortable line height, and responsive `repeat(auto-fill, minmax(...))` grid columns.
- **Adapted to RTWiki's borderless rule:** Keep cards borderless with a subtle tonal background step (no boxed `1px` border or harsh blue ring) and quiet hover tint/lift.

### 7E. Locked Hybrid Card Spec (RTWiki + Trilium Notes)
- **Top row:** Page/file type icon + bold readable title + subtle `⋮` button (fades in on hover/focus).
- **Middle (Trilium-style content area):**
  - Notes with content: clean 2–3 line plain-text/sanitized preview with comfortable line height.
  - Empty notes that have children: clickable list of child notes inside the card (instead of `"No content yet"`).
  - Type-aware previews: formatted snippet for code/HTML, diagram preview/indicator for diagrams, compact file info for PDFs/attachments.
- **Bottom row (RTWiki identity + date):** Compact file/page type pill **with icon** on the left + **relative date** (`2h ago`, `Dec 13`) on the right (full timestamp on hover).
- **Interactions:** Both **right-click context menu** on the card and the subtle `⋮` button open the same page actions (Open, Rename, Duplicate, New child, Export, Delete).
- **Visual style:** Borderless tonal card (lifted background tint vs. dashboard canvas, no `1px` box border or harsh blue ring), soft `10–12px` corners, subtle hover tint/lift.

## 8. Toolbar Cleanup (Duplicate JavaScript Controls & Better Edit/Preview Toggle)
Confirmed from read-only inspection of `src/web/features/html-editor/html-editor.tsx:422-462`, `src/web/components/active-content-badge.tsx`, and `src/web/features/render-note/render-note-workspace.tsx:315`:

### 8A. Remove duplicate JavaScript On/Off controls from the toolbar
- **What's there right now (redundant!):** The HTML editor toolbar (`jsGate` at `html-editor.tsx:445-458`) renders **three** separate items for the same `content.jsEnabled` flag right beside each other:
  1. A `Switch` (`js-enabled-toggle`, *"Enable JavaScript in preview"*)
  2. An `IconInfoCircle` tooltip (*sandbox hint*)
  3. `<ActiveContentBadge>` (*"JavaScript off"* / *"JavaScript on"* dropdown menu)
  - `<ActiveContentBadge>` is also rendered in `src/web/features/render-note/render-note-workspace.tsx:315`.
- **Planned cleanup:**
  - Remove the `Switch`, the extra sandbox `IconInfoCircle`, and the `"JavaScript off"` badge from the toolbar completely so the toolbar stays lean and focused.
  - Before coding, confirm one behavior call: whether HTML previews should default to **JS enabled** (personal offline app, interactive pages just work) or keep the per-page toggle tucked quietly inside **Page Details / Page Info** instead of the toolbar.

### 8B. Better Edit / Preview toggle
- **Current code:** `html-editor.tsx:425-444` renders a plain `variant="subtle"` `<Button>` (`html-view-toggle`) switching between `split` and `preview` with a single label flip.
- **Planned upgrade:**
  - Replace with a crisp, unmistakable **compact `SegmentedControl`** (`Edit` | `Preview`, or `Edit` | `Split` | `Preview` where supported) styled to match the borderless tonal aesthetic, so the active mode is obvious at a glance.
  - Audit and organize the remaining toolbar groups consistently (formatting / insert / actions / right-aligned mode toggle) across Markdown, Rich Note, and HTML surfaces.
- **Files to check before coding:** `src/web/features/html-editor/html-editor.tsx`, `src/web/features/render-note/render-note-workspace.tsx`, `src/web/components/active-content-badge.tsx`, `src/web/features/workspace/document-toolbar.tsx`, `src/web/features/workspace/toolbar-model.ts`.

- **Decision (Locked):** Keep **one compact JS On/Off toggle switch** on the toolbar with a clear hover **tooltip** (e.g., *"Enable JavaScript in preview"*) and `aria-label`. Remove the redundant `"JavaScript off / on"` text badge (`<ActiveContentBadge>`) and the extra standalone info-circle icon (`IconInfoCircle`) so it's a single crisp control instead of three.

### 8C. Render Note (React) Toolbar & App-Wide Shared Edit/Preview Toggle
Confirmed from read-only inspection of `src/web/features/render-note/render-note-workspace.tsx:289-331`:
- **Remove `"Rendering on / off"` text badge (`ActiveContentBadge`, lines 315–327):** Replace with the **same single compact toggle switch + hover tooltip** (*"Enable rendering in preview"*) used on HTML pages. That lets us retire the noisy `<ActiveContentBadge>` text pill from toolbars across the whole app.
- **Better `JSX` / `TSX` selector (lines 302–314):** Currently a `92px` `<Select>` dropdown for just two options. Replace with a sleek, one-click compact **`SegmentedControl`** (`JSX | TSX`).
- **One shared `<ViewModeToggle />` component across the whole app:** Right now `html-editor.tsx` (`html-view-toggle`) and `render-note-workspace.tsx` (`render-view-toggle`) each hand-code separate subtle buttons. Extract **one shared compact segmented toggle** (`Edit` | `Preview`, with optional `Split` where supported) and place it in the **exact same right-aligned toolbar slot** on every page type that supports Edit/Preview (HTML, Render Note / React, Markdown, etc.).

  - **Auto-detect + manual `JSX | TSX` override:** On new/pasted/imported code (before the user manually overrides it), auto-detect `TSX` vs `JSX` using a lightweight TS-syntax check (`interface `, `type X =`, type annotations like `: string`/`: number`/`: React.`, `as `, `enum `, generics). Keep the compact **`JSX | TSX`** segmented toggle (no noisy 3rd "Auto" button) so the active mode is always visible and one click locks/overrides it for that page.

- **Unified 3-mode `<ViewModeToggle />` (Locked):** Standardize all three options everywhere Edit/Preview applies (HTML, Render Note / React, Markdown, etc.):
  1. **Edit** — full-width editor only
  2. **Split** — side-by-side editor + live preview
  3. **Preview** — full-width preview only
  *(Fixes the current mismatch where `html-editor.tsx` only flips between `split` and `preview` with no standalone `Edit` mode, and ensures every surface uses the exact same 3-way segmented control in the same right-aligned toolbar slot.)*

## 9. Diagrams & Diagram Page (Borderless + Transparent Canvas)
Confirmed from read-only inspection of `src/web/features/visual-pages/diagram-canvas.tsx`, `diagram-block-card.tsx`, `diagram-toolbar.tsx`, and `src/web/features/rich-editor/blocks/diagram-render.ts`:

### 9A. Remove borders & paint directly on the page (Recommended Default)
- **Remove all boxed borders** around diagram blocks (`DiagramBlockCard`) and diagram views so they match the app-wide borderless/hairline aesthetic.
- **Transparent diagram background by default:** Render diagrams straight onto the page canvas (no solid card box behind every diagram).
  - **Light mode:** All 3 engines (Mermaid, PlantUML, Graphviz) sit cleanly on the page background.
  - **Dark mode exception:** Mermaid uses its native dark/transparent theme straight on the page. Keep the existing automatic soft tonal surface fallback (`classes.lightSurface` triggered by `svgHasWhiteFullCanvasBackground` in `diagram-canvas.tsx:139`) **only** when a PlantUML/Graphviz SVG has a baked-in light canvas that doesn't dark-adapt cleanly.
- **Hover-only floating controls:** Fade in Edit / Zoom / Fullscreen / Drag / Delete controls only on hover/focus as a compact floating pill, leaving the resting diagram completely quiet and uncluttered.

### 9B. Additional diagram rough spots noted (ready to prioritize)
- Unify Diagram page editing with the same `Edit | Split | Preview` mental model where practical.
- Improve Home page diagram card previews (show engine badge + block count or clean miniature preview instead of a generic `"Diagram"` placeholder).
- Keep the `@plantuml/core` / `@viz-js/viz` vs. `@p10node/*` duplication and oversized files (`mermaid-workspace.tsx`, `diagram-render.ts`, `diagram-view.tsx`) noted for later cleanup.

### 9C. Best-Practice Upgrades (from Obsidian, Better Mermaid, Typora, Notion & NN/G)
- **Dark-mode readability tuning:** Slightly thicken/brighten connector lines & arrows, darken subgraph fills, and brighten cluster titles in dark mode so diagrams stay crisp directly on the dark page canvas (no white box needed unless the SVG truly bakes in a light background).
- **Cursor-centered zoom, drag-to-pan & full-screen expand:** Never let wide flowcharts or timelines get squished into unreadable tiny text. Support clean `Fit` / `100%` reset, smooth cursor-centered zoom + drag pan, and a one-click full-screen viewer with subtle translucent floating controls.
- **Hover-only floating pill (quiet at rest):** Fade in Edit / Expand / Copy / Export / Drag / Delete only on hover or focus so diagrams read as clean ink directly on the page.
- **Right-click quick export (Typora pattern):** Right-click any diagram to Copy Image or Save as `SVG` / `PNG (2x)`.
- **Keep last good diagram on typo:** While editing in Split mode, keep the last valid SVG visible with a compact error notice rather than wiping the whole diagram on every incomplete keystroke.
- **Visual signifiers without heavy borders (NN/G flat-design rule):** Use clear hover tint/cursor feedback and standard recognizable icons on interactive controls so borderless UI still feels obvious to click.

### 9D. Mermaid v13.0.0 Upgrade (Current: `12.3.0` in `package.json:76`)
- **Release status (checked Dec 17, 2026):** `mermaid@13.0.0` just published (~11 hours ago on npm / GitHub releases `4a84602`; npm `@latest` tag may still point to v12 while v13 rolls out).
- **Why it's a HUGE win for RTWiki (speed + RAM + offline):**
  - Ground-up rewrite with a **DOM-free core** (`@mermaid-js/core`) — runs cleanly in browsers **and web workers**.
  - **Up to ~50–100× faster** rendering and **~4× smaller** loaded size (~202 KB gzip vs ~789 KB gzip in v12 comparison).
  - **Zero third-party runtime deps** in core, deterministic SVG output, and built-in resource limits (nodes/edges/depth/output).
  - Optional ASCII/text output (`{ format: 'ascii' }`).
- **Breaking changes to check before upgrading:**
  - `mermaidAPI` removed (audit `src/web/features/rich-editor/blocks/mermaid-render.ts` for any usage).
  - Labels are **SVG text by default** (basic tags `b, i, u, s, sub, sup, br` only; DOMPurify removed from core). Check if we need `@mermaid-js/plugin-html-labels` (HTML/Markdown labels), `@mermaid-js/plugin-math`, `@mermaid-js/plugin-icons`, or `@mermaid-js/layout-elk` (`mermaid-max` bundles all of them).
  - Pin exact version (`13.0.0` or newer `13.0.x` patch if available by upgrade time) and re-run `diagram-render` / Playwright diagram tests after upgrading.
- **Recommended timing:** Do the Mermaid v13 upgrade as a **dedicated isolated step** (separate commit from layout/CSS tweaks) so any visual or parser regression is trivially easy to spot and roll back.

### 9G. Retire Duplicate `@p10node/graphviz` & `@p10node/plantuml` (Single Official Dispatcher Everywhere)
Verified against `ADR-049`, `src/web/features/rich-editor/blocks/diagram-render.ts`, `src/web/features/html/preview-document.ts`, and `vite.diagram-frame.config.ts` (2026-12-20).

- **Why this is clean and safe:** `ADR-049` already moved Render Notes and Authored HTML previews onto the single official dispatcher (`renderDiagramSvg`). The **only** remaining consumer of `@p10node/graphviz` and `@p10node/plantuml` is the static **inert HTML preview** (`preview-document.ts:258`), which currently forces a 1.36 MB generated inline bundle (`diagram-runtime-source.ts`) and a second Vite build pipeline.
- **Best-practice implementation (zero unsandboxing, zero inline JS):**
  1. **Fast-path check:** If the inert HTML string does not mention `mermaid`, `plantuml`, or `graphviz`, skip parsing completely (0 ms overhead for normal HTML files).
  2. **Inert host-side parsing:** Parse static HTML with `new DOMParser().parseFromString(html, 'text/html')` (HTML5-spec inert document: no script execution, no image/network fetches).
  3. **Render through `renderDiagramSvg`:** Query matching diagram `<pre>` blocks (`pre.plantuml`, `pre.graphviz`, `pre.mermaid`, `pre > code.language-*`, skipping `<template>` contents, capped at e.g. 50 blocks per file), pass an `AbortSignal` for instant cancellation on navigation/tab switch, and reuse the shared SVG cache, `@viz-js/viz` worker timeout, dark-mode remap, and `sanitizeDiagramSvg` sanitizer.
  4. **Substitute & serialize cleanly:** Replace each `<pre>` in the inert `Document` with the sanitized SVG wrapper (same ADR-049 `data-rt-diagram-language` / `role="alert"` bounded error contract), serialize (`<!DOCTYPE html>
` + `doc.documentElement.outerHTML`), and pass to the **still-sandboxed** `iframe.srcdoc` with its strict CSP intact.
- **Files & packages deleted once migrated:**
  - Packages: `@p10node/graphviz`, `@p10node/plantuml` (keep `@p10node/office-engine` for File Notes).
  - Build/runtime files: `vite.diagram-frame.config.ts`, `scripts/build-diagram-runtime.ts`, `scripts/check-diagram-runtime-drift.ts`, `src/web/features/html/diagram-frame-runtime.ts`, `src/web/features/html/diagram-runtime-source.ts` (and drop the `build-diagram-runtime` step from `dev:web` / `build:web`).
- **Result:** 100% diagram parity (official Graphviz, official PlantUML, and Mermaid v13) on every surface including inert HTML files, faster builds, lower RAM, and zero duplicate diagram packages.

### 9E. Locked Layout Model: Smart Row/Column Flow Grid (Not Freeform X/Y)
- **User vision:** The Diagram Page should look like a **clean, borderless finished page** at rest—big diagrams stretch **full width**, while smaller diagrams sit **2–3 side-by-side in the same row**. Controls stay hidden until hover, select, or right-click.
- **Technical approach (clean, reliable, zero overlap):** A simple **snap-to-row flow grid** (CSS Grid / flex-wrap with clean width presets: **Full**, **2/3**, **Half**, **1/3**, plus height resize).
  - Big flowcharts/timelines → **Full width** row.
  - Medium diagrams → **2 per row (Half)**.
  - Small diagrams → **3 per row (1/3)**.
  - **Drag to reorder** directly into rows/columns; **corner/edge resize** snaps cleanly so margins and edges always stay aligned.
  - **Auto-reflows** cleanly when the window is narrower (no overlapping or squished unreadable text).
  - **Quiet at rest, controls on demand:** Zero visible boxes, borders, grips, or `Block #1` headers when reading. Hover, select, or right-click reveals the subtle boundary, drag handle, resize handle, and context menu (Edit, Engine, Width preset, Fit/Zoom, Fullscreen, Copy/Export `SVG`/`PNG`, Delete).

- **Correction (Locked — User Controls Exact Size):** Do **NOT** force-snap widths. Use **free-size drag resize** (exact width & height chosen by the user for readability) inside a **gentle flowing row layout** (`display: flex; flex-wrap: wrap;` with clean gap):
  - Two or three smaller diagrams that fit at the user's chosen widths automatically sit **side-by-side in the same row**.
  - Dragging a text-heavy diagram bigger expands it smoothly for easy reading and naturally wraps the next diagram onto the row below—no overlap, no forced snapping fighting the user.
  - Right-click context menu can offer *optional* quick shortcuts (`Fit`, `Half`, `Full width`), but never overrides custom dragged dimensions.

### 9F. Full Design Checklist for the Diagram Page (Edge Cases to Nail Before Coding)
1. **Free Resize + Non-Destructive Narrow Windows:** Persist exact custom dragged width & height per block (no forced snap). When the window is narrower than a block's saved width, render `max-width: 100%` so it fits with zero horizontal page scroll while keeping the saved full-window width intact.
2. **Quiet Page at Rest, Controls on Demand:** Zero borders, grips, resize corners, `Block #1` labels, or toolbars when reading. Show subtle outline, drag grip, corner resize handle, and tiny floating pill/context menu only on hover, select, or right-click.
3. **Separate "Box Size" from "Inner Zoom":**
   - Dragging the block corner changes **box size on the page** (layout).
   - Zoom/pan (or one-click **Fullscreen viewer**) peeks inside dense diagrams without disturbing the saved page layout. Default resting state is clean fit-to-box.
4. **Transparent Background + Smart Dark-Mode Handling:** Paint directly on the page canvas; keep soft light-surface fallback *only* for light-baked PlantUML/Graphviz SVGs in dark mode; apply dark-mode readability tuning (brighter arrows/lines, darker subgraphs, crisp titles).
5. **Predictable Multi-Block Drag & Undo:** Smooth drop placeholder when rearranging blocks between/within rows; Undo/Redo covers accidental resize, reorder, or delete.
6. **Non-Destructive Live Editing + Shared Toolbar:** Same `Edit | Split | Preview` control as HTML/React/Markdown; keep last valid SVG visible on syntax typo during typing; right-click quick actions include `Edit`, `Engine`, optional `Compact / Half / Full width` shortcuts, `Fit / Fullscreen`, `Copy / Export SVG & PNG (2x)`, `Duplicate`, `Delete`.
7. **Mermaid v13 Upgrade (Isolated Commit):** Move from `12.3.0` to `13.0.0` (separate step) for faster, smaller, DOM-free rendering once layout/CSS changes are verified.

## 10. App-Wide Toolbar Unification (All 7 Page Types)
Confirmed from read-only inspection of `src/web/features/pages/page-workspace.tsx:260-365`, `source-toolbar-bridge.tsx`, `rich-toolbar-bridge.tsx`, and `diagram-toolbar.tsx`:

| Page Type | Current Toolbar | Problem / Drift | Planned Unified Layout |
|---|---|---|---|
| **Rich Note** | `DocumentToolbar` (`rich-toolbar-bridge.tsx`) | No drift on shell | Formatting commands left |
| **Markdown** | `DocumentToolbar` + `markdownViewSwitch` | Custom view switch | Formatting left · shared `<ViewModeToggle />` (`Edit \| Split \| Preview`) right |
| **Code** | `DocumentToolbar` + `codeViewSwitch` | Custom view switch | IDE commands left · shared `<ViewModeToggle />` right |
| **HTML** | `DocumentToolbar` + `jsGate` (`source-toolbar-bridge.tsx`) | Only flips `Split`/`Preview` (no `Edit`); 3 duplicate JS controls | Source commands left · **1 compact JS toggle w/ tooltip** + shared `<ViewModeToggle />` right |
| **Render / React** | `DocumentToolbar` + `renderToolbarTrailing` | Bulky JSX/TSX dropdown; `"Rendering on"` text badge; custom view button | Source commands left · **`JSX \| TSX` segmented (w/ auto-detect)** + **1 compact Render toggle w/ tooltip** + shared `<ViewModeToggle />` right |
| **Diagram** | `DocumentToolbar` (`diagram-toolbar.tsx`) | Empty formatting slot; no view-mode switch | `Add Diagram` + `Templates` left · shared `<ViewModeToggle />` right |
| **File Note** | Custom `fileToolbar` (`page-workspace.tsx:349`) | Bypasses `DocumentToolbar` completely | Wrap or align with the exact same `DocumentToolbar` height, surface tint, and right-side slot |

- **One shared rule:** Every page uses the **same toolbar height, lifted tonal surface, left-action group, and right-aligned `<ViewModeToggle />` slot**, with redundant `<ActiveContentBadge>` text pills removed across the entire app.

### 10A. Homogeneous Visual Design Spec (Every Toolbar Looks Like One App)
- **Single fixed geometry:** Exact same height (`38–40px`), horizontal padding (`12px`), and gap (`4px`) on every page type—zero height jump when switching tabs.
- **Borderless tonal surface:** One calm lifted strip connecting seamlessly to the active Edge-style tab above and separated from the Info Bar below by a single faint hairline.
- **Consistent control style:**
  - Icon buttons: uniform `28×28px` hit target, `16px` Tabler stroke `1.75`, `6px` rounded corners, subtle hover tint (no boxed borders).
  - Text+icon buttons: `28px` height, `12px` medium font, quiet muted default color turning full contrast on hover.
  - Group dividers: subtle `1px × 16px` vertical hairline between logical groups (formatting / insert / actions / trailing modes).
- **One predictable layout everywhere:** Left = page commands/actions; Right = optional compact toggle (`JS`, `Render`, `JSX | TSX`) + the **exact same `<ViewModeToggle />` (`Edit | Split | Preview`)**.
- **Zero visual noise:** Retire `<ActiveContentBadge>` text pills (`JavaScript off`, `Rendering on`) and mismatched ad-hoc dropdowns/buttons.

### 10B. Overflow (`...`) Menu Fix & Screenshot Bonus Catch (`image_a686c0.png`)
- **Why the `...` dropdown looks wide and bloated:**
  - It dumps 12 items into one **flat, ungrouped, overly wide** menu—including **5 separate Callout rows** (`Info`, `Note`, `Tip`, `Warning`, `Danger`)—with huge wasted empty width on the right side of the dropdown.
  - Because `¶ / H1 / H2 / H3`, alignment, spacing, and other secondary icons all sit expanded in the bar, ALL `Insert` items get pushed into `...`.
- **Planned fix:**
  - Tighten the dropdown width to fit its content cleanly (~`200–220px` max, never stretched wide).
  - Group items cleanly with compact section labels (`Links`, `Media`, `Blocks`) and collapse all 5 callouts into **one `Callout ▸` submenu** (or compact icon row).
  - Collapse lower-frequency toolbar controls (`H1/H2/H3` into a single Heading dropdown, alignment/spacing into compact submenus) so important `Insert` actions stay visible on normal widths without dumping everything into `...`.
- **Bonus bug spotted in screenshot:** Right sidebar `Page Info` displays a raw ISO timestamp (`Modified: 2026-11-27T07:18:32.033Z`) instead of a human-readable formatted date (`formatDate(...)`). Fix alongside Info Bar / Page Details work.

## 11. Verified Root Causes Found in Code (Not Guesswork)
1. **`.moreMenu` wide slab bug (`src/web/features/workspace/document-toolbar.module.css:213-226`):**
   - Line 224 literally sets `min-width: var(--rtwiki-panel-max-width);` — left over from when the overflow panel was a wrapping grid of icon buttons. Now that it's a vertical list of labelled rows, it forces a giant empty wide box.
   - **Root fix:** Remove `min-width: var(--rtwiki-panel-max-width)`, make it a proper content-sized grouped list (with `Callout ▸` submenu replacing 5 separate Callout rows).
2. **Raw ISO timestamps & missing Page Details (`src/web/features/workspace/right-sidebar.tsx:197`, `code-note-workspace.tsx:105`, `file-note-workspace.tsx:138`):**
   - `page-workspace.tsx` passes raw ISO strings (`page.createdAt` / `page.updatedAt`) into `RightSidebar`, which prints `{createdDate}` directly without `formatDate(...)` (unlike `status-bar.tsx`, which formats them).
   - `code-note-workspace.tsx` and `file-note-workspace.tsx` literally discard the prop (`createdDate: _createdDate`), which is why Page Info disappears on those page types.
   - **Root fix:** Format dates through one shared `formatDate(...)` helper and render the **Info Bar + Page Details** once at the shell level (`page-workspace.tsx`) for *every* page type instead of letting individual editors ignore or duplicate it.
3. **Tree pane scrollbar arrows & offset below `Root` (`src/web/layout/sidebar.tsx:371-428`, `src/web/features/sidebar/page-tree.module.css:141-159`):**
   - `Root` is rendered outside Wunderbaum's own scrolling host, so the scrollbar can never reach the top of the list.
   - Fixing the arrows belongs in the **shared `.rtwiki-scroll` stylesheet** (`src/web/theme/scrollbar.ts` / global CSS), plus ensuring Wunderbaum uses `overflow-y: auto` instead of forcing an empty track.

## 12. Historical Tree Research — Superseded by Unified Roadmap WP-3A

> This earlier section evaluated `@headless-tree` before the owner selected `react-arborist@5.3.1`. It is retained as research history only. Do not implement its package stack or use its comparison as the current decision. Follow `docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md` §0A `WP-3A` for the controlled-data architecture, API contract, parity checks, and acceptance gates.

Evaluated on 2026-12-20 against RTWiki's actual sidebar contract (`src/web/features/sidebar/wb-tree-host.ts`, `wb-adapter.ts`, `page-tree.tsx`, `page-tree.module.css`).

- **Target stack:** `@headless-tree/react` + `@headless-tree/core` (`v1.8.1`, MIT, 0 dependencies, ~10 KB min+gzipped) paired with `@tanstack/react-virtual` (not yet in `package.json`) for 100k+ row virtualization.
- **Why replace Wunderbaum (`0.15.0`):**
  - Eliminates the imperative DOM host bridge (`wb-tree-host.ts`), `renderToStaticMarkup` icon rendering, and 600+ lines of `:global(div.wunderbaum)` CSS specificity overrides (`page-tree.module.css` + `wunderbaum-layered.css`).
  - Fixes Wunderbaum `0.15.0` limitations: dead `dnd.multiSource`, DOM focus drops on virtualizer row-window rerenders, and Wunderbaum owning an isolated scroll container stuck below `Root` (also cleanly resolves §4A).
  - Pure React JSX rows with native UUID identity (`getItem` / `getChildren`), modular plugins (`syncDataLoaderFeature`, `selectionFeature`, `dragAndDropFeature`, `keyboardDragAndDropFeature`, `hotkeysCoreFeature`, `searchFeature`, `renamingFeature`, `expandAllFeature`), and zero third-party CSS or DnD-provider conflicts.
- **Why it beat other 2026 alternatives evaluated:**
  - `@pierre/trees` (`v1.4.0`): Rejected for RTWiki — strictly path-first with a hard file-vs-folder split, no positional sibling DnD reordering (`before`/`after`), and Shadow DOM blocks RTWiki's custom row controls (good for a code file explorer like TBAi, not a wiki tree).
  - `react-arborist` (`v3.16.0`): Closest batteries-included runner-up, but built on `react-dnd` (can clash with BlockNote / file-drop zones), lacks drag auto-scroll, and has stricter leaf-vs-folder assumptions.
  - `react-aria-components` `<Tree>` (`v1.23.0`): Strong Adobe backing with built-in `<Virtualizer>` and embedded row inputs, but steeper API and no built-in tree search or inline-rename state machine.
  - `@atlaskit/pragmatic-drag-and-drop`: DnD-only (~4.7 KB); would require building tree state, keyboard nav, multi-select, search, and rename from scratch.
- **RTWiki interaction contract to preserve:**
  - UUID-based pages (`pageId`), duplicate sibling titles, custom sort modes, and manual order.
  - Positional `before` / `after` / `over` single- and multi-page drag-and-drop (rejecting self/descendant/virtual targets).
  - Clicking a parent page row opens the page; only the disclosure chevron expands/collapses.
  - Custom colored page-type icons, backlink count pills, collapsed-parent count badges (selected/matching descendants), hover `+` quick-create button, virtual subfile rows (inert for drag/selection), F2 inline rename, search/filter highlighting, portalled context menu, and Ctrl/Cmd+right-click Quick Edit.
  - Unified scroll container covering `Root` + tree rows with borderless tonal styling.
- **Files to replace/update:** `src/web/features/sidebar/wb-tree-host.ts`, `wb-adapter.ts`, `page-tree.tsx`, `page-tree.module.css`, `wunderbaum-layered.css`, `src/web/layout/sidebar.tsx`, `package.json`, plus tree E2E tests (`tree-dnd`, `sidebar-filter`, `tree-foundation-spike`, `stability-regressions`).
- **Recommended timing:** Execute as an isolated frontend workstream **after** the Rust backend migration completes (not mid-Phase 1).

## 13. Dockview (`dockview-react` v8.11.1) Workspace Tabs & Split Panes (Trilium-Like Parity)
Deep repo + API study completed on 2026-12-20 (`App.tsx`, `app-shell.tsx`, `window-chrome.tsx`, `tabs-model.ts`, `page-workspace.tsx`, `use-pages-controller.ts`, `workspace-session.ts` vs. `dockview-react@8.11.1`).

- **Target package:** `dockview-react` (`v8.11.1`, MIT license, zero dependencies, React 16.8–19 supported). Do **not** depend on commercial `dockview-enterprise` (pinned tabs, multi-row wrapping tabs, and searchable MRU overflow are enterprise-only; everything else—splits, tabs, colored tab groups, floating groups, built-in context menus, layout undo/redo, DnD compass, `toJSON`/`fromJSON`—is free MIT).
- **Shell boundary (keep outer shell outside Dockview):**
  - **Outside Dockview:** `UtilityRail`, `Sidebar` (preserving `Alt+[` peek, mobile drawer, and tree focus rules), `StatusBar`, and the slim top `WindowChrome` bar (§1).
  - **Inside `AppShell.Main`:** `<DockviewReact />` replaces the custom `TabStrip` + single `PageWorkspace` slot.
- **Why RTWiki editors are already split-ready:**
  - `PageWorkspace` (`page-workspace.tsx`) is self-contained per `page` prop and owns its own toolbar state (`richEditor`, `htmlToolbar`, `fileToolbar`, `diagramActions`, `markdownCapabilities`).
  - `usePagesController` already holds the full `pages: Page[]` array in memory and persists edits by `(id, content)`, so multiple `PageWorkspace` instances can render side-by-side without rewriting editors.
- **4 mandatory `App.tsx` / workspace refactors for multi-pane correctness:**
  1. **Per-panel flush registry (`Map<panelId, FlushFn>`):** Replace the single global `flushRef` (`App.tsx:156`) so closing one split panel flushes *that* panel, and app shutdown / backup restore flushes *all* mounted panels.
  2. **Focused-pane `StatusBar` binding:** Bind `onSaveStateChange`, `onEditorStatusChange`, and `onFileNoteStatusChange` to the active Dockview panel (`api.onDidActivePanelChange`).
  3. **Layout serialization (`workspace-session.ts`):** Persist `api.toJSON()` (panel IDs, split geometry, tab groups—never note content, preserving the portable / no-IndexedDB-drafts rule). On boot, prune deleted page IDs before calling `api.fromJSON()`.
  4. **Slim `WindowChrome` bar (§1):** Move tabs out of `AppShell.Header` into Dockview so Windows min/max/close buttons never collide with split tab bars.
- **Trilium-like interaction contract:**
  - Clicking a note in the left sidebar opens it in the **currently focused Dockview group**.
  - Ctrl/Middle-click or context-menu **Split Right / Split Down** opens the note in a side-by-side split (`api.addPanel({ position: { direction: 'right' | 'below' } })`).
  - Support dragging tabs to any edge to split, stacking splits back into tabs, `group.api.maximize()` to focus one pane temporarily, colored Tab Groups (`api.createTabGroup`), and `watermarkComponent` rendering the **Home Dashboard** automatically when all tabs are closed.
- **Critical Tauri WebView2 + low-RAM Dockview options:**
  - **`defaultRenderer: 'onlyWhenVisible'`** globally so hidden BlockNote / CodeMirror / Mermaid / PDF tabs unmount their DOM and keep Windows Private Working Set RAM low.
  - **Iframe exception (HTML & Render Notes):** Moving/hiding an iframe under `onlyWhenVisible` reloads it; opt live iframe preview panels into `renderer: 'always'` only if preserving live preview state across drag-reparenting is needed.
  - **`dndMode: 'pointer'`** to avoid HTML5 DnD quirks in embedded WebView2 and clashes with BlockNote / file-drop zones.
  - **Disable browser `window.open()` popouts** initially (Tauri WebView2 quirk); stick to in-window tabs, splits, maximize, and floating groups.
- **Recommended timing:** Execute as a dedicated frontend workstream **after** the Rust backend migration completes (coordinates naturally with §1, §5, and §12).
