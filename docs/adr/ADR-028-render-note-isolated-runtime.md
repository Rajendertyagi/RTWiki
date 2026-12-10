# ADR-028: Render Note — Isolated Runtime, Compiler and Bridge

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorised via the Phase 10 implementation task) |
| **Date** | 2026-11-28 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the changed scope of [ADR-007](ADR-007-sandboxed-custom-content.md): the sandbox design, bridge permissions, defaults, CSP and authoring-surface statements as they apply to **user-authored JSX/React Render Notes**. In particular ADR-007's CSP literal `script-src 'self'` and its authoring-surface sentence naming only the note-package and localhost API are superseded for this new page type. |
| **Remains unchanged** | ADR-007's three trust levels, the rule that custom JS runs only in an opaque-origin iframe with `sandbox="allow-scripts"` and never `allow-same-origin`, no network egress, no parent DOM/storage/cookies/DB/FS access, active content off by default with a visible indicator, the rejection of trusted-global customization, and its built-state note that the `.rtwiki.zip`/localhost delivery routes remain unimplemented. ADR-006, ADR-024 and ADR-026 are unchanged. ADR-007 is not edited in place. |

## Context

Render Note is a page type whose content references a linked Code Note (the source record) by a stable id. JSX must be compiled and then executed, but a compiler is a transformation, not a safety boundary. Phase 0 proved (`iframe-proof/RESULT.md`) that an isolated frame with a strict in-`srcdoc` CSP and a narrow versioned bridge blocks parent-DOM access (`SecurityError`), network (`TypeError` under `connect-src 'none'`) and popups, and rejects spoofed messages. The compiler proof (`compiler-proof/RESULT.md`) showed `oxbox@0.1.0` produces correct React 19 automatic-runtime ESM with structured errors and source maps; `sucrase` is a viable fallback but throws on malformed source and emits CJS unless configured.

## Decision

1. Compile JSX with `oxbox@0.1.0` (exact pin), `sucrase@3.35.1` as the documented fallback. `init()` is required before the sync APIs in the browser and is awaited once before every transform. The WASM is embedded in the single ESM chunk — no separate asset, no CDN. The compiler is not a sandbox.
2. Run the generated code **inside an isolated iframe** with `sandbox="allow-scripts"` and never `allow-same-origin`. Do not mount user components into the host React tree. React, `react-dom/client`, `react/jsx-runtime` and `react/jsx-dev-runtime` are bundled into a single local IIFE (`public/render-frame-runtime.js`, built by `scripts/build-render-frame.ts`) and loaded into the frame with a nonce'd `<script src>`. The compiled ESM is adapted to a classic script that reads those modules from a local table; no module fetch or `unsafe-eval` is needed.
3. Deliver a strict CSP as a `<meta http-equiv>` inside `srcdoc`, following `preview-document.ts`: `default-src 'none'; script-src 'nonce-<random>'; script-src-attr 'none'; style-src 'unsafe-inline'; connect-src 'none'; img-src 'none'; font-src 'none'; media-src 'none'; object-src 'none'; frame-src 'none'; worker-src 'none'; base-uri 'none'; form-action 'none'`. Do not weaken the app-wide CSP; no `unsafe-eval`/`wasm-unsafe-eval`.
4. Use a versioned `postMessage` bridge: per-build 16-byte random channel, strict `event.source === iframe.contentWindow` check in the host (the frame's origin is `"null"`, so `event.origin` cannot authenticate), message-type allowlist, bounded payloads, a request rate limit and timeouts. Start with **no cross-note reads**; page creation is a separate, user-confirmed, allowlisted operation. The only actions exposed are `readCurrentNote`, `createNote` and `showMessage`. No app token, database, filesystem or arbitrary request function crosses the bridge. Disabling the note removes the frame, which revokes bridge permission.
5. Imported and new Render Notes are disabled by default; enabling is explicit and visibly marked by the shared active-content badge. Provide a watchdog and destruction path for navigation, unmount, timeout and runaway execution: the host destroys the frame if it never reports ready or misses a heartbeat. An iframe is not a hard CPU/memory sandbox. Reuse the HTML editor's manual Refresh pattern; print is deferred.

## Consequences

Easier: user components can render without host-origin risk; one narrow bridge replaces ad-hoc access; editing the linked Code Note refreshes every Render Note that references it. Harder: packaging React and the compiler inside the frame, lifecycle/termination handling, and honest residual-risk documentation.

## Risks

Infinite loops and memory exhaustion are not hard-sandboxed; the watchdog terminates an unresponsive frame but cannot reclaim memory already consumed. WebView2 behaviour and compiled-app packaging are unverified until a compiled-app run. If isolation cannot be achieved, defer the feature without weakening existing security.

## Revisit conditions

A requirement for cross-note reads, a different compiler, or a finding that the frame cannot be safely terminated in the compiled app.
