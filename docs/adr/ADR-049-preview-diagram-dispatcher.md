# ADR-049: Official Diagram Dispatcher for Render Note and Authored HTML Preview Hydration

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decision 2026-12-12; implemented on `feature/office-engine`) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner |
| **Supersedes** | Partially: [ADR-047](ADR-047-diagram-official-engines.md)'s documented hybrid preview limitation (its "Documented preview limitation (hybrid cost)" paragraph and the frame-runtime clauses of its Context/Decision 1, for the two host-side surfaces below only), and [ADR-042](ADR-042-render-note-diagram-hydration.md)'s hydration delivery (decision 3's static frame bundling and decision 2's Mermaid exclusion, for Render Notes). No accepted ADR is edited in place. |
| **Remains unchanged** | [ADR-041](ADR-041-sandboxed-diagram-hydration.md) and the inert preview path in full (inline `@p10node` frame runtime, sandbox, CSP meta, bootstrap, channel discipline); [ADR-047](ADR-047-diagram-official-engines.md)'s engine pins, worker/queue/cache/sanitizer decisions for host surfaces; [ADR-048](ADR-048-sandbox-own-code-trust-model.md)'s trust boundary (authored code is own code; outside code stays inert); the ADR-042 DOM-class contract itself (selectors, `data-rt-diagram-language` wrapper, bounded error text, observer scoping). |

## Context

Since ADR-048, Render Notes mount host-side in the main app and authored
HTML previews run as unsandboxed same-origin `srcdoc` iframes — but both
still hydrated diagrams through the lightweight `@p10node/plantuml` /
`@p10node/graphviz` packages: Render Notes via direct calls in
`render-diagram-hydrate.ts`, authored previews via the inline
`diagram-runtime-source.ts` script prepended by
`buildUnsandboxedAuthoredPreviewDocument`. The result was the divergence
ADR-047 recorded as its hybrid cost: diagram types that draw fully in the
editor (PlantUML Gantt, timing, …) showed an error text in Render Notes
and authored previews, and Mermaid fences never rendered in either
surface at all.

Both surfaces are now host-side (ADR-048), so the measured blockers that
keep the *inert* frame on the lightweight runtime do not apply to them:
there is no frame CSP to block WASM, no opaque origin, and no per-document
size cap that an inlined engine would blow (ADR-047 measured ~4.7 MB raw
for the official engines inlined, over the ~2 MB authored-preview stored
cap, and the frame CSPs block WASM in-frame regardless). The official
dispatcher (`renderDiagramSvg` in `blocks/diagram-render.ts`) is already
the one seam for every other host surface — Graphviz worker, PlantUML
official engine, Mermaid pipeline, SVG cache, sanitizer, bounded failure
shape — and its engines are lazy chunks that load only on first use, so
routing these two surfaces through it adds no initial-chunk cost.

## Decision

1. **Render Note hydration uses the official dispatcher.**
   `render-diagram-hydrate.ts` no longer calls `@p10node/*` directly. Each
   diagram `<pre>` is replaced with the same wrapper
   (`data-rt-diagram-language`, sanitized SVG, or bounded `Diagram error`
   text with `role="alert"`) and rendered via
   `renderDiagramSvg(language, source, { blockId, theme, blockType:
   'diagram', signal })`, where `blockId` is stable and unique per `<pre>`
   element (a WeakMap-assigned sequence id, so Mermaid's per-block element
   ids cannot collide) and `theme` is the workspace colour scheme threaded
   through `RenderMount` (`useComputedColorScheme`, the same source the
   diagram blocks use). The MutationObserver stays scoped to the mount
   container and disconnects on unmount; a theme change restarts it, and
   wrappers keep their source/language/blockId in a WeakMap (never in the
   DOM) so the new theme re-renders them in place. `pre.mermaid` blocks
   now render too — ADR-042's Mermaid exclusion was a frame-bundle
   constraint that no longer exists host-side.

2. **Authored HTML previews hydrate parent-side; no inline runtime.**
   `buildUnsandboxedAuthoredPreviewDocument` no longer inlines
   `DIAGRAM_RUNTIME_SOURCE`. After the authored iframe's `load` event, the
   parent queries the frame document for the same selectors
   (`pre.plantuml`, `pre.graphviz`, `pre.mermaid`,
   `pre > code.language-*`), renders each through the dispatcher, and
   replaces it with the same wrapper contract. A MutationObserver on the
   frame document hydrates blocks authored scripts add later; it
   disconnects on unmount, on switching to inert mode, and before each new
   load's hydration (navigation replaces the document). Parent DOM access
   is wrapped in `try/catch`: authored code may navigate the frame
   cross-origin, in which case hydration is skipped silently. Mermaid
   fences in authored previews now render (the host dispatcher has
   Mermaid); the inert path still excludes it.

3. **The inert File Note preview is unchanged, byte for byte.**
   `diagram-frame-runtime.ts` and its inline delivery through
   `preview-document.ts` (sandbox, CSP meta, bootstrap) stay exactly as
   shipped under ADR-041/ADR-047. The measured CSP/size blockers above are
   the reason: the official engines cannot run inside that frame, so
   outside code keeps the lightweight runtime and its documented fidelity
   limits. `pre.mermaid` stays an ordinary code block there.

4. **DOM contract unchanged.** Selectors, the `data-rt-diagram-language`
   wrapper, sanitized SVG insertion, bounded error text (generic title
   plus ≤300-char detail, `role="alert"`), unknown-block pass-through,
   and observer scoping/disconnect are identical on both migrated
   surfaces. Failures resolve through the dispatcher's shared result
   shape (`render_error`/`parse_error` with bounded detail,
   `empty_source`, `cancelled`); a cancelled render (superseded,
   disconnected, navigated away) writes nothing.

## Consequences

Easier: every PlantUML/Graphviz diagram type and Mermaid fences draw in
Render Notes and authored HTML previews exactly as they draw in the
editor — one dispatcher, one sanitizer, one cache, one failure contract
for all host surfaces. The ADR-047 hybrid divergence is closed for own
code; it remains only where it is forced, inside the inert frame.

Harder: authored-preview diagrams now render after the frame `load`
event (parent-side, async) instead of from an inlined script that
registered before authored scripts ran — authored code that synchronously
reads a rendered diagram during its own execution will not see one yet.
Render Note/authored hydration now depends on the lazy engine chunks
(worker spawn, PlantUML load) on first diagram use, bounded by the
dispatcher's timeouts and cache. The inert frame's lightweight-runtime
fidelity limits (no Gantt, no Mermaid) remain and must not be described
as applying to own-code surfaces any more.

## Risks

- **Authored scripts racing hydration:** a script that replaces or removes
  a `<pre>` after load is handled by the frame-document observer; a script
  that navigates the frame cross-origin ends hydration for that document
  (skipped silently, by design).
- **Theme-change churn:** re-rendering every wrapper on a colour-scheme
  flip costs one dispatcher render per diagram (cache-keyed by theme);
  bounded by the dispatcher's cache and queues.
- **Engine load failure** on a host surface now surfaces as the contained
  `Diagram error` wrapper, never a thrown exception into the workspace —
  the same containment the editor blocks have.

## Revisit Conditions

- The inert frame's CSP/size constraints change (owner-authorized frame
  CSP change plus a raised authored-preview cap), reopening the
  full-swap alternative for outside code (ADR-047's revisit condition).
- A pin bump for either official engine (full re-gate per ADR-047,
  including the frame specs).
- Authored-preview scripts are shown to depend on synchronous in-frame
  diagram rendering during their own execution.
- LAN binding is authorized (the loopback assumption behind ADR-046's
  no-CSP posture, which host-side rendering relies on, goes away).

## Cross-References

- [ADR-041](ADR-041-sandboxed-diagram-hydration.md) — sandboxed diagram hydration in HTML previews (inert delivery unchanged)
- [ADR-042](ADR-042-render-note-diagram-hydration.md) — Render Note diagram hydration (DOM contract unchanged; delivery superseded here)
- [ADR-047](ADR-047-diagram-official-engines.md) — official engines on host surfaces (hybrid preview limitation partially superseded here)
- [ADR-048](ADR-048-sandbox-own-code-trust-model.md) — own-code trust model (host mount / unsandboxed authored preview that made this move possible)
