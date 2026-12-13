# ADR-053: Office Toolbar Row Placement — Full Ebar in the Shared Toolbar Row

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-13; whole-app row order tabs → toolbar → file info bar → document → info strip) |
| **Date** | 2026-12-13 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only [ADR-045](ADR-045-file-note-chrome-ownership.md) decision 1's ebar-placement clause (the full `de-ebar` mounted by `DocViewer` inside the viewer) and [ADR-052](ADR-052-file-note-chrome-homogeneity.md) decisions 1 and 4 (in-viewer mounting; `.de-ebar-host`/`.de-ebar` flush sizing in place). ADR-045 decision 1's prohibition of the exported `FormatBar` subset stands. ADR-052 decision 5 (demo top bar not adopted; `headless` suppression) **stands** — relocation keeps headless top-bar suppression. ADR-052 decision 2's fixed-height skeleton is unchanged because the chosen height is the existing 40px row (decision 3 below). |
| **Remains unchanged** | ADR-045 decisions 3, 4, 5 and 6; ADR-052 decisions 2, 3 and 5; the always-editable model, explicit Save + Ctrl+S, the during-flight inert blocking, `SheetTabs` (bottom strip) and `ZoomBar` (bottom-right pill) positions and wiring, and the bottom status-bar format badge. No accepted ADR is edited in place. This ADR is scoped to toolbar placement only; the Mantine theme contract (theme single-source-of-truth work) will amend or supersede it through a later ADR if numbering requires. |

## Context

ADR-052 made File Notes homogeneous *around* the engine ebar: Save + ••• moved
into the shared toolbar row, but the engine's full formatting bar stayed inside
the viewer, so a File Note still showed two stacked bars (shared row, then
in-viewer ebar) that no other page type has. ADR-052's revisit conditions
named exactly this: "a chrome audit finding the two-bar stack (shared row +
in-viewer ebar) still reads as clutter."

On 2026-12-13 the owner decided the whole-app row order is **tabs → toolbar →
file info bar (title row) → document → info strip**, with the full Office
formatting bar in the shared toolbar row directly under the tabs, above the
file info bar, alongside the existing Save + ••• actions. The viewer becomes
flush document-only. View-only formats (PDF/CSV/legacy: no ebar) keep the
fixed-height shared row with no layout jump.

The spike gate (S1–S4, evidence below) had to pass before implementation:
the engine exposes no public prop that renders the full ebar externally, so
relocation means moving the engine-owned `.de-ebar-host` DOM node — with
React deletion-order, popup-clipping, inert-parity, focus-retention and
390px-overflow risks that only a browser PoC could settle.

## Decision

1. **The full ebar relocates into the shared toolbar row.** The workspace
   publishes a slot element inside its shared-row node (ebar slot + Save +
   •••, through the existing `onToolbarReady` seam), wrapped in a
   `useThemeRoot(..., { host: true })` root like the viewer's ZoomBar/
   SheetTabs hosts so the relocated bar carries the same RTWiki-mapped
   `--de-*` tokens. `DocumentViewer` moves the engine's `.de-ebar-host`
   node into that slot (DOM move; the node's React portal children — each
   kind's internal toolbar — move with it). The viewer renders flush
   document-only: no ebar inside `.rtwiki-file-note-viewer`. The exported
   `FormatBar` subset (~13 controls) is still not used; every control the
   engine renders today is preserved.
2. **Move-back guards make the DOM move deletion-safe.** React deletes the
   engine-owned host node via `originalParent.removeChild(host)`, which
   throws — and crashes the root — if the node sits in the slot at deletion
   time. Two guards return the node home first: a layout effect keyed on
   the format-driving props (`bytes`, `docType`, `editable`, `name`) moves
   it back after the props-change commit, while the engine still shows the
   old client (its later client-null commit then deletes it from home; the
   moved node's identity is retired so the relocation observer does not
   move it straight back); and this component's layout-effect cleanup
   moves it back on unmount (a parent's layout cleanups run before its
   children's DOM removal). A `MutationObserver` on the viewer container
   relocates each newly appearing host into the slot.
3. **Height: restyle to fit the existing 40px row.** The engine ebar is
   40px; its host adds 6px block padding and a bottom border (~53px total).
   In the slot the host's padding is 0 and its bottom border is removed
   (the shared row already owns the surface and the single bottom border),
   so the bar fills the fixed `--rtwiki-toolbar-height` row exactly.
   Controls are 28px, so nothing clips. View-only formats render the same
   40px row with an empty slot — no layout jump, and ADR-052 decision 2's
   fixed-height skeleton is unchanged.
4. **Inert ownership stays with the workspace.** The workspace owns
   `saveInFlight`/`revisionBusy`; the slot is `inert` (with
   `pointer-events: none`) for the whole save/revision flight, exactly like
   the viewer container, so no keystroke or formatting click can land in
   the engine and then be lost on the save-back reload.
5. **Narrow widths use the engine's own overflow.** The slot flexes
   (`flex: 1`, `min-width: 0`); the engine bar's measured `ToolbarRow`
   collapses its tail into its More popover at narrow widths while Save +
   ••• (flex-none siblings) stay reachable — verified at 390px. Ebar
   popups are absolutely positioned below their triggers and paint over
   the title row/document: the shared row has no `overflow: hidden`
   (unlike the `document-toolbar` `.bar`), and the slot's `de-host` root
   is `overflow: visible`, so popups are not clipped by the 40px row.
6. **Hostile-link neutralization covers the slot.** The viewer's
   `MutationObserver` only sees the viewer container; the relocated bar
   sits outside it, so a second observer neutralizes hostile
   `href`/`xlink:href` values in the slot subtree with the same one narrow
   URL policy. (The ebar itself renders toolbar controls, not document
   links; the observer is parity, not a new exposure.)
7. **Everything else is unchanged.** `headless` top-bar suppression
   (ADR-052 decision 5), always-editable office documents, explicit Save,
   `SheetTabs` at the bottom and `ZoomBar` bottom-right, and the flush
   viewer (ADR-052 decision 3) all stand. The suppression combo
   `toolbar={false}` + `headless={false}` is **not** used: in the pinned
   engine the ebar-host render condition is `(toolbar || headless) &&
   client && docEditable`, so that combo removes the ebar entirely and
   re-enables the engine's own zoom/outline/sheet-tabs/thumbnails,
   duplicating RTWiki's host controls.

## Spike evidence (S1–S4, `@p10node/office-engine@0.21.1`)

- **S1 (public-API inventory):** `DocViewerProps` has no prop that renders
  the full ebar externally (`toolbar`/`toolbarExtra` belong to the top bar;
  `headless` keeps the formatting row while editing). Per-kind toolbars
  portal into the `.de-ebar-host` div `DocViewer` itself renders. The
  exported `FormatBar` renders only undo/redo, font size, bold/italic/
  underline/strikethrough, alignment, lists and clear-formatting — no
  style picker, font picker, text/highlight color, table, page setup,
  review, or header/footer. The controller was already lifted
  (`createViewerController` in `document-viewer.tsx`); the full ebar is
  not controller-driven.
- **S2 (DOM-relocation PoC, headless Chromium):** two evidence tiers.
  *Committed Playwright evidence* (`tests/browser/file-note-edit.pwspec.ts`,
  the ADR-053 tests): the full ebar renders in the shared-row slot with
  zero `.de-ebar` inside the viewer; Paragraph style / Font / Insert
  table titles present in the slot; format switch docx→xlsx→pdf→docx
  plus unmount leaves zero leaked `.de-ebar`/`.de-ebar-host` nodes and
  no `removeChild` page errors; slot and viewer both `inert` during a
  held save flight (typed token never lands); at 390px Save + ••• stay
  inside the viewport and the engine More popover opens; the shared row
  is 40px with the ebar contained within ±1px; clicking the relocated
  Bold button keeps the document selection and applies bold (the
  `onMouseDown` focus contract is unaffected by the move; the native
  `Select` is untouched); the Font dropdown popup extends below the row
  and is hit-testable (`elementFromPoint` inside the popup), i.e. not
  clipped. *Throwaway-PoC observations (not committed-test evidence):*
  the full ~36-title control inventory at 1920px (including Page setup,
  Review and Header & footer); the pptx and csv legs of the format
  switch; theme-switch remount leak counts; edit→Save→reload
  persistence; exact measured row/host/ebar heights of 40/40/40px; and
  the ••• menu opening above the ebar layer (z-order). The PoC settled
  feasibility for the S4 gate; only the committed tier above is
  regression evidence.
- **S3 (suppression combo):** ruled out from bundle evidence (decision 7).
- **S4 (fallback gate):** not triggered — S2 passed every criterion, so
  the `FormatBar` subset fallback was not implemented and no lost-controls
  owner decision was needed.

Two PoC findings shaped the implementation: the engine's `useThemeRoot`
returns a fresh style object per render, which in the published node's
deps loops the publish effect (React #185) — the slot style is therefore
the memoized `themeStyle` output; and the slot's `de-root` class lays
children out in a column, which sized the host to its content width
(1451px) instead of the slot — the slot forces row direction so the
engine's measured overflow sees the real width.

## Consequences

Easier: one row order for every page type (tabs → toolbar → title →
document → info strip), one visible formatting bar per File Note, and the
viewer's top edge is the document itself. Harder: the placement depends on
pinned engine class names (`.de-ebar-host`, `.de-ebar`) and on React's
deletion order (parent layout cleanups before child DOM removal; the
engine's client-null commit landing after the props-change commit). An
engine or React upgrade that changes either could break relocation
silently — the Playwright format-switch/unmount test (no leaked nodes, no
page errors) and the slot computed-style assertions are the guard.

## Risks

The move-back guards are the load-bearing detail: without them a format
switch deletes the host from the wrong parent and crashes the root. They
are covered by the format-switch Playwright test, which exercises
editable→editable, editable→view-only, view-only→editable and unmount.
The slot observer extends hostile-link neutralization to the relocated
subtree; the ebar renders no document links, so this is parity rather
than a new control. The inert slot is the only thing standing between a
formatting click during the save flight and a lost edit, mirroring the
viewer inert overlay ADR-045 already relies on.

## Revisit Conditions

An engine version that exposes a supported external full-ebar slot (which
would retire the DOM move and its guards), an owner decision accepting
the reduced `FormatBar` control set, or a React/engine change to deletion
semantics that the format-switch test catches.
