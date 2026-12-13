# ADR-046: Main-App CSP Removal

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-12) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner |
| **Supersedes** | Only [ADR-038](ADR-038-office-engine-file-note-viewer.md) decision 2's CSP record (the `img-src 'self' data: blob:` widening and its "no other directive changes" clause) and the "no CSP change" clauses of [ADR-041](ADR-041-sandboxed-diagram-hydration.md) and [ADR-042](ADR-042-render-note-diagram-hydration.md), **for the main app only**. ADR-038's viewer choice and every other clause stand; ADR-041/042's frame records stand in full. No accepted ADR is edited in place. |
| **Remains unchanged** | Frame CSPs and sandbox attributes (`preview-document.ts`, `render-document.ts`, the authored-preview route CSP), the per-response `DOCUMENT_CSP_KEY` policies (document downloads/views, authored HTML preview, `RENDER_COMPILER_WORKER_CSP`), and every retained header and cross-origin guard listed in the Decision. The later sandbox phase (§10 of the diagram Option B plan) owns the frame changes. |

## Context

RTWiki sent an app-wide `Content-Security-Policy` on every main-app response
(`script-src 'self' 'nonce-…'`, `style-src 'self' 'unsafe-inline'`,
`img-src 'self' data: blob:`, `object-src 'none'`, `frame-ancestors 'none'`,
via Hono's `secureHeaders`). The owner decided on 2026-12-12 to remove it,
following the Trilium model verified in Trilium source the same day: Trilium's
server runs `helmet({ contentSecurityPolicy: false, … })` — CSP off globally,
other helmet headers retained — and its only strict CSP lives inside plugin
frames. Codeg independently arrived at the same posture (Tauri `"csp": null`,
no CSP headers). RTWiki is a local, single-user desktop app bound to
loopback; the owner recorded that the sandbox/CSP posture is a decision to
record, not a native requirement, and that RTWiki runs no outside code today.

Removing the main-app CSP also unblocks the diagram Option B plan: its
Graphviz worker (WASM) and TeaVM PlantUML engine need no CSP permission once
the header is gone, so no directive-by-directive widening is required.

## Decision

1. **No main-app `Content-Security-Policy` header.** The `contentSecurityPolicy`
   option is no longer passed to Hono's `secureHeaders` in `src/server/app.ts`
   (Hono adds the header only when the option is given; this version's types
   take no `false`, so omission is the off switch — the equivalent of
   Trilium's `contentSecurityPolicy: false`). `APP_CONTENT_SECURITY_POLICY`
   is retired.
2. **Retained, unchanged:** `X-Frame-Options: DENY`, `Referrer-Policy:
   no-referrer`, `Permissions-Policy` (`geolocation=()`, `microphone=()`,
   `camera=()`), `X-Content-Type-Options: nosniff` (secureHeaders defaults
   plus overrides), the `/api/*` `Cache-Control: no-store` gap-filler, the
   `Host` allowlist, `isSameOrigin` on state-changing methods, and the JSON
   media-type guard. None of these is a CSP and none depends on one.
3. **Per-route CSPs unchanged.** Responses that need a policy still send one
   through the `DOCUMENT_CSP_KEY` override: document downloads/views
   (`default-src 'none'; sandbox`), the authored HTML preview route, and
   `RENDER_COMPILER_WORKER_CSP` on the Render Note compiler worker response.
4. **Frame CSPs unchanged pending the sandbox phase.** The HTML preview and
   Render Note frames keep their nonce-only CSP metas and sandbox attributes.
   The per-request nonce is therefore still generated (an explicit middleware
   in `createApp` calls Hono's `NONCE` generator) and still injected into the
   served document as the `rtwiki-preview-nonce` meta tag — it is simply no
   longer paired with a main-app CSP header. The sandbox phase retires the
   nonce together with the frames.
5. **Tests pin the absence.** `tests/security-headers.test.ts` asserts no
   `Content-Security-Policy` header on health, API, and error responses and
   asserts the retained headers; `tests/nonce.test.ts` asserts the meta nonce
   still arrives fresh per request with no CSP header.

## Consequences

- WASM compilation and `eval`-adjacent engine code in the main app (the
  Option B Graphviz worker, TeaVM PlantUML) need no CSP grant; the narrow
  worker-CSP precedent remains available for the compiler worker only.
- The Mermaid `style-src 'unsafe-inline'` dependency and the office-engine
  `img-src blob:` widening no longer need pinning — there is no policy left
  for them to break against. Their tests were removed with the header.
- `Cache-Control: no-store` on the SPA document is retained; its remaining
  job is keeping a stored body from being paired with a later response's
  preview nonce.

## Risks

- **XSS containment now rests entirely on output sanitization** on host
  surfaces: `sanitizeDiagramSvg` for diagrams, DOMPurify on the Markdown
  render path, BlockNote's own handling, and the frame CSPs/sandbox for
  previews. There is no browser-side backstop in the main document. This is
  the recorded cost of the Trilium posture: Trilium's CVE-2026-39311 (SVG XSS
  chained to RCE) was possible because the disabled CSP removed the
  browser-side defence; it was fixed by sanitizing SVG serving while the CSP
  stayed off. The owner accepts this posture for a local desktop app
  (2026-12-12).
- A future feature that renders less-trusted content in the host DOM inherits
  this exposure by default; it must bring its own sanitization or its own
  per-route/frame CSP.

## Revisit Conditions

- LAN binding is authorized (the loopback assumption behind this decision
  goes away; see ADR-001).
- An outside-code or plugin surface is added — it gets a strict frame CSP and
  sandbox at that point (Trilium plugin-frame pattern), and this ADR's
  main-app posture is re-examined alongside it.
- The sandbox phase (§10) lands and retires the frames, the nonce, and the
  frame CSPs together.
- An XSS incident is traced to the missing main-app CSP.
