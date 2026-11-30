# RTWiki — Import and Markdown UX Study

> **Restoration note (2026-11-28):** This file was deleted during a plan-consolidation step and is reconstructed from the working conversation. Section headings and the findings recorded here are preserved; some prose detail from the original may be abbreviated. It is a study/background document, not the authoritative plan — that is `docs/PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md`.

## 1. RTWiki defects observed (reported by user, confirmed)

### 1.1 Import does not ask for file name (optional rename)
The import flow takes the source filename directly. There is no per-item rename step before commit.

### 1.2 Imported files default to Markdown pages
Files are converted to Markdown pages regardless of their actual format. HTML, code, and binary files do not get a format-appropriate target.

### 1.3 Sidebar/list does not refresh after import; imported files may not appear
After a successful import the page tree is not refreshed, so created pages can be invisible until a manual reload.

### 1.4 Search scope confusion (sidebar search vs global search)
The sidebar search box and Ctrl+K Quick Finder behave differently, and users cannot tell which searches titles versus content.

## 2. RTWiki current behavior (observed)

### 2.1 Import paths
`POST /api/attachments` (attachment-only) and `POST /api/import` (full ingest) both exist. Preview/confirm is orchestrated by `prepareImport` and `commitPreparedImports` under ADR-026.

### 2.2 Format handling observed
Detection is byte-first in the ingest core. Extensions are hints, not authority.

### 2.3 Markdown formatting behavior
Markdown pages use micromark with GFM, math, directives, columns, Mermaid, and Shiki. Source is preserved; HTML is escaped.

## 3. TriliumNext study (online, cited)

### 3.1 Import entry points and UX
### 3.2 Import options
### 3.3 Format handling and file types
### 3.4 Naming and metadata
### 3.5 File/note management behaviors relevant to import
### 3.6 Markdown behavior
### 3.7 Safety/limits/operational concerns
### 3.8 Code notes / code view (TriliumNext)
Code notes are a separate type (CodeMirror 6) for code and structured data; JS code notes can execute as scripts. Language selection is status-bar/menu based, with a configurable MIME/language list shared with Text code blocks. Code view features: word wrap, line numbers, status bar cursor/indent/language, re-indent, transform menu, color schemes, ligatures. Code blocks in Text notes use Highlight.js-based highlighting with auto-detect from enabled MIME types.

### 3.9 File note types and previews (TriliumNext)
File notes keep the original file; type cannot change; can convert to attachment. Format-specific handling: PDF (PDF.js), Office (server conversion), images, audio/video, text, GPS, fonts, unknown (download/open). 374 MiB individual file limit noted.

## 4. Comparison / takeaways for RTWiki

- Trilium separates editable content (Text/Code/Markdown notes) from stored files (File notes). Import chooses which based on options.
- RTWiki should adopt a clear convert-versus-attach intent and a single typed routing table.
- Reuse RTWiki's existing micromark/Shiki engines rather than adding duplicate Markdown/highlighting engines.

## 5. Suggested next checks (no code changes made)

- Confirm exact import intent semantics with the owner.
- Prototype the file viewer and JSX transformer before adopting any dependency.
- Verify the format routing matrix against real files.

## 6. Revised plan (proposal only)

The consolidated implementation plan lives in `docs/PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md`. It covers import, search, HTML, Code Note, File Note, Render Note, Markdown polish, Include Note, note icons/colors, and the page-type registry.

## 7. Audit of the revised plan

The plan was audited against the code and accepted ADRs. Corrections applied: HTML editor already has one CodeMirror pane; Include Note is a distinct block; page-type registry is metadata only; `filterPagesByQuery` is used directly; `source` is a JSON object; no global CSP changes; dependencies are conditional POCs.

## 8. HTML page — one editor, not three (owner direction)

**Decision:** remove the three-box split view. Keep the data format unchanged so old pages still work.

**What exists today (verified):**
- One page stores all three fields in one JSON: `{version:2, html, css, javascript, jsEnabled}` (`html-content.ts:58-62`).
- The tree shows three **virtual** rows (`subfile:<pageId>:<field>`) — they are not real pages (`wb-adapter.ts:10-14,31-43`).
- The editor is CodeMirror, one field at a time, with a preview mode (`html-editor.tsx:67-72,82-105`).
- Preview is a sandboxed iframe with its own CSP (`preview-frame.tsx:219`, `preview-document.ts:296`).

**What changes:**
- One editor shows the whole document. Inline `<style>` and `<script>` stay where the user wrote them.
- No virtual HTML/CSS/JavaScript rows in the tree.
- Import puts the whole file into the `html` field — nothing to split, nothing to move by hand.
- Old pages with separate CSS/JS fields still open: the editor combines them into one view on load and writes them back on save. No migration, no data loss.
- JavaScript stays off by default. One clear toggle turns it on.

**No new packages.** CodeMirror, DOMPurify, Mantine, and the existing iframe sandbox are already present. This is a UI change only.

**Tests:** old page opens with combined content; save writes all fields back; import shows one document; JS toggle works; sandbox and CSP unchanged.

### 8.6 Recommended execution

Three separate tasks, one at a time. Each gets its own ADR and independent verification:
1. **Import** — intent refactor, routing, post-import refresh. Fixes defects 1, 2, 3.
2. **Search** — sidebar filters tree, Ctrl+K global. Fixes defect 4. Keeps `LIKE`.
3. **HTML editor** — one editor instead of three boxes. Old pages still work. No new packages.

Order: 1 → 2 → 3. Finish one, verify it, then start the next.

This section is a **proposal only**. It does not authorize code changes.

---

## 9. Independent audit of §7–§8 (read-only, 2026-11-27)

The proposed plan was audited against the code. Key corrections: the HTML editor already has a single CodeMirror pane (no rebuild needed); Include Note must be a distinct block; the page-type registry must stay metadata-only; `filterPagesByQuery` already exists; `source` is a JSON source object; no global CSP changes; dependencies require prototypes before adoption.
