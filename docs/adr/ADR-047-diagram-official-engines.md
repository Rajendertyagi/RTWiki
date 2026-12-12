# ADR-047: Official Graphviz and PlantUML Engines on Host Surfaces

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner decisions 2026-12-12; implemented in Option B Phases 1–2, closeout Phases 3–5) |
| **Date** | 2026-12-12 |
| **Deciders** | Project Owner |
| **Supersedes** | Only [ADR-039](ADR-039-diagram-renderer-languages.md)'s renderer-choice clauses (decision 1, and the renderer references in decisions 3 and 6) **for host surfaces only**: the Rich diagram block, Diagram page, Markdown fences, and File Note diagram sources. No accepted ADR is edited in place. |
| **Remains unchanged** | ADR-039 decisions 2, 4 and 5 (the `language` prop, the shared failure-result shape, and the office-engine bump record); [ADR-041](ADR-041-sandboxed-diagram-hydration.md) and [ADR-042](ADR-042-render-note-diagram-hydration.md) frame records (their main-app no-CSP-change clauses were already superseded by ADR-046) — the HTML-preview and Render Note frame runtimes keep their `@p10node/plantuml` / `@p10node/graphviz` copies exactly as shipped; the Mermaid pipeline (below). [ADR-038](ADR-038-office-engine-file-note-viewer.md) decision 2's CSP record was already superseded by [ADR-046](ADR-046-main-app-csp-removal.md); this ADR cross-references that and does not re-supersede it. |

## Context

ADR-039 adopted the lightweight `@p10node/plantuml` and `@p10node/graphviz`
standalone renderers for PlantUML and Graphviz DOT. They are approximate:
PlantUML Gantt diagrams fail with "not supported yet", Graphviz record ports
are ignored, and several diagram types do not draw as the reference tools
draw them. The owner decided on 2026-12-12 to replace the host-surface
renderers with the official engines — Graphviz 16.1.3 via `@viz-js/viz` and
PlantUML via `@plantuml/core` — so every PlantUML and Graphviz diagram type
draws as the reference tools draw it, while keeping Mermaid exactly as-is
and keeping the frame runtimes on the lightweight renderers (hybrid).

The hybrid boundary is measured, not aesthetic: inlining the official
engines into the frame runtimes would add ~4.7 MB raw to every preview
document (over the ~2 MB authored-preview stored cap, the same reason
Mermaid was excluded in ADR-041), and the frame CSPs block WASM in-frame
regardless. Phase 3 verified the boundary after Phases 1–2: the diff from
`b03d826` to the Phase 2 commit over the frame paths (`src/web/features/html`,
`src/web/features/render-note`, both frame Vite configs, both frame build
scripts) is exactly one generated line in `diagram-runtime-source.ts` — the
sanitizer `root.style` guard recorded in decision 9 — and the unchanged
frame specs (`html-preview.pwspec.ts`, `render-note-diagram.pwspec.ts`)
pass (28 passed, 2026-12-12).

## Decision

1. **Exact pins, host surfaces only.** `@viz-js/viz@3.32.0` (Graphviz
   16.1.3 via Emscripten/WASM) and `@plantuml/core@1.2026.10` (official
   PlantUML compiled to JS with TeaVM; MIT for versions ≥ 1.2026.6 — earlier
   versions were GPL-3.0, so the pin is load-bearing), both exact-pinned
   with zero runtime dependencies. `@p10node/plantuml` and
   `@p10node/graphviz` stay pinned for the frame runtimes. All host output
   still passes `sanitizeDiagramSvg` before reaching the document, through
   the one dispatcher seam (`blocks/diagram-render.ts`), and failures still
   resolve to the shared bounded result shape (`render_error` with ≤300-char
   detail, `cancelled`, `empty_source`) — never thrown into the editor.

2. **Graphviz runs in a dedicated worker with timeout/terminate.** Dense
   DOT layout is synchronous CPU work that explodes superlinearly
   (spike-measured: a 50-node complete graph took ~58 s), so it must never
   block the editor main thread, and only a worker can be terminated. The
   worker (`graphviz-worker.ts`) holds the lazy viz instance and answers
   request-id-correlated `{id, source}` → `{id, svg}` / `{id, errors}`;
   `render(source, {format: 'svg_inline', engine: 'dot'})` is called
   directly (never `renderString`, which throws and discards the structured
   `errors[]`). The host adapter owns: a 10 s timeout → terminate + respawn
   + `render_error`; a depth-1 latest-wins queue (a superseded queued
   request settles `cancelled`, never silently dropped); in-flight dedup by
   cache key; stale-reply discard; worker `onerror` → respawn +
   `render_error` for the in-flight caller. Sanitization stays the host
   dispatcher's job.

3. **`layout=` is honored natively; no source parsing.** `engine` stays
   `'dot'`. A `layout=<engine>` graph attribute inside the DOT source is
   honored by Graphviz core itself (spike-verified: `layout=neato` output
   identical to `engine: 'neato'`; an unknown layout fails cleanly and
   surfaces as `render_error` carrying the `Layout type: "bogus" not
   recognized` message).

4. **PlantUML: serialized queue, 15 s watchdog, Viz hand-over.** The TeaVM
   engine is single-slot (a call made while another runs steals its module
   state and one callback never fires), so the adapter serializes renders
   through a queue chained on the underlying engine promise. The
   `@viz-js/viz` **module namespace** (not an instantiated Viz) is assigned
   as `globalThis.PLANTUML_VIZ` (and `globalThis.Viz`) before first render;
   the engine calls `.instance()` itself and keeps its own instance — so
   two WASM instances exist in total (the Phase 1 worker's, and the
   engine-created main-thread one for PlantUML layout), with viz code
   duplicated across the worker/main Vite chunks (measured in decision 10).
   Abort is checked before the engine is called (a queued render whose
   caller aborted settles `cancelled` without touching the engine) and
   raced during flight. The 15 s watchdog settles the caller as
   `render_error` ("PlantUML render timed out.") and marks the engine
   suspect, but the queue does **not** start a concurrent render: the next
   run waits for the stale render to settle, because JS module caching
   means forgetting the singleton does not unload a hung engine.
   **Residual limitation, recorded:** a hung PlantUML engine blocks the
   queue until the stale render settles; a fresh instance is obtained only
   on actual engine crash (upstream semantics) and on failed load (the
   singleton is forgotten, so the block's Retry re-attempts). Theme mapping:
   RTWiki `'dark'` → `{dark: true}`; every other theme → `{dark: false}`.

5. **PlantUML support files load offline; stdlib/local includes unsupported.**
   `PLANTUML_STDLIB_LOADER` is registered before first render and
   dynamic-imports the package's own `themes.js` / `emoji.js` /
   `openiconic.js` (lazy, first-need only, no network, no relative-URL
   fetching). Stdlib `!include <C4/…>` bundles (not shipped in the npm
   package) and local-file `!include` (no file loader registered) fail
   in-diagram and surface as RTWiki error text per decision 7.

6. **Auto-wrap missing markers.** If the trimmed source does not start with
   `@start`, it is wrapped in `@startuml` / `@enduml` before rendering
   (bare snippets pasted from notes/AI chats otherwise fail "Diagram not
   supported"). `@startgantt` / `@startmindmap` / … already start with
   `@start` and pass through untouched.

7. **Error-text contract for PlantUML (no pass-through).** Official error
   SVGs arrive via the success callback and are converted to RTWiki
   `render_error` text with bounded detail, detected by the Phase 0
   markers: kind-1 source-echo pictures (`$version$` placeholders,
   `cannot include …`, `Syntax Error?`) and kind-2 unsupported-directive
   pictures (`Diagram not supported by this release`). Detected error
   pictures are never cached and never inserted. **Kind-3 limitation,
   recorded:** recoverable syntax errors produce a marker-less,
   valid-looking SVG (PlantUML self-message semantics) that is
   undetectable from the output and passes through as a success.
   **`@startdot` limitation, accepted:** via the Viz hand-over in the Vite
   bundle, `@startdot` returns the kind-2 unsupported-directive picture and
   therefore a `render_error`; direct DOT remains available through the
   Graphviz worker/language. Loading the bundled `viz-global.js` classic
   script to recover `@startdot` was rejected (older bundled viz, defeats
   latest-sharing).

8. **`maxSvgSize: 0` (disabled).** The upstream default (8192) fails
   legitimately tall diagrams via the error callback (Phase 0 measured a
   dense 200-class diagram at 840×27956). RTWiki's own bounds remain the
   page-JSON cap and the render watchdog.

9. **Sanitizer `root.style` guard deviation (Phase 1, layout-only).**
   `sanitizeDiagramSvg` now reads `root.style?.maxWidth` instead of
   `root.style.maxWidth !== ''`: viz-js `svg_inline` output carries no
   `xmlns`, so DOMParser yields a plain Element with no `style` object
   there (measured in Chromium and jsdom). The guard keeps the max-width
   removal for namespaced roots and skips it harmlessly otherwise (such
   output has no inline style to remove). This is the one-line delta the
   generated frame runtime picked up in Phase 3; no other frame code
   changed.

10. **Cache, idle prefetch, and the bundle waiver (measured Phase 4).**
    - *Cache:* dispatcher-level LRU of sanitized SVGs keyed by
      `(language, theme, source)`, bounded at 50 entries and 10 MB total;
      abort is checked before lookup; errors/empty results are never
      cached; a single SVG larger than the cap is returned uncached and
      evicts nothing; a hit refreshes recency. Mermaid is excluded (its
      per-block deterministic ids must not be shared across blocks).
    - *Idle prefetch:* the Markdown workspace scans the loaded source for
      PlantUML/Graphviz fences at page load and warms the detected
      engine(s) during idle time (`requestIdleCallback` with a 2000 ms
      timeout, `setTimeout` fallback; at-most-once; silent on failure).
      No fences → no warm-up, zero startup cost preserved.
    - *Bundle (real `build:web`, 2026-12-12; gzip = python
      `gzip.compress` level 9):* viz worker chunk 1,365,092 raw /
      485,486 gzip9; viz main chunk (the `PLANTUML_VIZ` hand-over)
      1,364,545 / 485,256; PlantUML chunk 2,957,854 / 964,727 — engines
      lazy total **5,687,491 raw / 1,935,469 gzip9**. Support chunks on
      first need: themes 300,977 / 25,819; emoji 1,830,149 / 618,439;
      openiconic 49,769 / 12,514 — support total **2,180,895 raw /
      656,772 gzip9**. Combined lazy: **7,868,386 raw / 2,592,241
      gzip9**, emitted as separate chunks that load only on first use
      (never in the initial entry). The portable build
      (`bun run build:server` + `scripts/ci/package-windows.ps1` staging)
      succeeded: `RTWiki.exe` 124,931,584 B (independently re-measured).
      **No zip delta is claimed:** no pre-Option-B baseline zip was measured
      in this phase, and staging/zip totals from the build run are not
      recorded as verified figures. The gross added lazy payload
      (2.59 MB gzip9) sits within the owner's **+6 MB waiver ceiling**;
      the net delta is expected to be smaller (the removed host
      `@p10node/*` imports offset an unmeasured small amount, and the
      frames are unchanged) —
      (precedent: ADR-038's ~+1.75 MB against a +3 MB cap). If a future
      measurement shows the ceiling exceeded, work stops and reports
      rather than silently accepting.

11. **Licence positions (recorded, not legal advice).**
    - `@plantuml/core@1.2026.10`: MIT (≥ 1.2026.6 only). Its `LICENSE`
      ships in the npm tarball and is copied into the portable build
      (`build/web/licenses/@plantuml--core/LICENSE`).
    - `@viz-js/viz@3.32.0`: MIT per its `package.json`, but the npm
      tarball ships **no licence file**. The MIT text (Michael Daines,
      from the upstream `mdaines/viz-js` v3 `LICENSE`) is checked in at
      `licenses/@viz-js--viz/LICENSE` and copied into the portable build
      (`build/web/licenses/@viz-js--viz/LICENSE`) via the existing
      checked-in-fallback convention in `scripts/copy-viewer-assets.ts`.
    - *Graphviz upstream:* Graphviz itself is EPL-licensed upstream, and
      the `@viz-js/viz` tarball contains no Graphviz/EPL text. RTWiki
      records its reliance on the viz-js MIT distribution as-is (the
      compiled Graphviz 16.1.3 WASM as distributed by viz-js under its
      MIT wrapper) and makes no broader legal claim. Revisit condition:
      any change in viz-js's or Graphviz's licence position, or owner
      advice to the contrary.
    - `@p10node/plantuml` / `@p10node/graphviz` (frames) remain MIT and
      their licence files continue to ship. `NOTICE` names all four
      packages.

12. **Mermaid pipeline unchanged.** Mermaid keeps its own hardened
    pipeline (`securityLevel: 'strict'`, `htmlLabels: false`, serialized
    queue, sanitized SVG) and is not replaced; there is no second Mermaid
    configuration. The main app sends no CSP header (ADR-046), so
    sanitization is the control on host surfaces for all three languages.

## Consequences

Easier: every PlantUML diagram type (Gantt, timing, mindmaps, …) and full
Graphviz layout (all engines via `layout=`, record ports, HTML-table
labels) now draw in the editor exactly as the reference tools draw them,
through the same dispatcher, sanitizer, cache, and failure contract as
Mermaid. Harder: two large exact-pinned engines to re-gate on every bump
(Phase 0-style spike + frame specs + bundle measurement); viz code
duplicated across worker/main chunks (~485 KB gzip9 extra, accepted in
decision 10); PlantUML's TeaVM engine emits no `<a>` hyperlinks upstream,
so PlantUML links render unclickable — the same visible result as before,
since the sanitizer strips hrefs regardless.

**Documented preview limitation (hybrid cost):** HTML-preview and Render
Note frames render PlantUML/Graphviz with the lightweight p10node engines.
A small set of diagram types that draw fully in the editor (Gantt,
timing, …) show an error text in previews. This is a documented
divergence, never silent wrong-looking output.

## Risks

- **Pathological DOT** can still burn CPU for tens of seconds inside the
  worker; the 10 s terminate/respawn bounds the user-visible cost, and the
  queued request then runs on a fresh worker.
- **Hung PlantUML engine** blocks the serialized queue until the stale
  render settles (decision 4 residual limitation); callers time out at
  15 s with `render_error` rather than hanging silently.
- **Kind-3 PlantUML errors** pass through as valid-looking SVGs
  (decision 7) — PlantUML's own self-message semantics, undetectable from
  output.
- **Editor/preview divergence** (above) may confuse users until the
  limitation is widely understood; it is recorded here and in the frame
  specs' continued green run.
- **Young, fast-churning pins:** `@plantuml/core` uses date versions and
  `@viz-js/viz` is pre-2.0 in spirit; exact pins plus a full re-gate on
  bump (ADR-038 decision-6 style) are the mitigation. Phase 0 also
  measured ~41.8 MB main-thread heap after PlantUML load (TeaVM + engine
  viz instance) — acceptable for a local desktop app, recorded so a
  future memory complaint has a baseline.
- **Licence reliance** on the viz-js MIT distribution for bundled
  Graphviz (decision 11) is a recorded position, not a legal conclusion.

## Revisit Conditions

- A pin bump for either engine (full re-gate: spike checks, frame specs,
  bundle measurement against the +6 MB ceiling, licence re-verification —
  in particular `@plantuml/core` must stay ≥ 1.2026.6 for MIT).
- The measured lazy/zip cost approaches or exceeds the +6 MB ceiling.
- The owner authorizes frame-CSP changes and a raised authored-preview
  cap, reopening the full-swap alternative for the frame runtimes.
- Upstream PlantUML fixes `@startdot` via hand-over, emits hyperlinks, or
  changes its error-picture markers (kind-1/kind-2 detection must be
  re-pinned).
- viz-js or Graphviz licence positions change (decision 11).
- LAN binding is authorized (the loopback assumption behind ADR-046's
  no-CSP posture, which these engines rely on, goes away).
