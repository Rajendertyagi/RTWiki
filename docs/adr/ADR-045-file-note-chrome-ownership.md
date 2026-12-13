# ADR-045: File Note Chrome Ownership — Engine Toolbar + Host Action Strip

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorized 2026-12-12; Track H of the File Note UI + format plan) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only [ADR-038](ADR-038-office-engine-file-note-viewer.md)'s placement clauses as they apply to File Notes: the host action row in the shared toolbar shell's trailing slot, and the Edit/View toggle for office documents. ADR-038's viewer choice, CSP narrowing, and DOCX/XLSX/PPTX editing allowlist remain unchanged. [ADR-040](ADR-040-visual-page-diagram-languages.md) is not superseded. |
| **Remains unchanged** | The shared toolbar shell and its trailing-slot mechanism for every other page type (Rich, HTML, Markdown, Code, JSX, Diagram), [ADR-016](ADR-016-inline-document-viewing.md)'s `/view` route, and the bottom status-bar format badge. No accepted ADR is edited in place. |

## Context

On File Note pages RTWiki rendered its shared rich-text formatting toolbar
above the document, with the file actions (Edit toggle, Save, ••• menu) in
its trailing slot — while the engine drew its own formatting row inside the
viewer beneath it. Two toolbars, one of them fake: the shared row's rich-text
controls do nothing to an office document. The Edit/View toggle also forced
an exit-edit-mode-before-save dance (`restoreEditingRef`) whose only purpose
was making the save snapshot deterministic.

## Decision

1. **The engine's toolbar is the page toolbar.** For File Note pages the
   shared rich-text toolbar row is not rendered at all. The engine's full
   in-viewer formatting toolbar (`de-ebar`, mounted by `DocViewer` itself)
   is kept whole — no controls dropped, and the exported host `FormatBar`
   subset is not used.
2. **Host action strip above the viewer.** File actions live in a
   workspace-owned strip directly above the viewer: explicit **Save** and
   the ••• menu (Replace file, Download, Open externally, Convert to HTML).
   The strip has a fixed height from the shared toolbar token, so view-only
   formats (no Save button, no engine toolbar) do not jump. Back/title stay
   in the shared `EditorHeader` directly above the strip.
3. **Always-editable office documents.** DOCX/XLSX/PPTX open directly in
   edit mode (`editable={true}`, `allowEdit={false}`, `headless={true}`) —
   no View/Edit toggle, no Done button. Every other format stays
   `editable={false}`. `allowSave` stays gated on `editable` because the
   programmatic `controller.save()` path requires it.
4. **Explicit save only.** Save button + Ctrl+S; no autosave (each save is a
   new SQLite BLOB revision). The snapshot is taken from the live document —
   no exit/restore dance. After a successful save the attachment URL
   changes, the viewer reloads the saved bytes, and edit mode is re-entered
   automatically from the `editable` initial state; caret position is not
   preserved (accepted).
5. **During-flight input blocking.** The engine does not block editing while
   saving, so keystrokes typed during a save flight would be accepted and
   then lost on reload. While a save (or revision upload) is in flight the
   viewer container is `inert` with `pointer-events: none` and `aria-busy`,
   so no keystroke or click reaches the engine until the save settles. The
   `savingRef` mutual exclusion with upload stays.
6. **Start-editing machinery deleted.** Blank-created office documents open
   editable by construction; the one-shot `startEditing` threading
   (App → PageWorkspace → workspace → viewer) is removed.

## Consequences

Easier: one real toolbar per File Note page, no fake controls, no toggle
state to desync, and blank creation needs no open-in-Edit plumbing. Harder:
File Notes no longer share the identical top bar every other page type has —
the strip is File-Note-owned — and the engine toolbar's height is
engine-owned and exists only while editing.

## Risks

The inert overlay is the only thing standing between a keystroke during the
save flight and silent loss on reload; a Playwright test holds the revision
endpoint, types during the flight, and proves the token never lands. The
engine toolbar is third-party chrome inside the viewer: its controls act on
the live document only, never on RTWiki state, and the host Save path remains
the single commit route.

## Revisit Conditions

An engine version that blocks editing during save natively, an owner
decision to restore a View mode for office documents, or a chrome audit
finding that the two-row layout (header + strip) reads as clutter.
