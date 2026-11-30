# ADR-027: File Note and the Document Viewer

**Status:** Accepted (Phase 5 implementation; owner-authorised initiative plan §4.5/§5.1)
**Date:** 2026-11-28
**Supersedes:** Only the affected choice in
[ADR-016](ADR-016-inline-document-viewing.md): "Render the PDF in an embedded viewer inside the app — Rejected. It needs a rendering dependency, and the requester was explicit that the browser does this work for free" (ADR-016 §Alternatives Considered), and the consequent "Office formats will not render in most browsers" risk (§Risks). The owner's authorisation of inline viewing itself is **not** superseded.
**Remains unchanged:** ADR-016's separate `/view` route, id-addressed serving, byte-detected `Content-Type`, `Content-Disposition` as the control with CSP as defence in depth, `default-src 'none'; sandbox` on that response, the unchanged app-wide CSP, the accepted same-origin residual risk, and its "View text" and "Download" actions. ADR-015 storage/detection/extraction, ADR-013/014 image serving, ADR-023 signature-less bytes, ADR-005 portable layout and ADR-024's one pipeline are all unchanged. No accepted ADR is edited in place.

## Context

ADR-016 deliberately rejected an embedded viewer because it would add a dependency. The plan now asks for a File Note page type that references one stored attachment and renders PDF/Office in place. A Phase 0 prototype (`viewer-proof/RESULT.md`, disposable folder) measured `omni-doc-viewer@0.2.0`: it builds (with a one-line alias for a Node-only optional peer), renders PDF and DOCX from `Uint8Array`, resolves the PDF worker entirely same-origin with no CDN fallback warning, works with all external network blocked, and needs no change to RTWiki's exact app-wide CSP.

## Decision

1. A **File Note** is a page of new type `file` whose content is
   `{version:1, attachmentUrl:'/api/attachments/<opaque-id>', displayName?, detectedFormat}`.
   It does not duplicate bytes. The canonical reference keeps existing
   reference scanning, history retention, trash/restore and attachment search
   working. File Note creation and attachment write commit in one transaction;
   replacing a file creates a new attachment row and atomically updates the
   reference, with no in-place byte mutation.
2. Adopt `omni-doc-viewer@0.2.0`, **exact-pinned**, for PDF and Office rendering
   in File Notes. Use the core `renderDocument` with `Uint8Array` bytes fetched
   from the canonical attachment URL; keep `pdf.workerFallbackCdn: false`;
   package the worker (and `cmaps/`, `standard_fonts/`, `wasm/`, `iccs/` via
   `pdf.assetsUrl`) locally. Alias the Node-only `@napi-rs/canvas` optional peer
   to a browser stub in the bundler config. Ship the package `NOTICE` and all
   downstream licences in the portable build.
3. Do **not** change the app-wide CSP. The viewer's constructable stylesheets
   are CSP-clean and the same-origin worker falls back to `script-src 'self'`.
   Do not use the package's HTML or Markdown renderers where RTWiki already has
   its sandboxed HTML page and Micromark/Shiki pipeline.
4. Keep ADR-016's `/view` route and its controls unchanged. The File Note viewer
   is an additional in-app surface, not a replacement; Download and Open
   externally remain available. Legacy `.doc`/`.ppt` stay unsupported with a
   clear message; `.xls` works via SheetJS.
5. Include extracted text in search indexing with a `file` branch, respecting
   trash visibility. Backup must keep refusing a database caught mid-migration
   with attachment bytes on disk.

## Consequences

Easier: PDF/Office are readable in place; one attachment backs every surface.
Harder: a rendering dependency and its transitive graph enter the portable
build; bundle size and preview memory must be measured; the bundler alias is
load-bearing.

## Risks

Single maintainer; large lazy chunks; pdf.js worker/asset packaging; hostile
documents, aborted renders and unmount cleanup; actual WebView2 runtime. These
are Phase 5 verification items, not accepted-away risks.

## Revisit Conditions

Prototype regression on the compiled Windows app, a licence conflict, or an
owner decision to revert to browser-only viewing.
