# ADR-032: HTML Note — One Complete Document, Editor Beside Its Preview

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorised via the single-document HTML editor task, 2026-12-07) |
| **Date** | 2026-12-07 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the HTML Note authoring surface and script-delivery mechanism of [ADR-007](ADR-007-sandboxed-custom-content.md): the separate HTML/CSS/JavaScript panes and the in-`srcdoc` nonce'd-JS-pane execution model. ADR-007's sandbox requirements (opaque origin, no network, off by default, visual indicator) remain in force. |
| **Remains unchanged** | The app-wide Content-Security-Policy (`APP_CONTENT_SECURITY_POLICY`), `sandbox="allow-scripts"` without `allow-same-origin`, disabled-by-default scripts, the active-content indicator, and File Note HTML remaining non-executing. |

## Context

The HTML Note workspace was a four-mode switcher (Preview / HTML / CSS / JS) over a three-field document (`{version, html, css, javascript, jsEnabled}`). Only one pane — editor or preview — was visible at a time, the JavaScript gate lived only in the JS pane, and `sourceField` view state had to be threaded through the app shell, the workspace session, and the status bar. Measured defects in that surface (dense disabled toolbar, off-screen controls at narrow widths, inverted status crumb) are recorded in [PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md](../PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md) §4.3.

Two further constraints shaped the replacement:

1. **Literal execution is impossible over `srcdoc`.** A srcdoc frame inherits the parent CSP (`script-src 'self' 'nonce-…'`), and multiple CSPs intersect — a child `<meta>` policy can only tighten. Authored `<script>` tags and inline `on*` handlers therefore cannot run in a srcdoc frame without weakening the app-wide policy, which remains forbidden.
2. **There is no stored data to migrate.** RTWiki is pre-release; the owner explicitly chose a clean break over legacy v1/v2 read support.

## Decision

1. **One canonical document.** An HTML Note stores `{version: 3, html, jsEnabled}` in `pages.content`. `html` is one complete HTML document (inline `<style>`/`<script>` live inside it), capped once at 2 MiB UTF-8 in the shared schema. v1/v2 shapes are rejected — there is no normalization, merge, or migration path. New and imported HTML pages start as a complete starter document / the verbatim import with `jsEnabled: false`.
2. **Editor and preview, always together.** The workspace is one CodeMirror HTML editor beside its live sandboxed preview (side by side on wide windows, stacked when narrow), inside the shared `DocumentToolbar` shell. The Preview/HTML/CSS/JS switcher, `return-to-preview`, the status-bar subfile crumb, and all `sourceField` session state are removed. The preview rebuilds after the existing centralized debounce. Pages open in preview-only view; a single Edit/Preview toggle button in the toolbar's trailing slot reveals the editor beside the preview. The editor pane is hidden by CSS class only (same outer container), so toggling never remounts the preview iframe and preserves CodeMirror undo history and caret; switching to preview while fullscreen first exits fullscreen.
3. **`jsEnabled` stays a per-page flag, off by default.** The JavaScript switch and active-content badge are always visible in the toolbar's trailing slot. When false, no authored script or inline handler executes. File Note HTML is inert by construction (`execution="inert"`), independent of any stored flag.
4. **Execution transport.** Inert previews keep the existing srcdoc build (scripts/handlers stripped, nonce-only CSP). Enabled previews are built as one complete document (authored scripts/handlers preserved; embedding elements and CSP/refresh metas still removed; RTWiki bootstrap prepended), POSTed to the transient `/api/html-preview` route, and loaded by the iframe from the stored copy. That response carries a preview-only CSP (inline scripts/handlers, **HTTPS resources and HTTPS API requests allowed by owner decision 2026-12-07**, `sandbox allow-scripts`, no `unsafe-eval`, no `allow-same-origin`) through the existing `DOCUMENT_CSP_KEY` override mechanism. The app-wide CSP is unchanged. Stored previews are in-memory only, bounded (16 entries, 60 s TTL), never persisted or logged. The bootstrap also provides an in-memory `localStorage`/`sessionStorage` layer so ordinary pages do not crash on the opaque origin; it resets on every preview reload and never touches host storage. HTTP, WebSocket, embedding, forms and top-level navigation remain blocked.
5. **Message discipline is unchanged.** Preview bootstrap messages still require own-frame source, strict schema, and the exact current channel ID in both modes; stale channels from a previous mode/session are rejected.

## Alternatives Considered

| Alternative | Reason for Rejection |
|------------|---------------------|
| Raw HTML string with no `jsEnabled` flag | The owner requires the per-page switch to persist; there is no separate column to hold it. |
| Loosen the app CSP (`'unsafe-inline'` in `script-src`) | Weakens the policy for the whole application to serve one frame; pinned against by `tests/security-headers.test.ts`. |
| Transform `on*` attributes into nonce'd listeners in srcdoc | Approximates rather than executes inline handlers; diverges on the inline scope chain, `return false` semantics, and dynamically added elements. |
| Keep v1/v2 legacy reads with an in-memory merge | Unneeded complexity for a pre-release app with no stored data (owner decision). |

## Consequences

**Positive:** one document to reason about end-to-end (storage, search, plain text, conversion, import all read the same `html` string); no view-switch state to keep consistent; authored pages behave like real documents (script order, `DOMContentLoaded`/`load`, inline handlers) inside the same opaque sandbox as before.

**Negative:** enabled previews make one extra local POST per debounced rebuild, and the transient route is a small new server surface (bounded, guarded, and covered by route tests). External scripts/styles/images and network access remain blocked in preview by design.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| Transient preview URL abuse | Low | Unguessable UUIDs, 60 s TTL, 16-entry cap, POST behind Host + same-origin guards, GET refuses cross-site fetch metadata, `no-store`, preview-only CSP, opaque sandbox. |
| Authored script destabilises the preview | Medium | Opaque-origin iframe isolation — worst case is a dead preview frame, never the editor or app DOM; status reporting and retry cover failures. |
| Old v1/v2 rows in a development database | Low (pre-release) | They fail validation loudly and show the preserved-content load error; they are never silently rewritten or deleted. |
| CSP blocks legitimate authored resources | Medium | Documented limitation: inline styles/data-URL images work; external/network resources do not, by design. |

## Revisit Conditions

- A shipped database contains legacy v1/v2 HTML rows that must load (would need an explicit migration).
- Authored pages must load external/network resources in preview (would need a new security review).
- A future Chromium change makes a stateless transport (blob/data URL) honor a per-document policy without inheritance, replacing the transient route.
