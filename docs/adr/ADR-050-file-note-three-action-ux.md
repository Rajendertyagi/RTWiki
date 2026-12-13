# ADR-050: File Note Three-Action UX (New / Add / Import)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-12; implemented in Track F) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner |
| **Supersedes** | Nothing. This ADR records the Track F label/UX decision that the file-note plan asked to note against ADR-038/ADR-044; accepted ADRs are not edited in place, so the note lives here instead. |
| **Remains unchanged** | ADR-038 (File Note viewer, edit allowlist, CSP record as superseded by ADR-046), ADR-044 (legacy view-only), the import pipeline (ADR-006/024), and Global Import's preview-modal role. |

## Context

Creating a File Note offered only blank documents, so storing an existing
file meant discovering the separate Import flow — and the existing-note menu
labelled revision upload "Upload new revision", which reads as conversion
rather than replacement. The owner adopted the standard three-action split
every knowledge app uses, so users never have to guess:

**New = start blank · Add/Upload = store as-is · Import = convert or batch.**

## Decision

1. **New Page dialog (File Note selected)** keeps the three blank creates
   (New Document `.docx`, New Spreadsheet `.xlsx`, New Presentation `.pptx`;
   no blank PDF/ODT/RTF — view-only dead ends) and gains **Upload file…**
   beside them, with a short hint and the named accept union
   `FILE_NOTE_UPLOAD_ACCEPT_ATTRIBUTE` (documents ∪ images ∪ media, built
   from the existing format registries in `document-formats.ts`). Server
   detection stays authoritative; the hint is a curated `UI_TEXT` line tied
   to that union (the registry carries no family label, so no generated-hint
   claim is made).
2. **One-step upload:** the dialog runs `POST /api/import/preview` with
   `intent: 'file-note'`, then auto-confirms silently through the same atomic
   pipeline blank creation uses — no modal, no second question. Title is the
   dialog's title when non-empty, else the filename stem, clamped to the
   200-character page-title limit. Duplicate titles are allowed. Preview
   warnings never block confirmation (a legacy `.doc` still creates and opens
   with its workspace notice). Errors render inside the dialog (the handler
   rethrows; the dialog does not close), and dismissal (X/Escape/overlay) is
   disabled while an upload is in flight. On success the new page opens.
3. **Labels:** an existing File Note's ••• menu action is **Replace file**
   (renamed from "Upload new revision"); an empty File Note's primary action
   remains **Upload file**. Only a note with an attachment offers Replace.
4. **Global Import is unchanged in role:** multi-file drops and conversion
   into Rich/Markdown/HTML notes keep the preview modal and its "Import as"
   choices; "Import as File Note" remains for batches.

## Consequences

Easier: storing a file as a File Note is one dialog action with no conversion
surprises, and the menu label says what happens. Harder: the dialog now owns
an upload path whose errors must stay in-dialog (the blank-create handler's
notification-swallow behaviour is unchanged and deliberately not shared).

## Revisit Conditions

A second upload intent, a generated registry hint (if the format registry
gains family labels), or an owner decision to restrict the dialog accept list
to documents only.
