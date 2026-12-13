# ADR-052: File Note Chrome Homogeneity — Shared Toolbar Row, Flush Viewer

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorized 2026-12-12; §13 of the diagram/office plan, revision 15) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only [ADR-045](ADR-045-file-note-chrome-ownership.md) decision 2 (host action strip above the viewer — file actions now live in the shared toolbar row above the title row) and the shared-row sentence of ADR-045 decision 1 ("the shared rich-text toolbar row is not rendered at all" for File Notes — a shared row now renders, carrying file actions, not rich-text controls). The `.preview` card framing removal is a **new decision** in this ADR (the card predates ADR-045 and was never an ADR-045 clause). The ebar clauses of ADR-045 decision 1 are preserved (see below). |
| **Remains unchanged** | ADR-045 decisions 3, 4, 5 and 6 and the ebar clauses of decision 1; [ADR-047](ADR-047-diagram-official-engines.md), [ADR-048](ADR-048-sandbox-own-code-trust-model.md) and [ADR-049](ADR-049-preview-diagram-dispatcher.md); the shared toolbar shell for every other page type; the bottom status-bar format badge. No accepted ADR is edited in place. |

## Context

ADR-045 gave File Notes their own chrome: no shared toolbar row, a
workspace-owned action strip (Save + •••) between the title row and the
viewer, and the viewer inside a bordered, rounded `.preview` card. The
result read as three nested frames — preview card border, engine ebar host
border, document paper shadow — plus a mostly-empty strip row, and File
Notes were the only page type whose order differed from the default
(tabs → toolbar → title → content → info strip).

The owner asked for the office-engine demo's toolbar *presentation* — one
full-width integrated formatting bar, no boxed or floating framing — with
the identical control set today's office pages have, styled like every
other page. The demo's engine top bar (name/status/progress/File menu) is
**not** adopted: RTWiki's title row and bottom info strip already carry
that information.

## Decision

1. **ADR-045 decision 1's ebar clauses are preserved.** The engine's full
   in-viewer formatting toolbar (`de-ebar`) stays whole, mounted by
   `DocViewer` itself, with every control. The exported host `FormatBar`
   subset (~13 controls: no style picker, font picker, table, page setup,
   review or header/footer) is **not** used, and no prop suppresses the
   internal ebar — its render condition is `(toolbar || headless) &&
   client && docEditable`, so with `headless` it always renders while
   editing. Homogeneity is therefore achieved *around* the ebar, not by
   relocating or reducing it. No controller lift: the controller stays in
   `document-viewer.tsx`, and the save/flush/inert paths are untouched.
2. **File actions move to the shared toolbar row.** The workspace publishes
   its Save button + ••• menu node into the shared `.toolbarRow` above the
   `EditorHeader` title row, through an `onToolbarReady` callback following
   the HTML page precedent (`page-workspace.tsx`). The row carries the
   file-specific testid `file-toolbar-row` (never `rich-toolbar-row`), the
   standard `--rtwiki-toolbar-height` / chrome-surface / chrome-border
   styling, and a same-height skeleton until the workspace publishes — so
   view-only formats (PDF/CSV/legacy: no Save, no ebar) keep a fixed-height
   row with no layout jump. The workspace-owned action strip is deleted;
   testids, handlers and disabled logic are unchanged.
3. **The viewer is flush.** For the `viewer` preview kind the workspace
   root padding and the `.preview` card border/radius/background are
   removed, so the document sits edge-to-edge on the canvas token (the
   document's own paper background inside the engine is unchanged). Text
   kinds (markdown/code/text/diagram/image/media/html) keep their padded
   containers unchanged.
4. **The ebar is restyled flush, in place.** Scoped CSS overrides on
   `.de-ebar-host` / `.de-ebar` inside `.rtwiki-file-note-viewer` only:
   chrome-surface background, a single chrome-border bottom border, no
   radius, no shadow, no double border. Presentation only — the engine's
   fixed ebar height and item measurement are untouched. The floating
   ZoomBar pill and the SheetTabs strip keep their wiring and positions
   (bottom-right pill, bottom strip) and are re-anchored to the chrome
   surface/border tokens so they sit on the viewer surface.
5. **Demo top bar not adopted.** The engine's own top bar
   (name/status/progress/File menu) stays suppressed via `headless`, as
   under ADR-045; only the ebar presentation is matched to the demo.

## Consequences

Easier: one page structure for every page type (tabs → toolbar row →
title row → content → info strip), one less empty row, and no nested
frames around the document. Harder: the ebar flush styling depends on
pinned engine class names (`.de-ebar-host`, `.de-ebar`, `.de-tabs`) — an
engine bump that renames them loses the flush presentation silently
unless the Playwright computed-style assertions catch it, which is why
they pin background, border and radius values in light and dark.

## Risks

Toolbar publishing touches the shared row state in `page-workspace.tsx`;
the full `file-note-edit` Playwright suite is the guard, and the change is
scoped to the `file` branch (rich/diagram/markdown/code/html/render rows
unchanged). The published node is memoized and withdrawn on unmount only,
following the HTML precedent, so the row cannot flash empty or outlive
its workspace.

## Revisit Conditions

An engine version that exposes a supported flush/full-width ebar mode, an
owner decision accepting the reduced `FormatBar` control set (which would
supersede ADR-045 decision 1 explicitly), or a chrome audit finding the
two-bar stack (shared row + in-viewer ebar) still reads as clutter.
