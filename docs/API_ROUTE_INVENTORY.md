# API Route Inventory — Rust backend

**Status:** Checked-in inventory (Phase 0a of [RTWiki_Frontend_Rust_Integration_Durability_Plan.md](RTWiki_Frontend_Rust_Integration_Durability_Plan.md) §6 and §7).
**Branch / HEAD:** `feature/rust-backend-migration` (reconciled for Stage 2 `WP-2-D` on 2026-12-31; prior baseline `2544718`).
**Scope:** every production HTTP route the Rust/Axum backend registers. Source of truth: `src-tauri/src/http/router.rs` and the feature routers it nests. Tauri IPC commands (`get_close_behavior`, `restart_server`, …) are not HTTP routes and are out of scope here.

This document is the API-contract reference the plan requires before any DTO or response-handling change (P2.2, P2.8, Phase 4 item 1). When a route changes, update this document in the same change.

---

## 1. How to read this document

- Paths are written exactly as the client sees them (`/api/pages`, not the nested prefix + `/`).
- **OpenAPI** column: whether the operation appears in `/openapi.json`. Every documented operation is tagged `ai-safe` (31 of 31), so every documented operation also appears in `/api/ai/tools` when its group is enabled. `no` means deliberately untagged (mounted without a `utoipa::path` annotation), exactly like the Bun captures it preserves.
- **AI tool** column names the tool group (`/api/<group>/…`, one of `pages`, `attachments`, `schedule`, `settings`, `import`), which `/api/ai/tools` filters on. `no` means the operation is absent from the manifest regardless of settings.
- Error bodies are JSON unless a row says otherwise. Standard error responses use the typed envelope `{ "error": <message>, "code": <ApiErrorCode> }` (`src-tauri/src/core/error.rs`, mirrored in `src/shared/contracts/errors.ts` and `src-tauri/tests/fixtures/error-catalog.json`). Specialized restore/shutdown preflight and refusal envelopes keep their dedicated shapes (§15–§16).
- "Wrong method" is never a 405 except where noted: Bun has no 405 for unmatched method+path, so each router has a fallback returning `404 {"error":"Not found","code":"not_found"}`. The two exceptions are `/api/shutdown/` and the diagnostics roots, which answer `405 {"error":"Method not allowed","code":"method_not_allowed"}` for non-POST.
- HEAD is answered by every GET route (Axum's `get` matches HEAD; the body is dropped). It is not repeated per row.
- `+` in a query value decodes to a space; a malformed `%` escape stays literal; the **first** occurrence of a repeated query key wins (`query_first`, `http/query.rs`).

## 2. Global request pipeline

Applied to every request in this order (outermost first), mirroring the retired Bun `app.ts` registration order (`http/router.rs` module docs):

| # | Layer | Behaviour |
|---|---|---|
| 1 | `document_csp_middleware` | Promotes a handler's per-response document CSP (attachment document download/view, render-compiler worker, static worker asset) to the `Content-Security-Policy` header after every other layer. No main-app CSP is ever sent (ADR-046). |
| 2 | `nonce_middleware` | Generates a per-request 16-byte base64 nonce, injected into served HTML documents (`<meta name="rtwiki-preview-nonce">` and the theme-bootstrap script tag). |
| 3 | `security_headers_middleware` | Sets 12 Hono-default headers on every response: `Cross-Origin-Resource-Policy: same-origin`, `Cross-Origin-Opener-Policy: same-origin`, `Origin-Agent-Cluster: ?1`, `Referrer-Policy: no-referrer`, `Strict-Transport-Security: max-age=15552000; includeSubDomains`, `X-Content-Type-Options: nosniff`, `X-DNS-Prefetch-Control: off`, `X-Download-Options: noopen`, `X-Frame-Options: DENY`, `X-Permitted-Cross-Domain-Policies: none`, `X-XSS-Protection: 0`, `Permissions-Policy: geolocation=(), microphone=(), camera=()`. Removes `X-Powered-By`. **No `Content-Security-Policy`.** |
| 4 | `api_cache_middleware` | Fills `Cache-Control: no-store` on `/api/*` responses that did not set one (registered before the Host guard so a refused request carries it too). Attachment byte responses keep their own `private, no-cache`. |
| 5 | `host_guard` | Every request: `Host` must be loopback (`127.0.0.0/8`, `localhost`, `::1`), the configured host, or bracketed/unparseable (fail-open). Refusal: `403 {"error":"Forbidden","code":"forbidden"}`. This is the DNS-rebinding control. |
| 6 | `origin_guard` | `POST`/`PUT`/`PATCH`/`DELETE` only: `Sec-Fetch-Site` (when present) must be `same-origin`; else `Origin` must equal the request origin; else `Referer` must; absent browser headers = CLI path accepted. Refusal: same 403 body. |
| 7 | Router | The routes below, then the static fallback. |

There is **no authentication**: RTWiki is a single-user local application. Access control is the loopback bind plus the Host allowlist, the same-origin guard, and the per-process shutdown token for the destructive routes. No `Access-Control-Allow-*` header is sent anywhere; a cross-origin preflight gets no CORS answer.

There is **no global request-body ceiling**: every limit below is enforced per route by its reader.

## 3. Route totals

| Area | Operations |
|---|---|
| Health | 1 |
| OpenAPI / AI tools | 2 |
| Pages (`/api/pages`, includes page attachments) | 21 |
| Diagrams (mounted under `/api/pages`) | 3 |
| Recovery | 1 |
| Attachments | 10 |
| Import | 5 |
| Schedule | 15 |
| Settings | 8 |
| Backup | 6 |
| Shutdown | 2 |
| Diagnostics | 2 |
| Static fallback | 1 catch-all |
| **Total** | **77** (76 explicit method+path operations + 1 fallback) |

Of the 76 explicit operations, **31 are documented in `/openapi.json`** (26 paths, all `ai-safe`, all therefore AI tools) and **45 are deliberately undocumented**.

## 4. Body readers and limits

| Reader | Used by | Limit | Refusals |
|---|---|---|---|
| `read_json_with_limit` | pages (4 MiB), import confirm (4 MiB), schedule/presets (1 MiB), backup settings/run/restore (1 MiB) | per call | `415` unless the media-type essence is `application/json` or `*+json`; `413` when declared `Content-Length` or streamed bytes exceed the limit; `400 {"error":"Empty request body","code":"invalid_request"}`; `400 {"error":"Invalid JSON","code":"invalid_request"}` |
| `read_settings_body` | settings PUTs | 4 KiB (`MAX_SETTINGS_BODY_BYTES`) | as above, plus `400 {"error":"Invalid JSON","code":"invalid_request"}` for a parsed non-object |
| `read_diagnostics_body` | client-errors, client-debug-events | 8 KiB / 32 KiB | `403` if not same-origin; `400 {"error":"Expected application/json","code":"invalid_request"}` (case-sensitive `contains` check); `413 {"error":"Payload too large","code":"payload_too_large"}`; `429` when rate-limited (checked before body read); `400 {"error":"Invalid JSON","code":"invalid_request"}` |
| `read_multipart_with_limit` | import (5 routes), attachment upload | 100 MiB (`PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES`) | `parseInt` `Content-Length` precheck (skipped with `Transfer-Encoding`), then a streaming ceiling; `413` on overflow; `415`/`400` media-type refusals per route; malformed multipart → route-specific (see rows) |

Constants live once in `src-tauri/src/core/config` (`MAX_PAGE_JSON_BODY_BYTES = 4 MiB`, `MAX_SCHEDULE_JSON_BODY_BYTES = 1 MiB`, `MAX_CLIENT_ERROR_BODY_BYTES = 8 KiB`, `MAX_CLIENT_DEBUG_BODY_BYTES = 32 KiB`, `PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES = 100 MiB`).

## 5. Error catalogue (typed `ApiErrorCode` envelope)

Since P2-1b, every standard error response carries a mandatory `code` matching the 30-variant `ApiErrorCode` catalogue (`src-tauri/src/core/error.rs`, `src/shared/contracts/errors.ts`, `src-tauri/tests/fixtures/error-catalog.json`):

| Shape | Where |
|---|---|
| `{"error":<msg>,"code":"invalid_request"}` | validation 400s, empty/malformed JSON, missing file pre-check, malformed percent-encoding |
| `{"error":"Forbidden","code":"forbidden"}` | Host/origin guards, static path traversal |
| `{"error":"Not found","code":"not_found"}` | unmatched path or method (router fallback), missing pages/entries/reminders/presets/attachments |
| `{"error":"Method not allowed","code":"method_not_allowed"}` | non-POST on `/api/shutdown/`, `/api/client-errors/`, `/api/client-debug-events/` |
| `{"error":<msg>,"code":"unsupported_media_type"}` | non-JSON `Content-Type` on JSON routes |
| `{"error":<msg>,"code":"payload_too_large"}` | body/header cap exceeded on JSON or diagnostics routes |
| `{"error":<msg>,"code":"rate_limited"}` | diagnostics 429 (`client-errors` 20/min, `client-debug-events` 120/min), checked before body read |
| `{"error":<msg>,"code":"version_conflict"}` | 409 CAS mismatch on page update/convert/diagram edit |
| `{"error":<msg>,"code":"recovery_data_expired"}` | 410 from revision/batch restore |
| `{"error":"Internal server error","code":"internal_error"}` | every unmapped 500 |
| `{"error":"Backup is unavailable","code":"service_unavailable"}` | backup routes when data directory is unavailable |
| `{"error":<msg>,"code":"confirmation_required"}` | permanent delete (page, attachment), preset replace |
| `{"error":<msg>,"code":<domain code>}` | import and attachment ingest/markdown refusals (`too_large`, `wrong_media_type`, `no_file`, `empty`, `unsupported_type`, `svg_not_supported`, `too_many_pixels`, `extract_failed`, `legacy_office`, `password_protected`, `unsupported_source`, `invalid_field`, `text_too_long`, `conversion_failed`, `parent_not_found`, `bytes_unavailable`, `legacy_view_only`, `internal`) |

Specialized non-standard wire envelopes are preserved unchanged: restore preflight/refusal (`ok: false`, `reason`), manual backup 409 (`ok: false`, `reason`), restore status (`restoreReady`, `bootId`, `operation`), and `POST /api/shutdown` 202 (`status: shutting_down`).

---

## 6. Health

| Method + path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|
| `GET /health` (also HEAD) | none | `200 {"status":"ok","app":"RTWiki","version":"0.1.0","db":{"ready":true},"time":"<ISO-8601 UTC ms>"}` | `503` with `status:"error"`, `db.ready:false` when the `SELECT 1` round-trip through `DbWorker` fails; any other method → `404 {"error":"Not found","code":"not_found"}` | no | no |

Notes: liveness only (a `SELECT 1`), never the startup integrity check. `time` is taken before the probe. No query parameters.

## 7. OpenAPI / AI tools

| Method + path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|
| `GET /openapi.json` | none | `200` the cached spec, `content-type: application/json` | non-GET/HEAD → `404 {"error":"Not found","code":"not_found"}` | it *is* the document | no (not an operation) |
| `GET /api/ai/tools` | none | `200 {"tools":[…],"enabled":<bool>,"groups":{pages,attachments,schedule,settings,import}}` | non-GET/HEAD → `404` | no | it *is* the manifest |

Notes:
- The spec is generated once at router construction and served byte-identically; a generation failure aborts startup instead of serving `{}`.
- `/api/ai/tools` reads `ai.tools` from the database only (no query parameters). A settings read failure answers `{enabled:false, groups:{}}` (empty groups, not defaults) with no tools. Disabled → `tools: []`. Enabled → only tools whose path group is enabled.
- Each AI tool is `{name, description, method, path, parameters, requestBody}` derived from one `ai-safe` OpenAPI operation. `name` is the operationId, `description` the summary (then description), `parameters` defaults to `[]`, `requestBody` to `null`.
- The document currently carries **26 paths / 31 operations**, all tagged `ai-safe`, with response descriptions only (no response body schemas).

## 8. Pages

Mounted at `/api/pages` (`pages_router`). Request bodies on the JSON routes go through the shared page reader: `4 MiB` ceiling, JSON media type required, `400` for empty/invalid JSON, validation messages are Bun's Zod first-issue text.

Page error mapping (shared): `400` validation (`invalid_request`), `404 {"error":"Page not found","code":"not_found"}`, `409` version conflict (`version_conflict`) with the fixed message "This page was changed in another tab or window…", hierarchy errors at their own status with their message and `code`, `410` recovery expiry (`recovery_data_expired`), diagram `404`/`422`, and the generic `500 {"error":"Internal server error","code":"internal_error"}` for database/unknown failures. Exceptions are noted per route.

| # | Method + path | Query / path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|---|
| 1 | `GET /api/pages` | `q`, `limit`, `offset`, `template`, `snippet` | none | `200 {"pages":[PageSummary…],"total":<n>}` (`content` omitted; includes `preview` + `backlinkCount`) | `400` invalid search length / pagination / filter | yes (`getApiPages`) | pages |
| 2 | `POST /api/pages` | — | JSON ≤ 4 MiB: `CreatePageSchema` | `201 {"page":Page}` | `400`, `415`, `413`, page-error mapping | yes (`postApiPages`) | pages |
| 3 | `POST /api/pages/batch` | — | JSON ≤ 4 MiB: `{pages:[CreatePageSchema × 1..100]}` | `201 {"pages":[Page…]}` | `400` (any item invalid → nothing created), `415`, `413` | yes (`postApiPagesBatch`) | pages |
| 4 | `POST /api/pages/batch-delete` | — | JSON ≤ 4 MiB: `{ids:[uuid × 1..500]}` | `200 {"trashedIds":[…],"total":<n>}` | `400`, `415`, `413` | yes (`postApiPagesBatchDelete`) | pages |
| 5 | `POST /api/pages/batch-move` | — | JSON ≤ 4 MiB: `{moves:[{id,newParentId,newPosition} × 1..500]}` | `200 {"movedIds":[…],"total":<n>}` | `400` hierarchy/invalid (nothing moved), `404` page/parent missing (nothing moved), `415`, `413` | yes (`postApiPagesBatchMove`) | pages |
| 6 | `POST /api/pages/batch-restore` | — | JSON ≤ 4 MiB: `{ids:[uuid × 1..500]}` | `200 {"restoredIds":[…],"total":<n>}` | `400`, `410` expired snapshot (nothing restored), `415`, `413` | yes (`postApiPagesBatchRestore`) | pages |
| 7 | `GET /api/pages/tree` | — | none | `200 {"pages":[PageSummary…],"total":<n>}` (`content` omitted; ordered `parent_id`, `position`, `id`) | page-error mapping | **no** | no |
| 8 | `GET /api/pages/trash` | — | none | `200 {"pages":[PageSummary…],"total":<n>}` (`content` omitted; includes `preview`) | page-error mapping | **no** | no |
| 9 | `GET /api/pages/{id}` | path `id` (any string) | none | `200 {"page":Page}` | `404 {"error":"Page not found","code":"not_found"}` | yes (`getApiPagesById`) | pages |
| 10 | `PATCH /api/pages/{id}` | path `id` | JSON ≤ 4 MiB: `UpdatePageSchema` (`version` required) | `200 {"page":Page}` | `400` (incl. presence rejection of `pageType`/`parentId`), `404`, `409` conflict, `415`, `413` | yes (`patchApiPagesById`) | pages |
| 11 | `DELETE /api/pages/{id}` | path `id` | none | `200 {"ok":true}` (soft delete) | `404` | yes (`deleteApiPagesById`) | pages |
| 12 | `GET /api/pages/{id}/attachments` | path `id` | none | `200 {"attachments":[AiAttachmentSummary…],"total":<n>}` | `404 {"error":"Page not found","code":"not_found"}` | yes (`getApiPagesByIdAttachments`) | pages |
| 13 | `GET /api/pages/{id}/backlinks` | path `id` | none | `200 {"backlinks":[{id,title,snippet}…]}` ordered `updated_at DESC` | none for an unknown id (empty list) | **no** | no |
| 14 | `GET /api/pages/{id}/links` | path `id` | none | `200 {"links":[{id,title,snippet}…]}` ordered `updated_at DESC` | none for an unknown id (empty list) | **no** | no |
| 15 | `GET /api/pages/{id}/revisions` | path `id` | none | `200 {"revisions":[RevisionSnapshot…]}` | `404` page not found (probe includes trashed pages) | **no** | no |
| 16 | `POST /api/pages/{id}/revisions/{revId}/restore` | path `id`, `revId` | none | `200 {"page":Page}` | `404 {"error":"Page not found in trash","code":"not_found"}`, `410` | **no** | no |
| 17 | `POST /api/pages/{id}/convert` | path `id` | JSON ≤ 4 MiB: `{targetType, expectedVersion ≥ 1}` | `200 {"page":Page,"conversion":{"from","to","lossy"},"warning"?:string}` | `400` invalid/unavailable pair, `404`, `409`, `415`, `413` | yes (`postApiPagesByIdConvert`) | pages |
| 18 | `POST /api/pages/{id}/move` | path `id` | JSON ≤ 4 MiB: `{newParentId: uuid|null (required key), newPosition ≥ 0}` | `200 {"page":Page,"originParentId","originSiblings":[{id,position}],"destinationParentId","destinationSiblings":[…]}` | `400` hierarchy/invalid, `404`, `415`, `413` | yes (`postApiPagesByIdMove`) | pages |
| 19 | `POST /api/pages/{id}/duplicate` | path `id` | none | `201 {"page":Page}` | `404` | yes (`postApiPagesByIdDuplicate`) | pages |
| 20 | `POST /api/pages/{id}/restore` | path `id` | none | `200 {"page":Page}` | `404 {"error":"Page not found in trash","code":"not_found"}`; **`500`** for expired recovery data (this route does not map 410 — preserved Bun parity) | yes (`postApiPagesByIdRestore`) | pages |
| 21 | `DELETE /api/pages/{id}/permanent` | `confirm=permanent` required | none | `200 {"ok":true}` | `400 {"error":"Permanent deletion requires confirmation","code":"confirmation_required"}`, `404 {"error":"Page not found in trash","code":"not_found"}` | **no** | no |

Notes:
- `GET /api/pages` query semantics: `q` is a substring search over `search_index` limited to 200 UTF-16 units; an empty `q` is no search (whitespace-only takes the plain branch in the repository). `limit` default 50, integer 1–100; `offset` default 0, non-negative integer; `template`/`snippet` accept only the literal `true` when present. Ordering is `updated_at DESC, rowid DESC` (the plan's P2.3 records why this is not a stable snapshot). Each listed `PageSummary` omits `content` and carries `preview` and `backlinkCount`; single-page `Page` responses carry `content` and `preview` and omit `backlinkCount`.
- `CreatePageSchema`: `title` required 1–200 code points; `pageType` default `rich`; `content` default `""`; `parentId` nullable uuid; `icon`/`color` enum-or-null; `templateId` non-nullable uuid; `isTemplate`/`isSnippet` booleans. Unknown keys are stripped.
- `UpdatePageSchema`: `title` 1–200, `content`, `version` required ≥ 1, `icon`/`color` nullable (null clears), `isTemplate`, `isSnippet`. `pageType` and `parentId` are rejected with a message before schema parsing.
- The `Page` (`PageDocument`) wire shape (camelCase): `id,title,content,preview,pageType,parentId,position,createdAt,updatedAt,deletedAt,version,icon,color,isTemplate,isSnippet` and `backlinkCount` only when populated. `PageSummary` (returned by `GET /api/pages`, `GET /api/pages/tree`, and `GET /api/pages/trash`) has the same shape without `content`. `structureVersion` is deliberately not serialised.
- `POST /api/pages/{id}/restore`'s 500-on-expired-recovery is the one deliberate deviation from the shared mapping; do not "fix" it without a parity decision.
- Trash list ordering is `deleted_at DESC` with no tie-break (Bun parity). Backlink/link ordering is `updated_at DESC` of the referencing page.
- Route 12 is owned by the attachments slice but registered in the pages router.

## 9. Diagrams (mounted under `/api/pages`)

| # | Method + path | Query / path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|---|
| 22 | `GET /api/pages/{id}/diagrams` | path `id` | none | `200 {"diagrams":[{index,blockId?,language,source,truncated}…],"total":<n>}` | `404` page, `422` malformed stored content | yes (`getApiPagesByIdDiagrams`) | pages |
| 23 | `GET /api/pages/{id}/diagrams/{index}` | path `id`, `index` | none | `200 {"diagram":{…}}` | precedence: `404` page → `400` bad index → `422` malformed content → `404 {"error":"Diagram not found","code":"not_found"}` | yes (`getApiPagesByIdDiagramsByIndex`) | pages |
| 24 | `PATCH /api/pages/{id}/diagrams/{index}` | path `id`, `index` | JSON ≤ 4 MiB: `{version ≥ 1, source ≤ 100 000 chars, language?: "mermaid"\|"plantuml"\|"graphviz"}` | `200 {"page":Page}` | `400` bad index/body, `404` page, `409` conflict, `422`, `415`, `413` | yes (`patchApiPagesByIdDiagramsByIndex`) | pages |

Notes: `blockId` is omitted entirely when absent (never `null`). Index is parsed from the path as a non-negative integer (the documented schema says `i64 minimum 0`; runtime text parsing yields 400 otherwise). The PATCH composes content surgery then the normal version-checked page update.

## 10. Recovery

| # | Method + path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|
| 25 | `GET /api/recovery/operations` | none | `200 {"operations":[OperationRecord…]}` (at most 100) | page-error mapping | **no** | no |

## 11. Attachments

Mounted at `/api/attachments`. Metadata JSON from `toResponse` is `{id,url,mimeType,byteSize,kind,signatureless,originalName,deletedAt}`; list summaries are `AiAttachmentSummary` `{id,originalName,mimeType,kind,byteSize,hasExtractedText}`.

| # | Method + path | Query / path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|---|
| 26 | `GET /api/attachments` | `limit` (default 50, 1–100), `offset` (≥ 0) | none | `200 {"attachments":[AiAttachmentSummary…],"total":<n>}` | `400` invalid pagination | yes (`getApiAttachments`) | attachments |
| 27 | `POST /api/attachments` | — | multipart/form-data ≤ 100 MiB, field `file` (last wins) | `201 {"attachment":{…},"warning"?{code,message}}` | `413 {"error":"That file is too large","code":"too_large"}`, `400 {"error":"No file provided","code":"no_file"}`, `400` empty file, `415` unsupported type/SVG/pixels/legacy/password/encrypted, `400` generic ingest refusal with code, `500` | yes (`postApiAttachments`) | attachments |
| 28 | `GET /api/attachments/trash` | — | none | `200 {"attachments":[toResponse…],"total":<n>}` | `500` | **no** | no |
| 29 | `GET /api/attachments/{id}` | path `id` | none | `200` streamed bytes | `404 {"error":"Not found","code":"not_found"}` (missing, trashed, or legacy NULL bytes) | yes (`getApiAttachmentsById`) | attachments |
| 30 | `GET /api/attachments/{id}/view` | path `id` | none | `200` streamed inline document | `400 {"error":"Not a document","code":"invalid_request"}`, `404` (not servable / no bytes) | **no** | no |
| 31 | `GET /api/attachments/{id}/text` | path `id` | none | `200 {"text","kind","format","extracted"}` | `404` | yes (`getApiAttachmentsByIdText`) | attachments |
| 32 | `GET /api/attachments/{id}/markdown` | path `id` | none | `200 {"markdown","truncated","images":[…],"warnings":[…]}` | `404`; `413` stored bytes over 100 MiB; `415` not a document/not convertible; `422` with `code` `legacy_view_only` \| `bytes_unavailable` \| `conversion_failed` | yes (`getApiAttachmentsByIdMarkdown`) | attachments |
| 33 | `DELETE /api/attachments/{id}` | path `id` | none | `200 {"ok":true}` (soft delete) | `404` | **no** | no |
| 34 | `POST /api/attachments/{id}/restore` | path `id` | none | `200 {"attachment":{…}}` | `404` | **no** | no |
| 35 | `DELETE /api/attachments/{id}/permanent` | `confirm=permanent` | none | `200 {"ok":true}` | `400 {"error":"Confirmation required","code":"confirmation_required"}`, `404` | **no** | no |

Notes:
- **Streaming (routes 29, 30):** the body is a `BLOB` streamed in `BLOB_STREAM_CHUNK_BYTES` slices, one DB job per slice, through a channel bounded to one slice (a slow client backpressures; a 100 MB file is never held whole). Headers: stored MIME type, `X-Content-Type-Options: nosniff`, `Cache-Control: private, no-cache`, `ETag: "<id>"`, `Content-Length` = actual blob length. Documents add `Content-Disposition` (forced `attachment` on 29, `inline` on 30) and a per-response document CSP. Range requests are not supported. A mid-stream failure ends the body with one opaque error after the committed 200 (detail only in the log).
- No `Range`/`If-None-Match` handling: every byte response is full-length.
- Ordering: the living list is `created_at DESC, rowid DESC` with `LIMIT/OFFSET`; the trash list is `created_at DESC` without pagination.

## 12. Import

Mounted at `/api/import`. Multipart ceiling is 100 MiB for every route here; text fields are read last-wins except on preview (first-wins), exactly as the two Bun routes differ.

| # | Method + path | Fields | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|
| 36 | `POST /api/import` | file `file`; text `title,parentId,source,intent,targetType,icon,color,items` | `201 {"page":…,"attachment":{…},"provenance":{…},"warnings":[…]}` | `400` `no_file`/`invalid_field`/`unsupported_source`, ingest refusal with its code and status, `413 too_large`, `415 wrong_media_type`, `500 internal` | yes (`postApiImport`) | import |
| 37 | `POST /api/import/preview` | `file` (repeatable, ≤ 50 files); text fields first-wins | `200 {"previewId":uuid,"pages":[{title,pageType,byteSize,originalName,mimeType,warnings,intent,targetType,detectedFormat?,markdown?}…]}` | same multipart/field errors; a preparation refusal maps like route 36 | **no** | no |
| 38 | `DELETE /api/import/preview/{id}` | path `id` | `200 {"ok":true}` always (idempotent, unknown id is a no-op) | none | **no** | no |
| 39 | `POST /api/import/confirm` | JSON ≤ 4 MiB: `{previewId, parentId?, items?:[{title,intent,targetType,targetPageId,expectedVersion,content}]}` | `201 {"pages":[Page…],"warnings":[…]}` | `400 invalid_field` (expired/unknown preview, changed intent/target, bad fields), `422 conversion_failed`, `500 internal`, `415`, `413` | **no** | no |
| 40 | `POST /api/import/file-note-revision` | `file`; text `pageId`, `expectedVersion`, `displayName`, `detectedFormat` | `200 {"page":…,"attachmentId":…,"attachment":{…}}` | `400 invalid_field`, `404 not_found`, `409 version_conflict`, `500 internal`, multipart errors | **no** | no |

Notes:
- `source` is a JSON string, default `{"kind":"file"}`; `paste` and `api` are rejected with `400 unsupported_source` before any bytes are examined.
- `intent` is `convert` | `attach` | `file-note`; `targetType` and `items[].targetType` are page-type enums; `items` is a JSON array string, index-aligned per file.
- A preview holds prepared bytes in memory: TTL 10 min, at most 32 entries, 256 MiB aggregate, 50 files per preview; confirm consumes it once.
- Attachment-upload and import share the same ingest pipeline; only the route vocabulary differs.

## 13. Schedule

Mounted at `/api/schedule` (with `/presets` nested). JSON bodies use the shared 1 MiB reader. Validation messages are Bun's Zod first-issue text; service validation answers `400`.

| # | Method + path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|
| 41 | `GET /api/schedule/entries` | none | `200 {"entries":[ScheduleEntry…]}` | 500 | yes (`getApiScheduleEntries`) | schedule |
| 42 | `POST /api/schedule/entries` | JSON ≤ 1 MiB: `scheduleEntrySchema` | `201 {"entry":ScheduleEntry}` | `400` validation | **no** | no |
| 43 | `GET /api/schedule/entries/{id}` | none | `200 {"entry":…}` | `404 {"error":"Entry not found","code":"not_found"}` | yes (`getApiScheduleEntriesById`) | schedule |
| 44 | `PATCH /api/schedule/entries/{id}` | JSON ≤ 1 MiB | `200 {"entry":…}` | `400`, `404` | **no** | no |
| 45 | `DELETE /api/schedule/entries/{id}` | none | `200 {"ok":true}` | `404` | **no** | no |
| 46 | `GET /api/schedule/reminders` | none | `200 {"reminders":[Reminder…]}` | 500 | yes (`getApiScheduleReminders`) | schedule |
| 47 | `POST /api/schedule/reminders` | JSON ≤ 1 MiB | `201 {"reminder":…}` | `400` | **no** | no |
| 48 | `GET /api/schedule/reminders/{id}` | none | `200 {"reminder":…}` | `404 {"error":"Reminder not found","code":"not_found"}` | yes (`getApiScheduleRemindersById`) | schedule |
| 49 | `PATCH /api/schedule/reminders/{id}` | JSON ≤ 1 MiB | `200 {"reminder":…}` | `400`, `404` | **no** | no |
| 50 | `DELETE /api/schedule/reminders/{id}` | none | `200 {"ok":true}` | `404` | **no** | no |
| 51 | `GET /api/schedule/presets` | none | `200 {"presets":[SchedulePreset…]}` | 500 | **no** | no |
| 52 | `POST /api/schedule/presets` | JSON ≤ 1 MiB: `{name 1–120, data:{periods:[…],reminders:[…]}}` | `201 {"preset":…}` | `400` | **no** | no |
| 53 | `PATCH /api/schedule/presets/{id}` | JSON ≤ 1 MiB: `{name?, data?}` | `200 {"preset":…}` | `400`, `404 {"error":"Preset not found","code":"not_found"}` | **no** | no |
| 54 | `DELETE /api/schedule/presets/{id}` | none | `200 {"ok":true}` | `404` | **no** | no |
| 55 | `POST /api/schedule/presets/apply` | JSON ≤ 1 MiB: `{source:{type:"builtin",key}\|{type:"custom",id}, mode:"replace"\|"add"}`; `?confirm=permanent` required for `replace` | `200 {"ok":true}` (a pre-replace snapshot is written and logged when replacing) | `400 {"error":"Replacing the timetable requires confirmation","code":"confirmation_required"}`, `400` validation, `500` snapshot-failed message | **no** | no |

Notes:
- Entry shape (camelCase): `id,recurrenceKind,title,weekdays,date,startTime,endTime,linkedPageId,category,color,notes,notifications,enabled,createdAt,updatedAt`. `HH:mm` and `YYYY-MM-DD` are shape-checked; cross-field rules: weekly needs weekdays and no date, one-off needs a date and no weekdays, end after start.
- Reminder shape: `id,title,dueDatetime` (`YYYY-MM-DDTHH:mm`), `linkedPageId,message,notifications,enabled,createdAt,updatedAt`.
- The four documented GETs are the whole OpenAPI surface for this family; writes and presets are undocumented, and `presets/apply` with `mode:"replace"` deletes every entry and reminder (the plan records this as product-risk: no confirmation dialog beyond the query flag, no undo).
- Ordering: entries, reminders and presets have no explicit `ORDER BY` (SQLite storage order); the preset list returns built-ins first, then custom rows.

## 14. Settings

Mounted at `/api/settings`. PUT bodies are capped at 4 KiB; every PUT merges into the stored values inside one DB job (no lost updates). Documented: the four GETs only.

| # | Method + path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|
| 56 | `GET /api/settings/server` | none | `200 {"port":<live>,"configuredPort":<n>,"defaultPort":8080,"restartRequired":false}` | 500 | yes (`getApiSettingsServer`) | settings |
| 57 | `PUT /api/settings/server` | `{port: 1024–65535}` | `200 {"port":<saved>,"restartRequired":<bool>}` | `400 {"error":"Port must be an integer between 1024 and 65535","code":"invalid_request"}` | **no** | no |
| 58 | `GET /api/settings/desktop` | none | `200 {"closeBehavior":"ask"\|"minimize"\|"quit","rememberCloseChoice":<bool>}` | 500 | yes (`getApiSettingsDesktop`) | settings |
| 59 | `PUT /api/settings/desktop` | `{closeBehavior?, rememberCloseChoice?}` | `200` same shape | `400` validation | **no** | no |
| 60 | `GET /api/settings/appearance` | none | `200 {"themeId","colorScheme","themes":[{"id","name"}…]}` | 500 | yes (`getApiSettingsAppearance`) | settings |
| 61 | `PUT /api/settings/appearance` | `{themeId?, colorScheme?}` | `200 {"themeId","colorScheme"}` | `400` invalid theme/scheme | **no** | no |
| 62 | `GET /api/settings/ai-tools` | none | `200 {"enabled":<bool>,"groups":{…}}` | 500 | yes (`getApiSettingsAiTools`) | settings |
| 63 | `PUT /api/settings/ai-tools` | `{enabled?, groups?}` | `200 {"enabled","groups"}` | `400` | **no** | no |

Notes: `enabled: null` keeps the stored flag (`??` merge); `groups` merges per known group and unknown group names are `400`. An appearance write invalidates the pre-paint theme bootstrap cache. There is no settings HTTP route for `window.geometry`: the shell reads and writes it through the backend's DB worker (P1.3).

## 15. Backup

Mounted at `/api/backup`. Every handler answers `503 {"error":"Backup is unavailable","code":"service_unavailable"}` when the data directory is empty (default test instance). None is in OpenAPI or the AI manifest; `restore` is destructive and must never become an AI tool.

| # | Method + path | Query / body | Headers | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|---|
| 64 | `GET /api/backup` | none | — | `200 {"backups":[{slot,filename,path,byteSize,modifiedAt}…],"settings":{"slots":{daily:{enabled,intervalHours,lastRunAt},…}},"due":[slots],"filenames":{daily,weekly,monthly},"prePreset":[{filename,path,byteSize,modifiedAt}…]}` | `503`, `500` | **no** | no |
| 65 | `GET /api/backup/inspect` | `file=<bare filename>` | — | `200` validation outcome: `{"ok":true,"candidate":{…}}` or `{"ok":false,"reason":<reason>}`; also `{"kind":"unavailable"}` / `{"kind":"path-outside-backups","filename"}` | `400 {"error":"A backup file is required","code":"invalid_request"}`, `503`, `500` | **no** | no |
| 66 | `PUT /api/backup/settings` | JSON ≤ 1 MiB `{slots:{daily\|weekly\|monthly:{enabled?,intervalHours?}}}` | — | `200` backup settings JSON (same shape as `settings` above) | `400` invalid settings/interval, `503`, `500` | **no** | no |
| 67 | `POST /api/backup/run` | JSON ≤ 1 MiB `{slot}` | — | `200 {"ok":true,"slot","byteSize"}` | `400 {"error":"Unknown backup period","code":"invalid_request"}`, `409 {"ok":false,"reason":"unavailable"\|"mid-migration-attachments"\|"insufficient-disk-space"\|"write-failed"}`, `503`, `500`, `415`/`413` | **no** | no |
| 68 | `POST /api/backup/restore` | JSON ≤ 1 MiB `{file, operationId?}` (`operationId` a UUID; generated when absent) | `x-rtwiki-shutdown-token` required | `202 {"ok":true,"operationId":"<uuid>","stage":"accepted","state":"starting"}` (the operation runs in the background; its outcome is read from row 69) | `503` first; then `403 {"ok":false,"error":"Invalid shutdown token","reason":{"kind":"invalid-shutdown-token","message":"Invalid shutdown token"}}`; `415`/`413`/`400 {"ok":false,"error":<msg>,"reason":{"kind":"invalid-request","message":<msg>}}` (media type, size cap, bad JSON, missing file, bad `operationId`); `409 {"ok":false,"reason":{kind:"restore-in-progress"\|"duplicate-operation",operationId}\|{kind:"admission-closed"}}` | **no** | no |
| 69 | `GET /api/backup/restore/status` | `operationId=<uuid>` (optional filter) | — | `200 {"operation":{operationId,stage,state,candidateFilename,preRestoreFilename,workerState,updatedAt}}`, or `200 {"operation":null}` when nothing is recorded | `404 {"error":"Unknown restore operation"}` for an explicit unknown id; `503`; `500` | **no** | no |

Notes:
- Preflight order on restore: data directory (`503`) → shutdown token (`403`) → JSON body (`415/413/400`) → filename (`400`) → optional `operationId` UUID (`400`).
- The restore runs on its own supervised task: a client disconnect does not cancel the swap, and success or a recovery state requests shutdown itself. Since P2.1 the POST only starts the operation (202 with its id); an invalid candidate, a failed swap or a recovery state is reported by the status route, whose state is `starting`/`running`/`succeeded`/`failed`/`outcome-unknown`. One restore runs at a time and a completed `operationId` is refused if repeated.
- `prePreset` is an additive field listing timetable snapshots accepted by inspect/restore by filename.
- `byteSize`/`modifiedAt` are `null` for a slot that has no file; every slot is always listed.

## 16. Shutdown

Mounted at `/api/shutdown`. Neither route is in OpenAPI or the AI manifest.

| # | Method + path | Headers | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|
| 70 | `POST /api/shutdown` | `x-rtwiki-shutdown-token` required; same-origin re-checked in the handler | `202 {"status":"shutting_down"}` (cancels the process shutdown signal; the shell lifecycle owns completion) | `403 {"error":"Forbidden","code":"forbidden"}` (origin), `403 {"error":"Invalid shutdown token","code":"forbidden"}`, `405 {"error":"Method not allowed","code":"method_not_allowed"}` for other methods on `/` | **no** | no |
| 71 | `GET /api/shutdown/token` | same-origin re-checked in the handler (it is a GET, so the origin middleware does not cover it) | `200 {"token":"<per-process uuid>"}` | `403 {"error":"Forbidden","code":"forbidden"}`; other methods → `404` | **no** | no |

Notes: the token is a per-process UUIDv4 (`core/state.rs`), required by this route and by backup restore. The handler-level same-origin check on the GET is load-bearing: without it any page could read the token.

## 17. Diagnostics

Mounted at `/api/client-errors` and `/api/client-debug-events`. Neither is in OpenAPI or the AI manifest. Both re-check same-origin in the handler, require a content type containing the exact lowercase `application/json`, enforce their own byte cap and rate limit, and always answer JSON.

| # | Method + path | Body | Success | Errors | OpenAPI | AI tool |
|---|---|---|---|---|---|---|
| 72 | `POST /api/client-errors` | JSON ≤ 8 KiB: `ClientErrorSchema` (event enum of 8, pageType enum defaulting to `unknown`, bounded optional strings, correlationId 4–64 `[A-Za-z0-9-]`, optional ISO datetime) | `200 {"ok":true,"id":<correlationId>}` (one scrubbed warn log line) | `403`; `400 {"error":"Expected application/json","code":"invalid_request"}`; `413 {"error":"Payload too large","code":"payload_too_large"}`; `429 {"error":"Too many reports","code":"rate_limited"}` (20/min); `400 {"error":"Invalid report","code":"invalid_request"}`; `400 {"error":"Invalid JSON","code":"invalid_request"}`; `405` for non-POST on `/` | **no** | no |
| 73 | `POST /api/client-debug-events` | JSON ≤ 32 KiB: strict `{session, events:[1..100]}` | `200 {"ok":true,"accepted":<n>}` (appends JSONL to `logs/rtwiki-debug.jsonl`) | `403`; `400` media type; `413`; `429 {"error":"Too many batches","code":"rate_limited"}` (120/min); `400 {"error":"Invalid batch","code":"invalid_request"}`; `405` | **no** | no |

## 18. Static fallback (frontend assets and SPA)

`fallback(any(serve_static))` serves everything the routers above did not match.

| Aspect | Behaviour |
|---|---|
| Paths starting `/api` or exactly `/health` | `404 {"error":"Not found","code":"not_found"}` (never a file) |
| Method restriction | None: any method reaches the handler; only HEAD suppresses the body. Existing files are served for any method, and the SPA fallback answers any method. (Deliberate Bun parity; not a 405.) |
| Malformed percent-encoding | `400 {"error":"Bad request","code":"invalid_request"}` |
| Path traversal (outside the frontend root, incl. `..foo` first segment) | `403 {"error":"Forbidden","code":"forbidden"}` |
| Existing file | `200` with content type from the extension map, `Content-Length`, streamed body from disk (HEAD: headers only), `Cache-Control: public, max-age=31536000, immutable` |
| Existing `.html` document | `200 text/html`, `Cache-Control: no-store`, per-request nonce meta injected, pre-paint theme bootstrap script/style injected from the (theme id, scheme, mtimes) cache |
| `/render-compiler-worker.js` | as a normal asset plus the worker CSP `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'` |
| Missing file whose path contains a `.` | `404 {"error":"Not found","code":"not_found"}` |
| Missing file without a `.` (SPA navigation) | `200 index.html` (same nonce/theme handling), or `404` if `index.html` is missing |
| `/` | `index.html` |

## 19. OpenAPI / AI-tools exposure summary

- **Documented (31 operations, 26 paths, all `ai-safe`):** pages 13 (`/api/pages` GET+POST, `/batch`, `/batch-delete`, `/batch-move`, `/batch-restore`, `/{id}` GET+PATCH+DELETE, `/{id}/convert`, `/{id}/move`, `/{id}/duplicate`, `/{id}/restore`); page attachments 1; diagrams 3; attachments 5; import 1; schedule GETs 4; settings GETs 4.
- **AI groups:** `pages` (17 tools — the 13 page CRUD/batch/convert/move/duplicate/restore operations plus the 3 diagram operations and the page-attachments list), `attachments` (5), `schedule` (4), `settings` (4), `import` (1) — 31 tools total when everything is enabled.
- **Deliberately untagged/undocumented (45 operations):** page tree (`GET /api/pages/tree`), trash list, backlinks, links, revisions list/restore, permanent page delete, recovery operations; attachment trash/view/soft-delete/restore/permanent; all import preview/confirm/discard/file-note-revision routes; all schedule writes and presets; all settings writes; all backup routes; both shutdown routes; both diagnostics routes.
- **Destructive/internal, must stay untagged:** `POST /api/backup/restore`, `POST /api/shutdown`, `DELETE /api/pages/{id}/permanent`, `DELETE /api/attachments/{id}/permanent`, `POST /api/schedule/presets/apply` with `mode:"replace"`, page/attachment soft-delete+restore and trash lists.

## 20. Gaps and notes for the DTO work

1. Response body schemas are absent from `/openapi.json` (utoipa entries carry descriptions only), so TypeScript DTO generation cannot come from OpenAPI alone; the internal/destructive DTOs above are invisible to it by design.
2. `POST /api/pages/{id}/restore` answers `500` for expired recovery data while sibling routes answer `410` (§8 note).
3. `/api/ai/tools` and `/api/shutdown/token` are themselves absent from the OpenAPI document; only feature operations are documented.
4. The restore operation protocol exists since P2.1: `POST /api/backup/restore` starts an operation (202 with `operationId`) and `GET /api/backup/restore/status` reports it from the restore journal, which is also what the shell's startup recovery dialog reads.

## Pre-existing embedded-Rust browser baseline (Phase 0, recorded 2026-12-20)

Command: `$env:PLAYWRIGHT_PORT='8188'; bun --bun x playwright test` (embedded Rust shell).

- Full suite: **933 passed / 32 failed** (1.6 h).
- Rerun of those 32: 16 passed (load/timing flakes) / 16 failed.
- Rerun of the 16: **16 failed again, same names** - deterministic on this tree.

Classification: pre-existing defects, not Phase 0 regressions. Phase 0 changed no UI code (comments/constants only in `src/web`), none of these specs changed, `git log -- src/web` shows the last frontend commits predate Phase 0, and earlier CI runs already showed browser failures against the Rust backend. To be re-checked after the Phase 3 editor/Shiki overhaul.

The 16 tracked failures: `block-movement` (resize ceiling), `code-note-languages` (JSON token spans), `diagram-template-bar-layout` (family colours, 2), `diagram-template-fidelity` (eventmodeling sizes), `diagram-templates` (bar dropdown, keyboard focus, chooser focus), `rich-note` (diagnostics id - see harness note), `sidebar-filter` (restore visibility), `stability-regressions` (Refresh Preview selection, workspace restore), `tree-dnd` (active page preserved, roots beyond window), `tree-foundation-spike` (keyboard navigation), `visual-blocks` (template picker starter source).

Harness note: the `rich-note` diagnostics case is not a Rust bug - `tests/browser/rich-note.pwspec.ts:367` reads `resolve('logs','rtwiki.log')` in the repo root, while `scripts/serve-browser-tests.ts` stages `RTWiki.exe` under `%TEMP%\rtwiki-playwright-rust` with its logs at `<stage>/logs` (only `data/` is junctioned, `:143,151`). Fix the spec's log path when that case is picked up.
