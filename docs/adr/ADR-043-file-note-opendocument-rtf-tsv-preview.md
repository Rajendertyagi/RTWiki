# ADR-043: File Note Previews for OpenDocument, Rich Text and TSV

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorized 2026-12-12; Track A1 of the File Note UI + format plan) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only [ADR-038](ADR-038-office-engine-file-note-viewer.md) decision 4's format scope, which listed strict parity as DOCX/XLSX/PPTX/PDF/CSV: ODT, ODS, ODP, RTF and TSV are added as **view-only** previews. ADR-038's viewer choice, its `img-src blob:` CSP narrowing, and the DOCX/XLSX/PPTX editing allowlist remain unchanged. |
| **Remains unchanged** | [ADR-016](ADR-016-inline-document-viewing.md)'s `/view` route and serving rules, [ADR-027](ADR-027-file-note-and-document-viewer.md)'s File Note data model, [ADR-023](ADR-023-signatureless-bytes-and-forced-download.md) signature-less handling, and [ADR-039](ADR-039-diagram-renderer-languages.md)'s diagram renderers. No accepted ADR is edited in place. |

## Context

RTWiki's ingest already accepts and stores OpenDocument (ODT/ODS/ODP) and
RTF attachments (`src/shared/attachments/document-formats.ts`), but the File
Note preview policy sent them to the download-only branch. The office-engine
viewer adopted by ADR-038 can render them by converting them in its worker to
OOXML. TSV is a different case: it has no allowlist entry and arrives as
signature-less `text/plain`; only its display-name extension identifies it,
and the viewer opens it as a streamed workbook.

A spike on the pinned `@p10node/office-engine@0.21.1` proved all five render
in the viewer under the unchanged CSP: ODT, ODS, ODP (after giving the
synthetic fixture real frame geometry and a master-page stub), RTF and TSV.
Every one stays view-only because `canEdit` remains limited to
DOCX/XLSX/PPTX.

## Decision

1. Map `application/vnd.oasis.opendocument.text`,
   `...presentation`, `...spreadsheet` and `application/rtf` to viewer
   previews (`odt`, `odp`, `ods`, `rtf`) and remove them from the no-preview
   set. ODG, EPUB and TEX remain download-only.
2. Route TSV to the viewer **only** when the detected format is `text/plain`
   and the display name ends in `.tsv`; `text/tab-separated-values` is not
   added to any allowlist.
3. Keep the DOCX/XLSX/PPTX editing allowlist unchanged: no Edit toggle is
   rendered for these formats, and the engine receives them view-only.
4. The engine receives the stored bytes and the real display name (extension
   included), so it detects the format itself.
5. No new dependency and no CSP change. The ODF fixtures are synthetic,
   zipped with the shared store-only writer (`mimetype` first, stored), with
   authored RTF/TSV text; no third-party files.
6. `/view` behaviour follows the existing servability rules: ODT/ODS/ODP/RTF
   are stored documents and remain servable through ADR-016's route; TSV is
   signature-less text, for which `/view` already refuses. Download is
   available for all of them.

## Consequences

Easier: stored OpenDocument/RTF attachments become readable in place, and TSV
gains a real sheet preview, all through the existing viewer with no new
dependency. Harder: the viewer's format matrix and its fixtures grow, and the
TSV routing depends on a display-name hint (as signature-less text already
does).

## Risks

The OpenDocument/RTF conversions are engine conversions with fidelity limits
(features the engine does not support); the original bytes are always kept as
the attachment and in revision history. TSV mis-detection is bounded by the
extension hint and the text-only branch. Encrypted OOXML/ODF files are
refused at ingest (officeparser `PASSWORD_REQUIRED`), and an encrypted PDF is
refused there too (it is a real container, so it never reaches the engine
without its password).

## Revisit Conditions

A rendering regression in the pinned engine, an owner decision to allow
editing for converted formats, or an ingest/security finding that changes the
allowlist.
