# ADR-048: Sandbox — Own-Code Trust Model (Trilium-style)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-12; plan §10 of `diagram-option-b-plan.md`) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner |
| **Supersedes** | The sandbox/frame clauses listed under "Superseded clauses" below. No prior ADR is edited in place. |
| **Remains unchanged** | ADR-046 (main-app CSP removal); ADR-023 (signature-less bytes as forced downloads); ADR-024 (one ingest pipeline; paste/API sources rejected); the inert preview path's sandbox + CSP meta + bootstrap + channel discipline; diagram sanitization (ADR-012); the Render Note compiler choice (ADR-028 decision 1) and three-action `api` surface. |

## Context

RTWiki previously sandboxed **all** executable content: authored HTML previews ran in an opaque-origin iframe (inert `srcdoc`, or a transient `/api/html-preview` route document under a preview-only CSP), and Render Notes ran in an isolated frame with a versioned `postMessage` bridge, heartbeat watchdog and rate limits.

The owner decided (2026-12-12) to adopt the trust model Trilium uses for its own code notes: code the user authors inside the app is the user's own code and runs in the main app context with full API access. RTWiki is a local desktop app; it runs no third-party/plugin code today, so there is nothing outside to sandbox on the own-code row. One deliberate inversion of Trilium: own-code execution is **enabled by default**, with an explicit per-note switch to disable it (Trilium starts disabled behind `disabled:*` attributes).

The trust-boundary audit point from the plan is settled here explicitly: **authorship inside the app** is the line. Content that arrives from outside — an `.html` file opened as a File Note, or file-imported/package executable content — is outside code. File Note previews stay inert; imported HTML pages stay sandboxed until the user explicitly enables them (`jsEnabled: false` at import, then the editor toggle). HTML pasted into an authored page is not outside code under this boundary: once pasted in, it becomes part of that authored page and runs under that page's `jsEnabled` switch, like any other authored content in it.

## Decision

### Trust boundary

| Code kind | Posture |
|---|---|
| **Own code** — (a) HTML pages edited in the HTML editor, (b) Render Notes (JSX authored in-app) | **Unsandboxed, enabled by default.** Runs in the main app context (same-origin frame / host React tree) with app-origin privileges. Per-note disable switch available. |
| **Outside code** — File Note `.html` previews; file-imported/package executable content; signature-less file bytes | **Sandboxed inert.** File Note previews use `PreviewFrame execution="inert"` (sandbox + CSP meta + bootstrap) and stay inert. Imported HTML pages start `jsEnabled: false` and stay sandboxed until the user explicitly enables them in the editor. Signature-less bytes remain forced downloads (ADR-023). Paste/API import sources remain rejected (ADR-024). HTML pasted into an authored page is authored content of that page, not outside code: it runs under that page's `jsEnabled` switch. |
| Future outside/plugin code | Gets a strict Trilium-style sandbox (`sandbox="allow-scripts allow-downloads"`, opaque origin, MessageChannel bridge) if such a surface is ever added. No such surface exists today. |

### HTML authored preview

`PreviewFrame` gains an explicit `authored-unsandboxed` mode, used only by the HTML editor for authored pages while the page's `jsEnabled` flag is on:

- Same-origin `srcdoc` iframe **without** the `sandbox` attribute, built **without** a CSP meta and **without** the bridge bootstrap. Authored scripts/handlers execute naturally with app-origin privileges.
- The diagram-hydration runtime (ADR-041) is still inlined as a plain script so `pre.plantuml`/`pre.graphviz` blocks render; embedding elements, external stylesheets and `meta[http-equiv]` are still stripped by the authored builder.
- Readiness is the iframe `load` event, not a bridge ready message.
- The transient `/api/html-preview` route and its preview-only CSP are retired (deleted with their tests). The authored-HTML `postMessage` bridge (ADR-035) is retired as a mechanism: unsandboxed authored code reaches the same-origin API directly, which subsumes `readNote`/`listPages`/`showMessage`.
- The inert path is byte-identical in behaviour: `sandbox="allow-scripts"`, nonce-only CSP meta, bootstrap, per-preview channel checks. File Note HTML remains inert by construction.

### Render Note mount

The isolated frame is replaced by a main-app mount (`render-mount.tsx`):

- The compiler worker pipeline is kept unchanged (oxbox in a dedicated worker; `compiler-adapt.ts` output is unchanged).
- The adapted classic script executes host-side with the same semantics the frame runtime provided: `__rtwikiModules` (React module table), `__rtwikiRender.mountComponent(__rtwikiDefault)` / `runScript()`, and `api` as a free global. Execution is a host `Function` invocation of the adapted script — equivalent for module-style notes; top-level `var`/`function` declarations no longer become `window` properties (script-mode notes relying on globals/inline handlers may differ).
- Component-mode notes mount into a div in the host React tree and receive the same `api` prop (`readCurrentNote` / `createNote` / `showMessage`), implemented directly by the workspace host handlers — no `postMessage`, no channel, no heartbeat watchdog (a main-thread infinite loop cannot be terminated from the host; see Risks).
- Diagram hydration (ADR-042 DOM-class contract) is ported host-side (`render-diagram-hydrate.ts`): `pre.plantuml`/`pre.graphviz` blocks are replaced with sanitized SVG via the same standalone renderers; `pre.mermaid` stays untouched.
- Retired and deleted: `render-document.ts` (frame document + CSP), `frame-runtime.ts` (bridge runtime), `render-messages.ts` (bridge schemas), `vite.render-frame.config.ts`, the frame-runtime step of the web build (the compiler-worker build remains as `scripts/build-render-compiler-worker.ts`), and the `RENDER_FRAME_RUNTIME_PATH` CORS middleware in `app.ts`.

### Enabled by default + disable switches

- HTML pages: `jsEnabled` is the disable switch. New pages default `true` (flipped in `createEmptyHtmlContent`); stored values are never rewritten. Off → the existing inert sandboxed preview (no second path invented).
- Render Notes: the content schema's existing `enabled` field is the disable switch. New notes default `true` (flipped in `createEmptyRenderContent`); stored values are never rewritten. **No migration was needed** — the field already existed per-note in `pages.content`, so no new column (and no migration 018) was introduced. Off → the existing disabled placeholder with an enable action.
- Both switches are surfaced through the shared active-content badge and the editors' existing toggles (`UI_TEXT`).

### Retained protections

- Inert/outside path unchanged (above): sandbox, CSP meta, normalization stripping, channel discipline.
- Output sanitizers for outside content: DOMPurify (Markdown path), `sanitizeDiagramSvg` (all diagram output, including Render Note hydration).
- Server-side cross-origin defences unchanged: Host allowlist, `isSameOrigin` on state-changing methods, JSON media-type check (AGENTS.md §9).
- Per-route CSPs that remain: document downloads, the compiler worker (`wasm-unsafe-eval` narrow grant).
- Render `api` bounds retained: title/message validation, payload byte cap, and the workspace's user confirmation before `createNote`.

### Superseded clauses (precise)

- **ADR-007** — superseded: Decision item 3 (per-page sandboxed JavaScript, off by default) as it applies to in-app authored HTML/JSX; the Sandbox Requirements bullets requiring `sandbox="allow-scripts"` without `allow-same-origin`, the strict CSP literal, no network egress, and no parent DOM/storage/cookies/DB/FS access **for authored content**; "Active content (scripts) is off by default"; the Alternatives row rejecting main-app-context custom JS (rejected only for outside code now); the Risks mitigations premised on sandbox + off-by-default for authored code. **Remains:** trust levels 1–2 (bundled design system; per-page scoped CSS), trusted-global customization deferred and not part of the MVP, the visual-indicator requirement (the active-content badge), and the built-state note that `.rtwiki.zip`/localhost delivery routes remain unimplemented.
- **ADR-028** — superseded: Decision 2 (isolated iframe, never mount into the host React tree, single-IIFE frame runtime); Decision 3 (frame CSP meta); Decision 4's bridge mechanics (per-build channel, source/schema checks, rate limit, timeouts, frame-removal revocation); Decision 5's clauses "disabled by default" and the heartbeat watchdog/destruction path. **Remains:** Decision 1 (oxbox compiler; a transformation, not a safety boundary — now explicitly not a boundary at all for own code), the three-action `api` surface and its host implementations, bounded payloads, and ADR-031/033/034 (direct source, language selection, preview-first workspace).
- **ADR-032** — superseded: Decision 1's clause that new HTML pages start with `jsEnabled: false` (new pages now start `true`; imported pages still start `false`); Decision 3's "off by default" clause; Decision 4 (transient `/api/html-preview` transport, preview-only CSP, in-memory storage shim, and the HTTP/WebSocket/embedding/forms/top-navigation blocks for enabled previews); Decision 5 (message discipline in both modes — now inert mode only); the Risks rows for transient-URL abuse and preview-destabilisation mitigations. **Remains:** one canonical document, editor beside preview, the per-page `jsEnabled` flag and badge, File Note HTML inert by construction, and the inert `srcdoc` build.
- **ADR-035** — superseded as a mechanism: Decisions 2–6 (bridge operation set as a `postMessage` contract, parent-only data source, validation discipline, bridge-only-when-enabled installation, sandbox unchanged). Decision 1's accepted-risk statement — authored HTML is trusted like a local script — is affirmed and generalized: authored HTML now *is* local script. **Remains:** the owner sign-off accepting the exfiltration risk.
- **ADR-041 / ADR-042** — superseded only in delivery: ADR-041's bootstrap-inlined frame delivery for authored previews (the runtime is now inlined without the bootstrap in the unsandboxed document; inert delivery unchanged) and ADR-042's frame-runtime bundling (hydration is host-side now). Their DOM-class contracts, sanitizer requirements and Mermaid exclusions remain.

## Alternatives Considered

| Alternative | Reason for Rejection |
|------------|---------------------|
| Keep sandboxing authored code (status quo) | Owner decision: own-code notes are the user's own code in a local desktop app; the sandbox bought isolation the owner does not want at the cost of a bridge, a transient route and frame lifecycle complexity. |
| Treat all local content as own code (including imported `.html` files) | Rejected at the trust-boundary audit: file-imported/package executable content did not originate in-app. File Note previews stay inert; imported HTML pages start disabled and stay sandboxed until the user explicitly enables them. (HTML pasted into an authored page is different: it becomes part of that authored page and runs under its `jsEnabled` switch.) |
| Disabled-by-default own code (Trilium's exact default) | Owner decision inverted the default: enabled by default, per-note disable switch. |
| New `pages` column + migration for the Render Note switch | Unnecessary: the v2 content schema already carries per-note `enabled`. Flipping the factory default suffices; stored values are untouched. |

## Consequences

**Positive:**

- Authored HTML and JSX behave like real app code: no bridge round-trips, no transient preview route, no frame lifecycle/watchdog machinery, no duplicated React runtime bundle.
- One execution model to reason about for own code; the inert path remains the single sandbox surface, for outside code only.

**Negative:**

- Own-code XSS is full app privilege by design: an authored page/note can read and modify anything the same-origin API and parent DOM expose, including other notes and storage.
- A runaway own-code loop blocks the tab; there is no host-side termination (the retired frame watchdog cannot exist in the main app). The disable switch is the revocation path.
- Script-mode Render Notes manipulate the host document directly (their legacy semantics), not a frame body.

**Neutral:**

- The compiler worker, its narrow CSP, and the adapted-script contract (`__rtwikiModules` / `__rtwikiRender` / `api`) are unchanged; only who provides those globals moved.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| Malicious or compromised own-code note exfiltrates/modifies the wiki | Medium (accepted) | Owner decision recorded here and in ADR-035's sign-off; per-note disable switch; outside code never gets this posture. |
| Runaway loop freezes the app tab | Medium | Accepted: no watchdog is possible host-side. Disable the note (switch off / navigate away in a fresh tab) to recover. |
| User-code timers/listeners survive disable/unmount | Medium | Accepted: timers/listeners registered by user code are not cleaned up on disable/unmount (the retired frame destroyed them with the frame). The disable switch prevents future execution but cannot retract already-running timers — recovery is reload/navigation. |
| Outside content reaches the host unsanitized (the CVE-2026-39311 lesson, ADR-046) | Low | With no main-app CSP, containment for outside content rests entirely on output sanitization — DOMPurify (Markdown), `sanitizeDiagramSvg`, and the inert frame for File Note HTML. These are retained and must not be weakened. |
| Imported HTML page later enabled by the user runs unsandboxed | Low | Explicit user toggle in the editor; imported pages start `jsEnabled: false`. The toggle is the consent. |

## Revisit Conditions

- A plugin/outside-code execution surface is added (it gets the strict Trilium-style sandbox then, per the trust-boundary table).
- The note-package import route is built (package-supplied code is outside code → inert sandbox, never the authored-unsandboxed mode).
- A shipped incident shows own-code execution causing data loss the owner wants fenced (would need a new ADR and security review).

## Cross-References

- [ADR-007](ADR-007-sandboxed-custom-content.md) — sandboxed custom content (sandbox clauses superseded above)
- [ADR-028](ADR-028-render-note-isolated-runtime.md) — Render Note isolated runtime (frame clauses superseded above)
- [ADR-032](ADR-032-html-note-single-document.md) — HTML Note single document (transport/default clauses superseded above)
- [ADR-035](ADR-035-authored-html-bridge.md) — authored-HTML bridge (mechanism superseded; risk acceptance affirmed)
- [ADR-041](ADR-041-sandboxed-diagram-hydration.md) / [ADR-042](ADR-042-render-note-diagram-hydration.md) — diagram hydration contracts (delivery superseded; contracts remain)
- [ADR-046](ADR-046-main-app-csp-removal.md) — main-app CSP removal (unchanged; CVE-2026-39311 lesson)
- [SECURITY.md](../SECURITY.md) — sandbox sections updated to this model
