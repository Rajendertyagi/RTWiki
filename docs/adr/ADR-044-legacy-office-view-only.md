# ADR-044: Legacy Binary Office Stored and Previewed View-Only

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorized 2026-12-12; Track A2 of the File Note UI + format plan) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the deferred-legacy clause of [ADR-038](ADR-038-office-engine-file-note-viewer.md) decision 4, quoted below. ADR-038's viewer choice, CSP narrowing, and DOCX/XLSX/PPTX editing allowlist remain unchanged. |
| **Remains unchanged** | [ADR-016](ADR-016-inline-document-viewing.md)'s `/view` route shape (its servable set is narrowed for these three formats only), [ADR-027](ADR-027-file-note-and-document-viewer.md)'s File Note data model, and [ADR-023](ADR-023-signatureless-bytes-and-forced-download.md) signature-less handling. No accepted ADR is edited in place. |

## Context

ADR-038 decision 4 deferred legacy binary Office indefinitely:

> Legacy `.doc`/`.xls`/`.ppt` remain **refused at ingest**; this corrects
> ADR-027 decision 4's stale "`.xls` works via SheetJS" claim (shipped File
> Notes never rendered `.xls`; legacy Office is rejected by byte detection).

The owner has since approved storing and viewing legacy bytes with a visible
notice when no text can be extracted. `officeparser` does not parse legacy
CFB (upstream README), so no text extraction or Markdown conversion is
possible server-side; the pinned office-engine viewer, however, renders
legacy CFB in its worker. The remaining ingest question is *which* legacy
format a CFB container is, and that answer is in its directory stream names.

## Decision

1. **Stream-hint classification.** A bounded CFB directory reader
   (`src/server/attachments/cfb-directory.ts` — header validation, DIFAT
   chain walk, visited-set FAT/directory chains, entry caps, `null` on
   malformed input) returns the container's stream names. `WordDocument`
   maps to `application/msword`, `Workbook`/`Book` to
   `application/vnd.ms-excel`, and `PowerPoint Document` to
   `application/vnd.ms-powerpoint` — the same names office-engine's own CFB
   classifier uses. The existing officeparser attempt runs first: an
   encrypted container is `password_protected` before stream names are ever
   consulted, and the `EncryptionInfo`/`EncryptedPackage` stream names are
   checked again as a backstop. Unknown or unreadable CFB keeps the
   `legacy_office` refusal.
2. **No-text policy.** A classified legacy file is stored with
   `extractedText: ''` — no AST, no search text, no Markdown conversion.
   Conversion requests that would need Markdown are refused in the ingest
   core keyed on `needsMarkdown` (an explicit convert to a File Note remains
   legitimate). The File Note shows a `fileNoteNoSearchableText` notice above
   the viewer so the absence of search text is never silent.
3. **View-only boundary.** `canEdit` stays DOCX/XLSX/PPTX-only: no Edit
   toggle, no save-back, no macro execution. The bytes run only in the
   engine worker, view-only, with no bridge.
4. **`/view` exclusion.** The three legacy MIME types are excluded from
   inline serving by the shared `isLegacyOfficeMimeType` predicate in
   `document-formats.ts`, consulted by both the attachment route's
   `isServableDocument` and the preview strategy's Open-externally hiding.
   Download remains available. This narrows ADR-016's servable set for these
   formats only.
5. **Routing.** The import registry gives legacy documents a deliberate
   route: attachment by default, File Note by explicit choice.

## Consequences

Easier: old `.doc`/`.xls`/`.ppt` files are kept, previewed in place, and
downloadable, instead of being refused outright. Harder: they are invisible
to search (the notice says so), and classification depends on a hand-written
bounded CFB reader whose only job is naming streams.

## Risks

The CFB reader is the new attack surface at ingest; it is bounded by the
file's own sector count, caps directory entries, follows chains with visited
sets, and returns `null` — a refusal — on any malformation. A
password-protected *legacy* file (its password lives inside the
`WordDocument` stream) is accepted and the viewer shows a contained error
saying password-protected legacy documents are not supported; this is
recorded, not claimed as refused. Encrypted
OOXML stays refused at ingest. Automated tests use a synthetic CFB fixture
(directory names only, empty streams): it proves classification, ingest
acceptance and the contained viewer error, never rendering. Rendering of a
real legacy file is the owner's manual check against `local-fixtures/`
(git-ignored).

## Revisit Conditions

A CFB-reader security finding, an owner decision to extract legacy text
server-side, or a rendering regression in the pinned engine.
