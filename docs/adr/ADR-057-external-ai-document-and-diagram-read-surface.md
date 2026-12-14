# ADR-057: External AI Document and Diagram Read Surface

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decisions 2026-12-14) |
| **Date** | 2026-12-14 |
| **Deciders** | Project Owner, Lead Developer |
| **Extends** | The external AI tool surface recorded in [PLAN_EXTERNAL_AI_INTEGRATION.md](../PLAN_EXTERNAL_AI_INTEGRATION.md) (Phases 0-3 complete). Does not change [ADR-054](ADR-054-mantine9-native-theme-ssot.md) or [ADR-056](ADR-056-published-palette-ladder-and-hairline-contract.md). |

## Context

External AI tools reach RTWiki only through `GET /api/ai/tools`, which is derived from OpenAPI operations tagged `ai-safe` (`src/server/app.ts:357-375`, `deriveAiTools` in `src/server/openapi/index.ts:176-194`). The existing surface exposes page CRUD, import, attachment upload/download/text, schedule reads and settings reads.

Two content classes were still awkward for an external AI:

- **Office documents.** `GET /api/attachments/:id/text` returns the flat text extracted at ingest. An AI cannot discover which attachments a page owns, gets no structure (sheets, slides), and gets an empty string for legacy `.doc/.xls/.ppt`.
- **Diagrams.** Mermaid/PlantUML/Graphviz sources live inside page content JSON (rich blocks) or the versioned visual-page schema. There is no list, no source extraction, and no targeted edit; fixing one block means fetching and rewriting the whole page JSON.

## Decisions

1. **The `ai-safe` tag remains the only gate.** New tools are ordinary OpenAPI-tagged routes; untagged routes stay absent from the manifest. No second tool list.
2. **Attachment discovery, metadata only, living only.** `GET /api/pages/:id/attachments` lists attachments referenced by a page; `GET /api/attachments` lists all living attachments for orphan discovery, with the pages pagination window (`limit` 50 default / 100 max, `offset`). Neither returns bytes or extracted text.
3. **Structured document text.** `GET /api/attachments/:id/markdown` converts any server-convertible stored document (PDF, Office OOXML and variants, OpenDocument, RTF, EPUB, TeX, text formats; CSV through `csvToMarkdown`) to Markdown. It is JSON only, capped at `100_000` output characters with a `truncated` flag, and never executes document content. Legacy `.doc/.xls/.ppt` answer `422 legacy_view_only`: officeparser cannot parse them server-side; only the browser viewer renders them. `GET /api/attachments/:id/text` returns `{ text, kind, format, extracted }`: `format` is the accepted document extension (e.g. `'docx'`, `'pdf'`, `'doc'`) or `null`, and `extracted` says whether extracted text exists — additive fields on the original `{ text, kind }` contract, with no `truncated` flag (nothing stored records one).
4. **Diagram source read (implemented).** `GET /api/pages/:id/diagrams` and `/:index` return `{ language, source }` for rich `diagram`/`mindMap` blocks and visual-page blocks, addressed by traversal index, capped at 50 entries and a depth of 64, with per-item truncation. No rendering: diagram rendering needs browser DOM/Workers and remains client-side.
5. **Targeted diagram edit (planned, not yet implemented).** `PATCH /api/pages/:id/diagrams/:index` updates one source with `version` CAS through the normal page-update service path (revision capture and search reindex preserved), validates the language against the shared union, and caps the source at `100_000` characters. It is narrower than the already-AI-safe whole-page `PATCH`.
6. **Trust unchanged.** Localhost-only, unauthenticated by design, Host allowlist and same-origin guard on unsafe methods; no binary or irreversible operation is added.

## Consequences

Easier: an AI can go page → attachment → text, and page → diagram → edit, without parsing content JSON or guessing ids. Harder: the document conversion is re-run per request (bounded but not cached), legacy remains opaque, and the 50-entry/depth caps mean very large pages are only partially visible.

## Revisit Conditions

A server-side legacy parser, a diagram render service, an authenticated AI surface, or a change to the `ai-safe` gating mechanism.
