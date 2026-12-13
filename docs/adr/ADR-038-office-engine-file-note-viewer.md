# ADR-038: Office Engine as the File Note Viewer

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorized 2026-12-11; Phase 1 implemented on `feature/office-engine`, Phase 2 pending separate owner approval) |
| **Date** | 2026-12-11 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the viewer-library choice in [ADR-027](ADR-027-file-note-and-document-viewer.md) decision 2 (`omni-doc-viewer@0.2.0` adoption), the stale "`.xls` works via SheetJS" clause in ADR-027 decision 4, and — narrowly — ADR-027 decision 3's "do not change the app-wide CSP" sentence as it applies to `img-src` (decision 2 below). Following ADR-027's own precedent of partially superseding ADR-016, the owner's authorisation of inline File Note viewing itself is **not** superseded. |
| **Remains unchanged** | ADR-027 decision 1 (File Note page model, atomic attachment replacement, no in-place byte mutation), decision 5 (extracted text in search indexing; backup refusal mid-migration), ADR-016's `/view` route and controls, ADR-015 storage/detection/extraction, ADR-013/014 image serving, ADR-023 signature-less bytes, ADR-005 portable layout, and ADR-024's one pipeline. No accepted ADR is edited in place. |

## Context

ADR-027 adopted `omni-doc-viewer@0.2.0` for read-only PDF/Office rendering in
File Notes. It pulls in eight runtime dependencies (`docx-preview`,
`@e965/xlsx`, `pptx-preview`, `emf-converter`, `jszip`, `marked`,
`pdfjs-dist`, `dompurify`) and offers no editing. A Phase 0 spike on a
throwaway branch (since deleted) measured `@p10node/office-engine@0.21.0`
(MIT, zero runtime dependencies) behind RTWiki's existing `DocumentViewer`
seam with synthetic fixtures authored for this repo:

- Renders DOCX/XLSX/PPTX/CSV/PDF (including CJK PDF text via host pdf.js and
  the existing `/pdf-assets/` set) with zero external network requests.
- Same-origin worker (`office-engine.worker` emitted by Vite) works under the
  app-wide CSP via the `script-src 'self'` fallback; no blob workers.
- Edit-save via `controller.save()` produces standard OOXML bytes that pass
  the real `POST /api/import/file-note-revision` endpoint (200) and are
  re-indexed for search; edited DOCX/XLSX/PPTX outputs reopen cleanly in
  Microsoft Office (owner-verified).
- Two measured costs: the engine loads embedded images/charts via
  `URL.createObjectURL`, which the app-wide `img-src 'self' data:` blocks;
  and the package's root entry unconditionally imports its inlined
  `default-worker`, so the lazy File Note chunk is ~1.30 MB gzip even with a
  custom same-origin `worker` prop.

## Decision

1. **Replace `omni-doc-viewer` with `@p10node/office-engine@0.21.0`,
   exact-pinned, plus direct `pdfjs-dist@6.5.438`, exact-pinned** (the version
   already resolved in the lockfile; exactly one pdf.js resolution and one
   `/pdf-assets/` set are kept). Remove `omni-doc-viewer` and its seven
   obsolete licence entries (`omni-doc-viewer`, `docx-preview`, `@e965/xlsx`,
   `pptx-preview`, `emf-converter`, `jszip`, `marked`); `dompurify` stays as a
   direct dependency for the Markdown render path, and office-engine's
   `THIRD_PARTY_LICENSES.txt` is shipped. The `@napi-rs/canvas` bundler stub
   is removed: the web build was verified to succeed without it once pdf.js
   is a direct dependency.

2. **One narrow CSP change: `img-src 'self' data: blob:`.** No other CSP
   directive changes (`script-src`, `worker-src` fallback, `object-src`,
   `frame-ancestors` all unchanged). This is required because the engine
   creates blob URLs for embedded images and charts; the spike verified that
   adding `blob:` to `img-src` alone resolves every violation and that no
   other directive needs relaxation. Blob image URLs are same-origin,
   document-derived, and inert as images; executable schemes remain blocked
   by the unchanged `script-src`/`object-src` and by link neutralization
   (decision 5).

3. **Bundle cost accepted.** The lazy File Note chunk is ~1.30 MB gzip
   (upstream `default-worker` inlining; no brittle Rollup/shim workaround is
   built to strip it), the same-origin worker is ~615 KB gzip, and the total
   portable payload delta is ~+1.75 MB compressed — under the owner's +3 MB
   cap. Startup is unaffected because the viewer stays behind the existing
   lazy File Note workspace boundary. Any future version bump must re-measure
   built `build/web` output against these numbers.

4. **Scope: strict parity first, editing allowlist DOCX/XLSX/PPTX only.**
   Phase 1 is view-only parity for DOCX, XLSX, PPTX, PDF, CSV. Phase 2
   (separate owner approval) enables in-app editing for **DOCX, XLSX, PPTX
   only**; CSV stays view-only because the engine saves CSV as XLSX bytes —
   CSV→XLSX conversion is deferred to Phase 1b together with ODT/ODS/ODP/RTF
   preview/edit. Legacy `.doc`/`.xls`/`.ppt` remain **refused at ingest**;
   this corrects ADR-027 decision 4's stale "`.xls` works via SheetJS" claim
   (shipped File Notes never rendered `.xls`; legacy Office is rejected by
   byte detection). The same correction is applied to
   `PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md` §5.1 and `PENDING_ACTIONABLE.md` §4
   in this change; ADR-027 itself is not edited.

5. **Host wiring keeps RTWiki in control.** `DocViewer` runs `headless` with
   `allowSave={true}` (so Phase 2's `controller.save()` host path works),
   `allowDownload={false}`, `fileMenu={false}`, `captureSelectAll={false}`
   (Ctrl+A must not hijack RTWiki chrome), and `injectStyles={false}` with an
   explicit `@p10node/office-engine/styles.css` import. There is no
   `onWarning` prop (`onLoad`/`onError` only). RTWiki owns the top action row
   (Save, Download, Open externally, Upload revision); the engine formatting
   toolbar appears only in Edit mode (Phase 2), and print stays hidden unless
   it works with no further CSP change. PDF is rendered by host-provided
   pdf.js (same-origin worker, existing `/pdf-assets/`). Because the engine's
   built-in link filter allows `tel:`, `sms:`, `ftp(s):`, and relative paths,
   RTWiki's `MutationObserver` + `neutraliseHostileLinks` remains required to
   enforce the stricter `http/https/mailto/#`-only policy for the React
   lifecycle.

6. **Upgrade and rollback discipline.** Exact pins only (no caret/range). Any
   version bump reruns the Phase 0 gates: fixture round-trip through the real
   revision endpoint, unchanged-CSP/network checks, hostile-link check,
   Windows 11 WebView2 smoke, and bundle inventory. Hard rollback triggers —
   abort and restore `omni-doc-viewer` — are: failure on the unchanged CSP
   (beyond decision 2), any external network call, hostile-link
   neutralization failure, real-endpoint round-trip failure, corrupted reopen
   in Word/Excel/PowerPoint, or bundle growth beyond the accepted numbers
   without owner waiver. The rollback path is retained until Phase 2
   sign-off.

## Consequences

Easier: one MIT, zero-dependency engine replaces eight transitive packages
and adds a proven edit-save path for DOCX/XLSX/PPTX on the existing atomic
File Note revision flow (new BLOB + version-checked reference + search
re-index in one transaction). Harder: a pre-1.0 single-maintainer dependency
with a ~1.30 MB gzip lazy chunk, one narrow CSP widening (`img-src blob:`),
and a permanent fixture/WebView2 regression burden for every bump.

## Risks

Pre-1.0 API churn and bus factor (mitigated by exact pin, decision 6, and the
adapter seam in `document-viewer.tsx`); silent fidelity loss on edit-save for
unsupported constructs (charts/SmartArt/footnotes/conditional formatting are
documented engine limitations — original bytes always remain in revision
history); `default-worker` inlining growth on bump (re-measured per decision
3/6); actual WebView2 runtime differences from Chromium (Phase 0 verified
Chromium on Windows 11; compiled-app smoke remains a Phase 1 check).

## Revisit Conditions

A Phase 0 gate failure on bump, a licence conflict, upstream abandonment, or
an owner decision to revert to `omni-doc-viewer` or browser-only viewing.
