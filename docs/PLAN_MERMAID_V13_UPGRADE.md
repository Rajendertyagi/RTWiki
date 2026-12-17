# Plan: Mermaid v13 Upgrade and Diagram System Modernisation

| Field | Value |
|---|---|
| Status | Proposed — revised direction; plan only, no application implementation |
| Date | 2026-12-18 |
| Plan revision | 2 — Mermaid v13 + RTWiki Diagram Studio direction |
| Repository | Rajendertyagi/RTWiki |
| Audited branch | feature/rust-backend-migration |
| Audited commit | 0bfb38d8f15a2fc86b4e7c0d2847dbd3239d82fb |
| Current Mermaid dependency | mermaid 12.3.0 |
| Target | Mermaid v13.0.0, exact-pinned after the compatibility gate |
| Scope | Renderer, complete diagram coverage, plugins/layouts, source editor, preview UX, exports, security, performance, tests and all host render surfaces |
| Change policy | No application implementation in this plan-only change. No stored diagram source or schema is to be migrated automatically. |

## 1. Executive direction

This is a Mermaid subsystem upgrade, not a dependency bump or a small patch to the template bar.

RTWiki already has substantial diagram infrastructure: one shared renderer, a common SVG sanitiser, lazy loading, cancellation/generation guards, an established error contract, a Rich Note diagram block, a full Diagram page workspace, Markdown fence hydration, Render Note hydration, authored HTML preview hydration, and a large browser regression suite. Those are worth preserving. The objective is to modernise the architecture around Mermaid v13 while reducing duplicated UI/render lifecycle code and avoiding another generation of one-off fixes.

The target experience should provide:

1. All 34 Mermaid v13 first-party diagram packages, with every diagram family represented in the product's discoverable template/example library.
2. New v13 syntax and capabilities: Architecture, Cynefin, JSON and YAML diagrams, ZenUML, Swimlanes, embedded/nested diagrams, text output, new layout engines and safe plugins.
3. A proper Mermaid source editor using the official language service rather than a plain textarea.
4. More useful syntax errors and warnings, including source positions.
5. A predictable, fast render service with lazy module loading, cancellation, bounded concurrency, resource limits and an optional worker.
6. A hardened SVG trust boundary. The v13 move must not weaken RTWiki's current strict security posture.
7. Consistent behaviour on every host render surface and a clear, deliberate boundary for the inert File Note preview.
8. Full fidelity, compatibility and security verification—not merely a test that an SVG element exists.

**Recommendation:** evolve this into an RTWiki-native, knowledge-base-aware **Diagram Studio**, with Mermaid remaining the primary editable source format. The Studio should combine a professional source editor, interactive preview, source-to-diagram navigation, useful examples, robust exports and links back into the wiki. Preserve the existing resize, pan, zoom, fit, fullscreen, multi-block, reorder and autosave behaviour.

This is deliberately not a proposal to replace Mermaid with a freeform canvas or to embed another complete diagramming product. The work is staged:

1. **Core v13 migration (M0–M7):** secure renderer, full package coverage, CodeMirror language tooling, cross-surface consistency and presentation/export quality.
2. **RTWiki-native Studio capabilities (M8):** page-aware node references/backlinks, improved navigation and user-invoked AI assistance, built on existing RTWiki services where possible.
3. **Optional visual-copy bridge (M9):** evaluate converting selected Mermaid diagrams into separate editable Excalidraw/draw.io copies. This is not required for v13 completion and must never overwrite the original source.

The core experience remains source-first and offline-capable. New capabilities must preserve strict rendering security, predictable resource use and the current storage model unless a separately reviewed ADR approves a change.

## 2. Audit baseline: what exists today

### 2.1 Current implementation

The audited branch contains the following important paths:

| Responsibility | Current path |
|---|---|
| Mermaid render pipeline | src/web/features/rich-editor/blocks/mermaid-render.ts |
| Shared diagram-language dispatcher | src/web/features/rich-editor/blocks/diagram-render.ts |
| SVG sanitisation | src/web/features/rich-editor/blocks/svg-sanitize.ts |
| Diagram templates | src/web/features/rich-editor/insert-blocks.ts |
| Template presentation/catalogue | src/web/features/rich-editor/blocks/diagram-template-catalog.ts |
| Rich Note block UI | src/web/features/rich-editor/blocks/mermaid-block-view.tsx |
| Dedicated Diagram page workspace | src/web/features/visual-pages/mermaid-workspace.tsx |
| Diagram canvas | src/web/features/visual-pages/diagram-canvas.tsx |
| Shared pan/zoom/view controls | src/web/features/rich-editor/blocks/diagram-view.tsx |
| SVG/PNG export helpers | src/web/features/rich-editor/blocks/diagram-export.ts |
| Markdown fence parser | src/web/features/markdown/markdown-mermaid.ts |
| Markdown diagram hydration | src/web/features/markdown/markdown-mermaid-hydrate.ts |
| Render Note hydration | src/web/features/render-note/render-diagram-hydrate.ts |
| Authored/inert HTML preview runtimes | src/web/features/html/diagram-frame-runtime.ts, preview-document.ts |
| Dedicated frame bundle | vite.diagram-frame.config.ts, scripts/build-diagram-runtime.ts |

The application currently depends on Mermaid 12.3.0. The renderer uses a single frozen configuration, strict security mode, a serialized initialize/parse/render queue, per-block render IDs, a cancellation signal, a bounded result type, lazy import and a post-render SVG sanitiser.

The current Mermaid configuration contains v12-specific compatibility choices, including look set to classic, a global dagre layout, and a mindmap cose-bilkent override. Those settings must be reconsidered against v13 rather than copied blindly.

The v12 render service also calls registerExternalDiagrams with lazy loading disabled to force-load diagram definitions. Mermaid v13 already has per-diagram lazy-loaded packages. The v13 implementation should not bulk-load all diagram types just to render one diagram.

### 2.2 Existing user-facing capabilities to preserve

The current implementation already provides:

- A preview-first diagram block in Rich Notes.
- A full-page Diagram workspace with multiple blocks, reorder, add/remove and shared autosave.
- Split source/preview editing with debounced live rendering.
- Retention of the last valid preview while the new draft is invalid.
- Fit/actual-size, zoom, pan, fullscreen and resizable diagram containers.
- Shared templates for the Rich Note and Diagram page.
- Markdown Mermaid fences with lazy near-viewport hydration.
- Host-side Mermaid rendering in Render Notes and authored HTML previews through the common dispatcher.
- SVG clipboard and PNG export paths.
- A common failure-result shape and cancellation behaviour shared with PlantUML and Graphviz.
- Explicit dark-mode and cross-surface layout/fidelity regression tests.

Do not regress these behaviours during the renderer replacement. In particular, view zoom/pan must remain transient and must never alter saved source or stored block dimensions.

### 2.3 Existing coverage and test constraints

The repository already contains dedicated unit and browser tests for Mermaid security, empty input, cross-surface behaviour, Markdown hydration, templates, template fidelity, dark mode, resizing, zoom/fit, export, workspace layout, Render Note hydration and SVG labels.

The current docs/DIAGRAM_TEMPLATE_TRACKER.md records 30/30 Mermaid templates passing on both the Rich Note and Diagram page. Its quality definition is useful and must remain the minimum bar: a valid diagram must render meaningful geometry, have labels, avoid clipping, not be stretched beyond its natural size, and behave consistently across both surfaces.

Important current tests include:

- tests/mermaid-security.test.ts
- tests/mermaid-withheld-types.test.ts
- tests/browser/diagram-templates.pwspec.ts
- tests/browser/diagram-template-fidelity.pwspec.ts
- tests/browser/mermaid-fixture-audit.pwspec.ts
- tests/browser/mermaid-cross-surface.pwspec.ts
- tests/browser/markdown-mermaid.pwspec.ts
- tests/browser/render-note-diagram.pwspec.ts
- tests/diagram-export.test.ts

Some current tests deliberately assert that three Mermaid 12 types fail. Those are migration tests, not permanent product requirements. They must be replaced with positive v13 fixtures after v13 has been proven to support the relevant syntax.

## 3. Mermaid v13 research findings

### 3.1 Release and package-channel status

The Mermaid GitHub release API identifies mermaid@13.0.0 as a published, non-prerelease release. However, the npm package page still states that mermaid@latest is v12 and Mermaid v13 is published through the v13-beta dist-tag. Some official documentation pages also retain beta warnings, particularly around worker/DOM-less rendering and JSON/YAML syntax.

Therefore:

- Target the exact published 13.0.0 package set; do not use a floating range or assume latest resolves to v13.
- Treat v13 package APIs, output and worker behaviour as a controlled compatibility rollout.
- Pin Mermaid and every directly used @mermaid-js package to mutually compatible exact versions.
- Re-check package tags and release notes at implementation time. Do not silently substitute a later beta package or mix versions from different release trains.

Sources:
- [Mermaid v13.0.0 GitHub release](https://github.com/mermaid-js/mermaid/releases/tag/mermaid%4013.0.0)
- [Mermaid npm package and dist-tag note](https://www.npmjs.com/package/mermaid)
- [Mermaid v12 to v13 migration guide](https://mermaid.js.org/config/migration.html)

### 3.2 Architecture and distribution tiers

Mermaid v13 is a ground-up rewrite. Its processing pipeline is designed as:

source → preprocess → detect → parse → layout → render → SVG or text

The core pipeline is DOM-free and can run in browsers, Node, Deno and Web Workers. The result of render() is output data; attaching it to the document is a separate concern. This is a good fit for RTWiki's existing central-renderer/sanitiser contract.

There are three distribution tiers:

| Package | Diagram packages | Optional plugins/layouts | Position |
|---|---|---|---|
| mermaid | All 34 first-party diagrams, lazy-loaded | Built-in layouts only | Lean default |
| @mermaid-js/mermaid-max | All 34 first-party diagrams, lazy-loaded | Browser-compatible first-party plugins and ELK/grid/tidy-tree layouts pre-registered as lazy loaders | Broad feature parity |
| @mermaid-js/mermaid-base | None; add what is needed | Built-in layouts only | Build a custom diagram set |

For RTWiki, the implementation spike must compare mermaid plus an explicit plugin allowlist against mermaid-max. Do not choose based only on package name or install size. Measure initial application bytes, first-render chunks, optional-plugin chunks and the cost of diagrams that a user never opens.

**Preferred architecture:** start with the full mermaid diagram package and register the needed optional plugins/layout packages explicitly and lazily. Keep mermaid-max as the measured alternative if it provides materially better parity with no unacceptable initial-chunk or dependency cost. Do not use mermaid-base unless measurements show a clear benefit; manually maintaining all 34 diagram registrations would create unnecessary catalogue drift.

Official source: [Packages & Bundles](https://mermaid.js.org/config/packages.html).

### 3.3 Complete first-party diagram coverage

Mermaid v13 documents 34 first-party diagram packages. RTWiki currently exposes 30 templates. The v13 coverage work must close the following gap:

| Diagram family | RTWiki today | v13 action |
|---|---|---|
| Flowchart | Offered | Preserve and retest |
| Sequence | Offered | Preserve and retest |
| Class | Offered | Preserve and retest |
| State | Offered | Preserve and retest |
| Entity relationship | Offered | Preserve and retest |
| Gantt | Offered | Preserve and retest |
| User Journey | Offered | Preserve and retest |
| GitGraph | Offered | Preserve and retest |
| Pie | Offered | Preserve and retest |
| Mindmap | Offered | Preserve and retest |
| Timeline | Offered | Preserve and retest |
| Sankey | Offered | Preserve and retest |
| Quadrant | Offered | Preserve and retest |
| XY Chart | Offered | Preserve and retest |
| Requirement | Offered | Preserve and retest |
| C4 | Offered | Preserve and retest |
| Block | Offered | Preserve and retest |
| Packet | Offered | Preserve and retest |
| Kanban | Offered | Preserve and retest |
| Radar | Offered | Preserve and retest |
| Treemap | Offered | Preserve and retest |
| Venn | Offered | Preserve and retest |
| Ishikawa | Offered | Preserve and retest |
| Wardley | Offered | Preserve and retest |
| TreeView | Offered | Preserve and retest |
| Event Modeling | Offered | Preserve and retest |
| Use Case | Offered | Preserve and retest |
| Railroad | Offered | Preserve and retest |
| Agentflow | Offered | Preserve and retest |
| Info | Offered | Preserve and retest |
| Architecture | Withheld on v12 | Add after v13 fixture audit |
| Cynefin | Withheld on v12 | Add after v13 fixture audit |
| JSON and YAML | Not offered | Add both modes; one v13 JSON diagram package |
| ZenUML | Not offered | Add after SVG and language-service compatibility check |
| Swimlanes | Withheld on v12 | Add as a Flowchart-package syntax/type after fixture audit |

This is **four missing v13 package families**—Architecture, Cynefin, JSON/YAML and ZenUML—plus the Swimlanes syntax exposed by the Flowchart package. JSON and YAML are two authoring modes in the same v13 package.

The existing v12 exclusions are precisely documented in insert-blocks.ts and tests/mermaid-withheld-types.test.ts:

- swimlane-beta: the v12 grammar rejected a lane.
- architecture-beta: services/groups worked, but an edge connected to a group endpoint failed.
- cynefin-beta: title-only syntax worked, but useful description/domain syntax failed.

v13's package table documents the new keywords and packages. The migration must test complete practical examples for all three, not merely whether the parser accepts a header.

Official package inventory: [Built-in Diagram Packages](https://mermaid.js.org/config/packages.html#built-in-diagram-packages).

### 3.4 New v13 authoring capabilities

These must be part of the feature matrix and tests.

**Embedded diagrams.** A node in a Flowchart or State diagram can contain a complete inner diagram of another type. Edges from the outer graph connect to the embedded node. Mermaid documents nesting up to four levels. RTWiki must test nested rendering, error localisation, SVG sanitisation, source editing and resource limits at each level.

**JSON and YAML diagrams.** A JSON or YAML document can be rendered as nested key/value cards and linked records. Both support styling/folding directives, SVG and ASCII output. The official docs still mark JSON/YAML syntax as beta. Offer the feature with an explicit experimental marker until its syntax is no longer documented as beta.

**ASCII/Unicode output.** Mermaid can render selected diagram packages to text. The output is not available for every type. The UI must discover and respect package capability rather than showing a button that fails for unsupported diagrams. At minimum, test the documented text-rendering families, Unicode and ASCII character sets, max-width handling and warnings for unsupported visual-only attributes.

**New built-in layouts.** The v13 core includes:
- layered (with dagre accepted as an alias);
- tree for mindmaps;
- compass for Architecture;
- swimlane for Swimlanes.

**Optional layouts.**
- ELK: layered, stress, force, mrtree, radial, box, rectpacking and sporeOverlap variants.
- Grid: explicit row/column placement.
- Tidy Tree: compact hierarchical trees.

**Optional plugins.**
- Math: TeX formulas rendered into SVG paths.
- Icons: Iconify JSON packs, loaded by explicit local packs.
- Hand-drawn: sketch-like rendering using RoughJS.
- Interactions: JSON/YAML folding and Pie hover are documented for strict security mode. JavaScript callbacks and sequence menus require loose security.
- HTML labels: DOMPurify-sanitised foreignObject labels; browser DOM only.

Sources:
- [Embedded diagrams](https://mermaid.js.org/syntax/embedded-diagrams.html)
- [JSON and YAML diagrams](https://mermaid.js.org/syntax/json.html)
- [Plugins and layouts](https://mermaid.js.org/config/plugins.html)
- [Web Worker rendering](https://mermaid.js.org/config/web-worker.html)

### 3.5 v13 public API and migration changes

The implementation must explicitly account for these differences:

| v12 assumption/current code | v13 requirement |
|---|---|
| mermaidAPI namespace | Removed; use top-level initialize, render, parse and error-handler APIs |
| mermaid.initialize() mutable global config on every render | Config freezes after initialization; use an isolated instance and per-render config where supported |
| Global mutable renderer state and application mutex | v13 offers createMermaid() for isolated instances; test real parallel calls before removing the current queue |
| UnknownDiagramError and legacy parser error shapes | MermaidError with code, short message, line, column and diagnostics |
| Errors mostly captured from thrown messages | render() returns warnings as structured data; errors carry source positions |
| maxTextSize / maxEdges only | New limits: maxSourceLength, maxEdges, maxNodes, maxDepth, maxOutputLength and maxLayoutWork |
| look: classic | Removed; choose the intended theme explicitly |
| v12 default / dark themes | Compatibility themes are classic / classic-dark; v13 default and dark have new palettes |
| Default flowchart curve | Changes from basis to rounded; select deliberately |
| HTML labels in the default package | Core uses SVG text. Full HTML labels require a plugin and explicit binding |
| v12 external diagrams/parser integration | v13 uses registerPlugins() and the new language-service packages |
| SVG DOM binding | render() does not insert into the page; plugin bindings require bindFunctions?.(host) after safe insertion |

Other compatibility points:

- npm ESM usage requires a supported modern Node/browser environment; Mermaid documents Node 20+ and ES2022+.
- npm imports do not auto-render elements on load; keep RTWiki's explicit render flow.
- render() returns SVG without inserting it into the DOM.
- v13 CSS selectors, SVG internals and markers changed. Existing CSS must be checked against stable classes and --mermaid-* variables, not assumed to match v12.
- The new default font stack differs from RTWiki's explicitly pinned application font. Continue to set the RTWiki font stack.
- Mermaid's default edge limit rises from 500 to 5,000. RTWiki must set its own resource caps rather than inherit this increase.

Official source: [Migration guide](https://mermaid.js.org/config/migration.html).

## 4. Recommended target architecture

### 4.1 One renderer service, with explicit responsibilities

Keep a single authoritative renderer entry point. It should own:

1. Runtime/package loading and plugin registration.
2. A single application-owned base configuration.
3. The Mermaid v13 instance lifecycle.
4. Per-render options (theme, deterministic ID, output format).
5. Source validation/diagnostic mapping.
6. Worker scheduling, cancellation, deduplication and deadlines.
7. SVG post-processing and sanitisation.
8. A typed result containing SVG/text output, dimensions, warnings and structured errors.
9. Privacy-safe diagnostic logging.
10. Cache policy and telemetry needed for performance verification.

Do not let individual React components import Mermaid, call initialize(), or define their own configuration. The renderer must remain the single source of truth for all host surfaces.

Keep PlantUML and Graphviz routed through the existing dispatcher. Their engines, worker lifecycle, sanitisation and contracts are separate concerns; this project must not rewrite those systems unnecessarily.

### 4.2 Replace the v12 global-config pattern carefully

Prototype a createMermaid() instance, initialise it once with integrator-owned security and resource limits, and pass permitted per-render appearance settings through the v13 render options. Use stable, block-specific render IDs.

Do not assume the current mutex can simply be deleted. First add a stress test that issues overlapping renders with different themes, source types and plugin/layout requirements. Verify deterministic IDs and independent SVGs. If the v13 instance and plugin registry are safe under that test, replace the serial queue with bounded concurrency. If not, isolate instances or retain a narrower lock around the actual shared resource.

Avoid the current redundant parse-then-render work if v13's structured render errors and the editor language service provide the required validation. Measure before removing parse validation; the goal is one authoritative render/diagnostic path, not duplicate parser passes.

### 4.3 Lazy loading and bundle boundaries

- Preserve lazy import of Mermaid so the app's initial route does not pay for diagrams.
- Remove the v12 force-load-all workaround after v13's lazy loading is verified.
- Load diagram definitions, optional layouts and plugins only when they are needed.
- Do not preload every diagram type or Iconify collection on first Mermaid use.
- Idle warm-up may preload the common default flowchart/sequence capabilities only when measured to improve perceived latency.
- Record initial bundle, first Mermaid chunk, per-type chunks and first-use optional plugin costs.
- Keep Mermaid out of the inert File Note preview's self-contained IIFE. ADR-041 measured the old Mermaid IIFE at approximately 5.3 MB raw; the inert frame has strict CSP and stored-preview size constraints. Reopen that boundary only with a measured v13-specific design and a separate security/ADR review.

### 4.4 Render result contract

Extend the existing common contract without breaking PlantUML and Graphviz callers. The Mermaid success path should expose:

- Sanitised SVG.
- Intrinsic width and height when supplied by Mermaid.
- Structured warnings (code, message and optional source range).
- A stable render ID / generation identity where needed.
- Optional text output for ASCII/Unicode requests.

The failure path should expose:

- Stable machine-readable error code.
- Safe, user-visible shortMessage.
- Line/column and diagnostic ranges when present.
- A bounded detail string for other renderers.
- Explicit empty-source, cancelled, limit-exceeded, unsupported-type, timeout and renderer-failure states.

Do not log source text, full SVG, full parser frames or user labels. Use structured error codes, lengths, safe hashes, elapsed time and package/version identifiers.

### 4.5 Worker strategy

Mermaid v13 can run without a DOM, so rendering can be moved off the main thread. The official worker example is explicitly a proof of concept and advises reusing a worker rather than creating one per diagram.

Build a production worker adapter by reusing the proven patterns from RTWiki's Graphviz worker:

- Lazy worker creation.
- Request IDs and strict reply validation.
- A bounded FIFO/latest-wins queue.
- In-flight deduplication for identical render keys.
- Cancellation for obsolete edits/unmounted previews.
- A hard timeout that terminates and respawns the worker.
- Bounded worker count and queued requests.
- Stale reply rejection.
- Clean teardown on app/window lifecycle events.

Sanitisation currently depends on browser XML APIs. Keep the sanitiser in the host unless the worker's actual runtime proves it has safe, supported XML APIs. Never skip sanitisation just to keep the renderer inside the worker.

Use a measured policy for small versus large diagrams if worker startup overhead is significant. A worker should make the UI responsive; it should not add avoidable latency to every small preview.

Official source: [Rendering in a Web Worker with a timeout](https://mermaid.js.org/config/web-worker.html).

### 4.3 Diagram Studio product architecture

The target Studio should be assembled from RTWiki-owned components, not from a second diagram product:

| Layer | Responsibility | Contract |
|---|---|---|
| Source editor | CodeMirror 6, language service, formatting, snippets and diagnostics | One shared component for Rich Note and Diagram page |
| Renderer | The single Mermaid v13 service and shared diagram dispatcher | Typed render result; strict security; bounded work |
| Preview/navigation | SVG preview, source ↔ diagram selection, node search/focus and viewport controls | Operates only on sanitised output; capability-gated by diagram grammar |
| Catalogue | Searchable, categorised templates and practical examples | Generated from one manifest; every visible example has a passing fixture |
| Knowledge integration | Explicit links from diagram symbols to RTWiki pages and derived backlinks | RTWiki-owned target resolver; no arbitrary external URL trust |
| Assistance | User-invoked explanation, repair and generation actions | Existing AI integration where available; validate and diff before applying |
| Export/interchange | SVG, PNG, source and supported text formats; optional editable-copy experiment | Never mutates the saved Mermaid source |

Do not duplicate the renderer, invent a parallel autosave system, or introduce a second configuration in an individual surface. New page-reference metadata or persistence must be designed against the actual page/link model and approved through an ADR before a schema change.

**Security boundary:** Mermaid text remains untrusted input. Keep securityLevel set to strict; do not enable JavaScript callbacks, arbitrary navigation, loose mode or HTML labels to implement wiki links. Resolve any RTWiki page target through a narrow allowlisted application service. If strict-mode Mermaid output cannot express the desired link safely, keep the mapping outside the Mermaid source and attach it in the host layer after sanitisation.

## 5. Theme, layout and compatibility policy

### 5.1 Preserve existing stored diagrams

Do not rewrite saved Mermaid source, convert all existing diagrams to new syntax, or change the persisted page/block schema as part of this upgrade.

First run all current templates and representative stored fixtures through v13. Maintain a compatibility corpus for:
- All 30 existing templates.
- Existing aliases and legacy header variants.
- Real-world examples from each major syntax family.
- Unicode, multiline labels, Markdown labels, links, styles, frontmatter and directives.
- Long/wide diagrams and diagrams with deeply nested groups.
- Previously failing Architecture/Cynefin/Swimlanes examples.

When v13 changes output, compare it visually and structurally. If a source needs a compatibility fix, prefer a documented renderer option or a narrowly scoped non-destructive compatibility adapter. Never silently mutate database content.

### 5.2 Theme policy

RTWiki currently adapts Mermaid to the application's light/dark scheme and fixes its font to prevent Rich Note and Diagram page divergence.

For the first migration:
- Map the current light appearance to v13's classic theme and dark appearance to classic-dark as the compatibility baseline.
- Keep RTWiki's explicit font family.
- Remove the obsolete look option.
- Do not assume v13 default/dark look like v12.
- Do not change theme and layout defaults for all existing notes in the same phase as the engine bump.

After parity passes, add an intentional Mermaid appearance selector for additional supported themes (for example v13 default, neutral, forest and base), with an app-following default. Do not turn it into a second global theme system or silently override an explicit source-level theme.

### 5.3 Layout policy

Remove the assumption that a single global dagre layout should control every diagram type. Preserve type-specific v13 defaults:

- Flowchart/class/state/ER/requirements/use case/agentflow: layered where applicable.
- Mindmap: tree.
- Architecture: compass.
- Swimlanes: swimlane.

Offer ELK, grid and tidy-tree through lazy registration and Mermaid's documented layout config. A user source may request a supported layout, but unknown or unavailable layout names must produce a visible warning/fallback—not a silent, unexplained layout change.

Test each layout with small, medium and large fixtures. Record bundle and render-time effects. Do not install every experimental layout engine just because it exists.

## 6. Feature policy: enable useful Mermaid capabilities safely

RTWiki should offer a broad and coherent subset of Mermaid v13's features while keeping its strict trust boundary.

| Feature | Plan | Security/compatibility notes |
|---|---|---|
| All 34 first-party diagram packages | Enable | Each type must have a real fixture and catalogue entry |
| Swimlanes | Enable | New syntax in the Flowchart package; test actual lane and edge cases |
| Embedded/nested diagrams | Enable | Enforce Mermaid's depth limits and RTWiki's stricter resource caps |
| JSON and YAML | Enable, visibly marked experimental while upstream docs do | Test strict JSON/YAML grammar, styling, folding and malformed data |
| ZenUML | Enable after SVG verification | Mermaid's package table lists no ASCII or language-service facet for this package; provide normal text editing fallback |
| ASCII/Unicode output | Enable where the type supports it | Hide or disable for unsupported types; provide width and character-set controls |
| Built-in layouts | Enable | Preserve per-type defaults |
| ELK, grid, tidy-tree | Enable selectively | Lazy-load; benchmark and report missing-layout warnings |
| Math plugin | Enable | SVG paths; no raw HTML required |
| Icon plugin | Enable with selected local Iconify packs | Bundle packs locally and lazily; no remote icon fetch |
| Hand-drawn plugin | Enable as an optional appearance | Keep deterministic output; load RoughJS only when requested |
| Interactions plugin | Enable only its strict-safe features | JSON/YAML fold and Pie hover may run at securityLevel strict; prove callbacks are not enabled |
| JavaScript click callbacks / sequence menus | Do not enable | Require securityLevel loose; user-authored diagram source is not trusted executable code |
| Raw HTML labels / foreignObject | Keep disabled initially | Requires the HTML-label plugin, DOMPurify and a new SVG policy; current RTWiki sanitiser intentionally removes foreignObject |
| Image labels | Keep disabled initially | Only reconsider with an explicit local/data-image allowlist, byte/pixel limits and sanitizer tests |
| External renderer/CDN | Do not add | RTWiki should stay self-contained/offline; no source is sent to third parties |

For strict-safe interactions, Mermaid's returned bindFunctions must be attached only after the SVG has been sanitised and inserted. Test that the binding operates on the exact sanitised DOM, does not reintroduce removed nodes/attributes and does not enable arbitrary script callbacks. If this cannot be proven, ship the diagram types and plugins without interactive bindings until it can.

## 7. SVG security and resource hardening

This work is mandatory, not optional polish. The SVG crosses from arbitrary diagram source into the host document.

### 7.1 Review the current sanitiser before changing it

src/web/features/rich-editor/blocks/svg-sanitize.ts currently removes script/iframe/object/embed/foreignObject, event-handler attributes, most external references and some CSS URLs. But isUnsafeReference explicitly returns safe for data:image/svg+xml references, even though the module comment says external data references are removed. That discrepancy must be investigated and resolved with tests; do not assume the comment describes the actual code.

### 7.2 Target policy

Conduct a threat-model-led review of Mermaid v13's actual SVG output, then implement a conservative structural policy:

- Parse as XML; require an SVG root and valid SVG namespace/structure.
- Reject malformed XML, parser errors, doctypes and unexpected processing instructions.
- Keep a positive allowlist of required SVG elements and attributes where practical; otherwise retain a denylist only with a documented audit of all SVG-capable active content.
- Remove scripts, foreignObject, iframe, object, embed, media, animation/event surfaces and unsupported namespaces.
- Remove all on* event attributes.
- Permit only validated same-document fragment references for href, xlink:href and url(#id) uses needed by markers, masks, filters, gradients and clip paths.
- Reject external URLs, protocol-relative URLs, javascript:, arbitrary data: references and CSS imports.
- Keep style handling structural; do not rely on a few regex checks for CSS URL forms.
- Validate IDs and internal references after sanitisation. Do not allow duplicate IDs across diagrams on the same page.
- Bound input SVG bytes and final serialised SVG bytes.
- Validate the root viewBox and intrinsic dimensions; never trust invalid, negative, infinite or extreme geometry.
- Preserve legitimate text, paths, markers, gradients and accessibility metadata required by Mermaid diagrams.

If v13 plugin output requires an element or attribute not currently permitted, add it only after a focused security review and a fixture that proves why it is needed.

### 7.3 Resource limits

Use v13's integrator-owned limits for:
- Maximum source length.
- Maximum edges.
- Maximum nodes.
- Maximum nesting depth.
- Maximum SVG/text output length.
- Maximum layout work.

Set and lock these at the application boundary. Do not let YAML/frontmatter or init directives weaken resource or security settings. Start with the current RTWiki source/edge policy as the compatibility baseline; derive the new node/depth/output/layout-work values from the fixture and stress corpus. Do not blindly inherit v13's higher default edge allowance.

Add tests for:
- Exceeding each limit.
- Deeply embedded diagrams.
- Very large JSON/YAML data.
- Many parallel render requests.
- A slow/hung worker.
- Malformed/hostile SVG output.
- Data URI, CSS URL, URL scheme and fragment-reference attacks.
- Sanitisation after optional plugin features.
- No source/SVG leakage into logs.

## 8. Source editor and editing experience

### 8.1 Replace both Mermaid textareas with one shared editor

Both mermaid-block-view.tsx and mermaid-workspace.tsx currently use Mantine Textarea. Replace those with a single shared MermaidSourceEditor based on the existing CodeMirror 6 stack and Mermaid's official CodeMirror language service.

RTWiki already has CodeMirror 6 dependencies, including codemirror, @codemirror/state, @codemirror/view, @codemirror/language, @codemirror/autocomplete and @codemirror/lint. Reuse that foundation rather than introducing Monaco as a second editor framework.

Add exact-pinned v13-compatible:
- @mermaid-js/language-service
- @mermaid-js/language-service-codemirror

Verify their peer dependencies and supported browser targets before installation. The service loads asynchronously, so the source editor must remain editable while it initialises. ZenUML may not have the same language-service support as the other grammar packages; keep a clean plain-text fallback rather than pretending its diagnostics are supported.

### 8.2 Editor capabilities

Use the official language service for the documented capabilities across its supported grammars:

- Syntax highlighting and semantic tokens.
- Live diagnostics with source ranges.
- Autocomplete.
- Hover documentation.
- Go to definition and references.
- Rename symbols.
- Code folding.
- Cursor/source range to matching SVG element mapping.

The editor should also have:
- Line numbers.
- Correct indentation and newline behaviour.
- Undo/redo and normal CodeMirror keyboard semantics.
- Find in source.
- Accessible focus, labels and keyboard navigation.
- A visible but non-blocking diagnostics/warnings panel.
- A source/preview split that can be resized and whose layout adapts on narrow windows.
- No loss of draft text when changing theme, toggling fullscreen or switching between view/edit states.

### 8.3 Live editor lifecycle

Build one shared component/controller for the Rich Note block and Diagram page:

- One source value and one debounced render request.
- One generation/cancellation model.
- Latest edit wins; older asynchronous results must never replace newer ones.
- Keep the last valid preview visible during an invalid draft and mark it as stale.
- Apply/Cancel and autosave semantics must remain exactly correct.
- Diagnostics should not be shown as a second competing parser if the language service already owns live parsing.
- Keep the editor alive or deliberately persist selection/scroll state when switching edit/view modes.
- Ensure disposal of editor extensions, workers, subscriptions and observers on unmount.

### 8.4 Template and examples experience

Move from a flat list of 30 minimal starters to a searchable diagram library while keeping the current fast toolbar affordance.

Create one typed catalogue/manifest that owns:
- Canonical diagram family ID.
- Display name, description and icon.
- Source header/aliases.
- Status (stable/experimental/withheld).
- Feature capabilities (ASCII, nested support, language-service coverage).
- Starter source and curated variants.
- Search keywords and category.
- A reference fixture ID.

Do not duplicate the Mermaid list in separate UI components. The template bar, template menu, examples browser, insertion controls and coverage tests must all derive from this manifest.

Organise the library by useful task categories (flow, software architecture, data/model, planning, product/process and analysis). Provide more than one high-quality example for the commonly used families; keep specialist types discoverable through search rather than squeezing every type into the toolbar row.

Every example must render, have readable labels, fit/scroll correctly and include a short explanation of when to use it. Mark JSON/YAML as experimental while upstream documents that status. Remove the old withheld status only after the positive fixtures pass.

## 9. Preview, rendering and export UX

### 9.1 Warnings and diagnostics

The current Mermaid result reduces errors to a generic parse/render code. V13 can return structured MermaidError details and non-fatal warnings.

Improve this without exposing raw implementation traces:

- Show a concise message with line and column for syntax errors.
- Let a user click a diagnostic to move the editor cursor to the source range.
- Show non-fatal warnings separately from errors.
- Explain missing plugin/layout warnings instead of rendering silently with a fallback.
- Preserve the last valid SVG during editing and visibly mark it as stale when the draft is invalid.
- Keep errors scoped to the diagram block; one invalid diagram must not break a whole note or page.
- Offer Retry only when retry can reasonably change the result (for example, a transient worker failure or lazy chunk failure).

### 9.2 Diagram navigation

Preserve existing pan/zoom/fit/actual/fullscreen and sizing semantics. Improve consistency by sharing the same preview host/view toolbar between Rich Notes and the Diagram page where it is practical.

Add keyboard-accessible equivalents for important view actions and ensure controls remain reachable on short diagrams, narrow blocks and touch devices. Keep the current documented rule that zoom/pan changes are transient and not persisted with note content.

### 9.3 Export and import

Current RTWiki helpers support copying sanitized SVG and downloading PNG at a fixed scale. Expand the export surface to:

- Download SVG as a file.
- Copy SVG.
- Download PNG with Auto, explicit width or explicit height.
- Choose export scale/background (including transparent background where the renderer permits it).
- Copy PNG where the Clipboard API permits it.
- Download Mermaid source as .mmd / .mermaid.
- Open/import a local Mermaid source file into the editor without sending it to a server.
- Copy ASCII/Unicode text for the types that support it.

Keep exports based on the same sanitised SVG/render result shown on screen. Do not perform an independent unsafe second render. Compute output size before export, cap unreasonable pixel counts and report clipboard/rasterisation failures clearly.

The upstream Mermaid Live Editor is a useful reference for output controls: its current implementation offers PNG with Auto/width/height sizing, SVG export, source-file import and .mmd download. RTWiki should adopt the useful workflow, not its Svelte/Monaco stack or its hosted sharing model.

## 10. Surface-by-surface scope

| Surface | Target |
|---|---|
| Rich Note diagram block | Full v13 package coverage, shared CodeMirror editor, warnings, safe plugins, exports and existing resize/view controls |
| Dedicated Diagram page | Same renderer/editor/features as Rich Note; preserve block list/reorder/autosave |
| Markdown Mermaid fence | Full v13 rendering through the common renderer, source fallback, warning/error states and viewport hydration |
| Render Note | Continue to use the host dispatcher; add all v13 features available to the host renderer |
| Authored HTML preview | Continue parent-side host hydration through the common dispatcher |
| Inert File Note preview | Keep Mermaid as code by default; do not inline the full Mermaid runtime into the restricted frame |

Do not create a second renderer for Markdown, Render Notes or authored HTML. The single host dispatcher must be the route for all host-side Mermaid rendering.

For the inert File Note preview, retain the ADR-041 constraint: it is a deliberately restricted outside-content surface with an inline standalone runtime, strict CSP and size limits. A future redesign may evaluate a parent-controlled rendering bridge only as a separate security-reviewed project. It is not a reason to duplicate Mermaid configuration now.

## 11. Reference implementation study

### 11.1 Official Mermaid Live Editor

Repository studied: [mermaid-js/mermaid-live-editor](https://github.com/mermaid-js/mermaid-live-editor), branch develop, commit 2353aa0322e1ad236aa287ac78e38d0f3c2b770d.

Relevant observations from its current source:
- It uses Mermaid v13 packages, including @mermaid-js/mermaid-max, the official language service and CodeMirror/Monaco integrations.
- The current desktop editor registers Mermaid language providers asynchronously and maps editor selections to SVG using source ranges.
- Its DiagramCanvas serialises render work and skips superseded queued renders; it preserves viewport scroll when the diagram updates.
- Its actions expose adjustable PNG output size, SVG export, Mermaid source download and source-file opening.
- It separates the diagram canvas from the editor state and keeps the embedded view isolated from editor-only state.

RTWiki should adopt the reusable patterns—language-service integration, source-to-preview mapping, latest-wins rendering, viewport preservation and export controls—while retaining RTWiki's React/Mantine, shared autosave and strict renderer/sanitiser architecture.

### 11.2 Excalidraw

Repository studied: [excalidraw/excalidraw](https://github.com/excalidraw/excalidraw).

Relevant interaction patterns include a clear infinite-canvas pan/zoom model, keyboard-first diagram actions, a command palette, minimap/navigation for large scenes, and predictable SVG/PNG/clipboard export.

RTWiki already has pan/zoom and a text-first Mermaid model. Borrow keyboard reachability, discoverability and navigation ideas where appropriate. Do not introduce Excalidraw as a replacement for Mermaid or add a freeform graph editor as part of this upgrade.

### 11.3 Excalidraw and Mermaid-to-Excalidraw

Repositories studied: [Excalidraw](https://github.com/excalidraw/excalidraw) and [Mermaid to Excalidraw](https://github.com/excalidraw/mermaid-to-excalidraw).

Useful product patterns:
- Infinite-canvas navigation, a minimap, keyboard-first flowchart creation, command search, reusable shape libraries and PNG/SVG/clipboard export.
- Mermaid-to-Excalidraw creates editable shapes, arrows and text for a bounded subset rather than simply embedding an SVG.
- The current documented converter supports editable conversion for Flowchart (including Swimlanes), Sequence, Class, ER and State diagrams. Other supported parser cases may be inserted as an image; this is not universal, lossless conversion.

RTWiki should borrow navigation and discoverability patterns. The converter is a candidate for the isolated M9 experiment only. A conversion must create a new visual copy, disclose unsupported/lossy cases and preserve the original Mermaid source unchanged.

Excalidraw's editor package is MIT licensed. The converter's exact dependency and asset licences must still be checked at the version selected for any implementation.

### 11.4 draw.io

Repository and workflow studied: [jgraph/drawio](https://github.com/jgraph/drawio) and [draw.io Mermaid editing documentation](https://www.drawio.com/docs/manual/mermaid/).

draw.io can convert Mermaid into native editable shapes inside a Mermaid container group while retaining the source for later regeneration. Style changes can survive regeneration, but manual geometry and connector routing are discarded when the source is regenerated. That trade-off must be explicit in any RTWiki conversion workflow.

The repository's application source is Apache-2.0, but its icon sets, stencils and templates carry additional terms. Do not copy or redistribute those assets without checking each applicable licence. Evaluate draw.io as an optional interchange path, not as a second embedded editor in the core Studio.

### 11.5 Obsidian Excalidraw integration

Repository studied: [obsidian-excalidraw-plugin](https://github.com/zsviczian/obsidian-excalidraw-plugin).

Useful knowledge-base patterns include diagrams stored as first-class vault documents, links/backlinks between drawings and notes, metadata/tags, embedded note content and predictable image exports. These are product-design references for RTWiki's M8 knowledge integration.

The plugin repository is AGPL-3.0. Use it to study behaviour and UX only; do not copy code or assets into RTWiki without a separate licence review.

### 11.6 D2 and tldraw: explicit non-goals

[D2](https://github.com/d2lang/d2) is a separate text-to-diagram language with validation, structured diagnostics, formatting and multiple layout/output capabilities. Its project is MPL-2.0. It is worth revisiting as a separate renderer only after Mermaid v13 and the existing Mermaid/PlantUML/Graphviz dispatcher are stable. Do not add D2 to this migration.

[tldraw](https://github.com/tldraw/tldraw) offers a capable infinite-canvas SDK, but its current SDK licence requires a valid trial, commercial or hobby key for production use. It is not an approved RTWiki dependency unless the owner explicitly accepts that licensing and operational requirement.

## 12. Phased implementation plan

Each phase should be independently reviewable. No phase is complete because its code compiles; it must satisfy its acceptance gate.

### Phase M0 — Baseline, inventory and compatibility corpus

**Work**
- Confirm branch/head, dependency versions, all existing Mermaid entry points and ADR constraints.
- Run the current unit/browser/lifecycle suites and save the exact baseline.
- Capture the current 30-template tracker output on both Rich Note and Diagram page surfaces.
- Build representative fixtures from all existing template types and common v12 syntax patterns.
- Measure current cold/warm render timings and initial/lazy bundle sizes.
- Record WebView/browser targets for the desktop build.

**Deliverables**
- Versioned fixture corpus and baseline benchmark report.
- Surface/feature inventory and exact bundle baseline.
- A checklist of the v12 configuration settings that need v13 replacements.

**Gate**
- No Mermaid implementation changes until the baseline is reproducible and all current regressions are understood.

### Phase M1 — v13 compatibility and package-selection spike

**Work**
- Add a temporary, isolated v13 spike against exact package version 13.0.0.
- Test both mermaid and @mermaid-js/mermaid-max in the actual RTWiki Vite/WebView build.
- Verify ESM loading, type declarations, v13 config, errors/warnings, per-call config, createMermaid(), lazy diagram chunks and strict security mode.
- Test bindFunctions against sanitised output before committing to any interactive plugin.
- Test all 34 package IDs and the 4 missing families plus Swimlanes using real sources.
- Compare light/dark output, layout, fonts and representative old sources against M0.
- Record initial bundle, lazy chunk cost, optional plugin cost and cold/warm timings.

**Deliverables**
- A concise package decision record: default mermaid plus explicit plugin allowlist vs mermaid-max.
- An API compatibility report and a list of upstream defects/limitations found.
- A go/no-go decision for the exact v13 release set.

**Gate**
- Do not begin the main migration if any required diagram family fails, the WebView build is unsupported, strict sanitisation cannot be maintained, or optional package loading breaks offline operation.

### Phase M2 — Renderer core and v13 API migration

**Work**
- Replace the v12 implementation with the v13 renderer behind the existing dispatcher.
- Introduce a single Mermaid instance/service and fixed integrator-owned configuration.
- Replace obsolete v12 config settings and map the compatibility themes.
- Adopt v13 structured errors and warnings.
- Add source/node/edge/depth/output/layout resource limits.
- Remove v12 bulk diagram preloading; verify per-type lazy loading.
- Decide whether the v12 global queue can be safely narrowed/removed based on concurrency tests.
- Keep the shared result contract compatible with PlantUML/Graphviz.
- Preserve lazy loading of the Mermaid runtime and avoid any initial-route bundle regression.

**Deliverables**
- One v13 renderer path with typed outcomes and structured diagnostics.
- No second Mermaid configuration in any React/Markdown/preview component.
- Updated renderer unit tests.

**Gate**
- Existing fixtures render; old source is not modified; concurrency tests cannot cross-contaminate theme/config; all limits are enforced.

### Phase M3 — SVG security and rendering isolation

**Work**
- Audit Mermaid v13's actual SVG output and update the sanitiser using a documented allowlist/policy.
- Resolve the current data:image/svg+xml allowance/comment mismatch.
- Add malicious SVG fixtures, internal-reference validation and CSS URL tests.
- Implement a reusable Mermaid worker adapter with timeouts and cancellation if M1 benchmarks demonstrate meaningful benefit.
- Add bounded concurrency, latest-wins behaviour, stale reply rejection and safe teardown.
- Verify optional plugin outputs after sanitisation.
- Verify diagram IDs remain stable and unique across multiple blocks and render surfaces.

**Deliverables**
- Sanitiser policy and security test suite.
- Worker scheduler (if justified by M1 measurements) and lifecycle tests.
- Threat-model review of HTML labels, image labels and interaction bindings.

**Gate**
- No foreignObject, active content, event attributes, external resource loads or unbounded rendering path can reach the host DOM. Strict security remains mandatory.

### Phase M4 — 34-family parity and v13 features

**Work**
- Add the missing Architecture, Cynefin, JSON/YAML and ZenUML entries.
- Add Swimlanes using the v13 Flowchart package.
- Replace the negative v12 withheld assertions with positive v13 fixtures.
- Add embedded diagrams and nesting-depth tests.
- Add safe feature plugins: math, selected icon packs, hand-drawn appearance and strict-safe interactions.
- Add built-in and optional layout test fixtures.
- Add ASCII/Unicode output for supported types, with capability-aware UI.
- Build a catalogue manifest that owns all type IDs, aliases, templates, variants, statuses and capabilities.

**Deliverables**
- Full diagram-family coverage matrix.
- Updated searchable template/library experience.
- Fixture suite for syntax, features, plugins and layouts.

**Gate**
- Every one of the 34 v13 diagram packages has a positive real render fixture. Every offered template renders meaningful labelled geometry. Experimental and unsupported capabilities are identified accurately.

### Phase M5 — Official language service and shared source editor

**Work**
- Integrate @mermaid-js/language-service and @mermaid-js/language-service-codemirror at exact compatible versions.
- Build one shared MermaidSourceEditor.
- Replace the two Mantine textareas without duplicating draft/render logic.
- Add diagnostics, autocomplete, hover, folding, go-to-definition/references, rename and source-to-SVG mapping where supported.
- Implement two-way source/preview navigation for supported grammars: cursor/selection highlights the matching visual symbol, and selecting a visual symbol moves the editor to its source range.
- Add source-aware diagnostics and a clear capability matrix. Do not imply symbol navigation works for a grammar when the upstream service does not provide the required mapping.
- Provide a plain-text fallback for grammars without official language-service support.
- Preserve editor state, keyboard behaviour, autosave and lifecycle disposal.

**Deliverables**
- Shared CodeMirror-based source editor.
- Editor/preview interaction tests and keyboard/accessibility coverage.

**Gate**
- The Rich Note and Diagram page use the same editor component and produce the same diagnostics/render result for identical source.

### Phase M6 — Preview, examples and export experience

**Work**
- Display structured syntax errors and non-fatal warnings.
- Preserve the last valid preview and show when it is stale.
- Add a searchable, categorised examples library backed by the single manifest. Include concise descriptions, practical examples and preview thumbnails; keep the catalogue discoverable rather than exposing all diagram families as one crowded toolbar.
- Add explicit diagram themes and safe layout selection where appropriate.
- Add node/text search with focus/zoom-to-result and a keyboard-accessible symbol outline. Evaluate a minimap for genuinely large diagrams; do not add one to every small preview by default.
- Expand SVG/PNG/source/ASCII export, PNG sizing options and local .mmd/.mermaid source-file import. Keep SVG/PNG export based on the sanitised renderer output.
- Add formatting and reusable snippets where the grammar/language service supports them; show a source diff before applying format or bulk changes.
- Improve keyboard navigation, accessibility labels, focus states and small-screen editor/preview layout.
- Preserve all existing resize/fit/zoom/pan/fullscreen/reorder/autosave semantics.

**Deliverables**
- Consistent Rich Note and Diagram page UX.
- Improved export controls and examples/library.
- Updated user-facing documentation.

**Gate**
- All preview actions remain usable on short, wide, tall and resized diagrams. Export uses the sanitised output and does not mutate saved source or viewport state.

### Phase M7 — All-surface verification, optimisation and closeout

**Work**
- Verify Rich Note, Diagram page, Markdown, Render Note and authored HTML preview.
- Verify the inert File Note preview remains unchanged and Mermaid remains code there.
- Run unit, integration, lifecycle, browser, accessibility and security suites.
- Run large-diagram and parallel-render stress tests.
- Compare cold/warm render timings and initial/lazy bundle sizes against M0.
- Re-run full template fidelity and fixture audits.
- Run a separate independent audit against the plan and actual diff.
- Update ADRs only where the architecture genuinely changes; never edit an accepted ADR in place—write superseding records according to project practice.

**Deliverables**
- Final verification report with command outputs, bundle/timing comparison and known limitations.
- Updated diagram template tracker.
- Updated ADRs and implementation handover.

**Gate**
- Full test suite green, no security regression, no unexplained visual change to old sources, and all acceptance criteria below met.

### Phase M8 — RTWiki knowledge-aware Studio and AI assistance

**Entry gate:** M0–M7 are complete, independently audited and green. M8 is a separate product increment; it must not delay or weaken the Mermaid v13 migration.

**Work**

- Audit the current RTWiki page-link, backlink, search, page-rename/delete and AI integration contracts before designing new storage or endpoints. Reuse existing services where they fit; do not invent parallel link or AI infrastructure.
- Design a reviewed node-to-page reference contract. A reference must identify a real RTWiki page through the application's own resolver, survive page rename/move according to the chosen ID contract, and be visible/manageable by the user.
- Prefer an RTWiki-owned symbol-reference map or equivalent structured metadata over trusting arbitrary URL directives in Mermaid source. If a source-level syntax is explored, accept only validated internal page targets and reject external schemes, malformed IDs and missing/unauthorised pages.
- Derive page backlinks from explicit diagram references through the existing backlink mechanism, or document the reason a separately indexed relationship is required. Avoid duplicate backlink sources of truth.
- Make referenced symbols keyboard accessible and visibly distinguish linked/unlinked symbols. Selecting one opens the corresponding RTWiki page through the normal page-navigation service.
- Add explicit user-invoked AI actions where the existing AI integration supports them: create a diagram from selected note text, explain a diagram, repair syntax, suggest layout/readability improvements and convert selected prose into a diagram.
- AI results must be returned as candidate source, validated by the normal Mermaid parser/renderer, shown as a diff with preview, and applied only after an explicit user action. Never silently replace a saved diagram. Respect existing AI permissions, provider selection, privacy controls and offline/error states.
- Add lifecycle tests for page rename, move, deletion, missing references, permission failures, stale source, cancelled AI calls and concurrent edits.
- Record any persistence/API decision in a new ADR. Do not edit accepted ADRs in place or introduce an automatic migration of existing Mermaid source.

**Deliverables**

- Reviewed page-reference contract and ADR if persistence or API behaviour changes.
- Working node-to-page navigation and backlinks for the supported diagram families.
- User-invoked AI assistance with validated preview/diff/apply flow, if existing AI services pass the integration audit.
- Cross-surface and lifecycle regression tests.

**Gate**

- No arbitrary external navigation can be introduced through diagram text.
- No AI output is applied without explicit user approval.
- Page rename/move/delete cannot leave silently broken references.
- Existing note/page navigation, backlink counts and permission checks remain correct.

### Phase M9 — Optional editable visual-copy experiment

**Entry gate:** M0–M8 are stable, and the owner explicitly approves this separate experiment. M9 is not part of Mermaid v13 acceptance or the default delivery commitment.

**Work**

- Prototype Mermaid-to-Excalidraw conversion for the documented editable subset: Flowchart/Swimlanes, Sequence, Class, ER and State. Measure unsupported syntax, layout fidelity, edge routing, labels, style preservation and conversion failures.
- Compare a draw.io interchange path. Confirm which source formats can be generated/consumed offline in RTWiki's WebView, how the Mermaid source is retained, and what happens to manual geometry on regeneration.
- Build a conversion capability matrix. Unsupported diagram families must remain source-backed Mermaid/SVG or be clearly marked as flattened images; never imply they are editable native shapes.
- Keep the original Mermaid block untouched. Conversion creates a separate copy/artifact with its own undo, save and export lifecycle. Never perform in-place or automatic lossy conversion.
- Verify artifact persistence, file import/export, restore/backup behaviour, offline operation, bundle size, security boundary and accessibility before considering a user-facing feature.
- Review the selected package versions, transitive dependencies, fonts, icons, stencils and templates against their licences. Do not copy AGPL plugin code or draw.io restricted assets. Do not use tldraw unless production licensing is explicitly approved.
- Produce an architecture/UX/size/licensing decision record. Do not add a conversion dependency or schema until that decision is reviewed.

**Deliverables**

- A small technical spike and measured conversion matrix.
- Licence and offline/runtime assessment.
- A GO/NO-GO recommendation. A NO-GO result is a valid completion.

**Gate**

- Original source remains byte-for-byte unchanged.
- Unsupported types degrade honestly and safely.
- No unapproved licence or asset is introduced.
- No persistence/schema or production dependency is added by the experiment alone.

## 13. Acceptance criteria

The work is complete only when all of the following are true.

### Diagram coverage
- [ ] All 34 first-party Mermaid v13 package families have a positive fixture.
- [ ] Swimlanes is tested as a valid Flowchart-package syntax.
- [ ] Both JSON and YAML modes work and are visibly marked experimental while upstream docs classify them so.
- [ ] The previously withheld Architecture, Cynefin and Swimlanes cases are re-tested with practical examples, not header-only tests.
- [ ] ZenUML renders correctly; its editor-language-service limitations are explicit.
- [ ] Embedded diagrams work at allowed nesting depths and fail safely beyond the limit.

### Rendering and correctness
- [ ] All existing 30 RTWiki templates still work.
- [ ] All offered templates carry meaningful labels and geometry.
- [ ] Light/dark themes, custom font, fit/actual, pan/zoom/fullscreen and cross-surface fidelity work.
- [ ] No stale render can overwrite a newer source.
- [ ] No render can wedge the worker queue or block later requests after timeout.
- [ ] ASCII/Unicode controls appear only for supported types.

### Editor and usability
- [ ] Both editor surfaces use the shared CodeMirror component.
- [ ] Diagnostics show actionable line/column/source positions.
- [ ] Autocomplete and language-service features work for supported grammars.
- [ ] Keyboard access, focus management and error/warning announcement work.
- [ ] The examples library is generated from one catalogue manifest.

### Security and durability
- [ ] securityLevel stays strict; no feature silently switches to loose.
- [ ] HTML labels and image labels remain off unless separately security-approved.
- [ ] SVG output passes the audited structural sanitiser before insertion/export.
- [ ] All v13 resource limits are application-owned and tested.
- [ ] No diagram source/SVG is written to logs.
- [ ] Existing stored Mermaid text remains unchanged by the migration.
- [ ] The inert File Note preview remains within its existing sandbox/CSP/runtime boundary.

### Build and performance
- [ ] Exact package versions are pinned; no floating Mermaid dependency range.
- [ ] Initial application bundle does not include every optional diagram/plugin.
- [ ] Diagram definitions and optional plugin/layout chunks load on demand.
- [ ] Cold/warm rendering and bundle costs are measured against M0.
- [ ] Large or adversarial diagrams remain bounded and do not freeze the editing surface.

### Knowledge integration and AI (M8)

- [ ] Symbol-to-page references use the RTWiki page resolver and cannot navigate to arbitrary external schemes.
- [ ] Backlinks are derived from one authoritative relationship source and remain correct through rename, move, delete and permission changes.
- [ ] Supported source/preview symbol mapping has keyboard-accessible selection and an explicit unsupported-grammar fallback.
- [ ] AI actions are user-triggered, permission-aware and use existing RTWiki AI integration where suitable.
- [ ] AI output is parsed/rendered, diffed and previewed before explicit apply; no silent overwrite occurs.
- [ ] Existing source remains unchanged when AI is cancelled, invalid, stale or rejected.

### Optional editable-copy experiment (M9; not a v13 release gate)

- [ ] Conversion capability is documented per diagram family and syntax subset.
- [ ] Unsupported content is visibly flattened or left as Mermaid; it is never falsely described as editable.
- [ ] Conversion creates a separate artifact; original Mermaid source is unchanged.
- [ ] The chosen converter, its transitive dependencies and all assets pass licence review.
- [ ] No production package or schema change is approved without a separate owner decision and ADR.

## 14. Required verification matrix

| Area | Unit/integration | Browser/e2e |
|---|---|---|
| Renderer API and result contract | Required | Required |
| Config isolation and deterministic IDs | Required | Required |
| Every diagram family | Fixture validation | Rich Note + Diagram page |
| Nested diagrams | Depth and failure cases | Visual geometry/source tests |
| Plugins/layouts | Registration, warnings and failure cases | Interaction and layout tests |
| SVG sanitizer | Hostile corpus/fuzz tests | Inserted DOM inspection |
| Resource limits | Every configured limit | Large input/timeout behaviour |
| CodeMirror language service | Extension/provider tests | Keyboard, diagnostics and source mapping |
| Markdown fences | Hydration and cancellation | Preview replacement/scroll tests |
| Render Note/authored preview | Dispatcher integration | Theme, observer and teardown tests |
| Inert File Note preview | Runtime drift | Confirm Mermaid stays ordinary code |
| Export | SVG dimensions and format tests | PNG/SVG/source/text export |
| UI regression | Component tests | Resize, zoom, pan, fullscreen, reorder, autosave |
| Source ↔ preview navigation | Language-service mapping tests | Cursor-to-symbol and symbol-to-source for supported grammars; fallbacks for unsupported types |
| Node search and outline | Search/selection tests | Keyboard navigation, focus, zoom-to-result, large diagram performance |
| Catalogue and import/export | Manifest, format and file tests | Search/category/preview, .mmd import, SVG/PNG/source/text export |
| RTWiki page references (M8) | Resolver, permission and backlink tests | Open page, rename/move/delete, missing target and cross-surface behaviour |
| AI assistance (M8) | Request cancellation, validation and diff tests | Explicit invoke, candidate preview, reject/apply and stale-edit protection |
| Editable-copy experiment (M9) | Converter fidelity/licence checks | Separate artifact round-trip, unsupported-family fallback and original-source preservation |

Do not reduce the acceptance criteria to "SVG exists". The existing tracker already demonstrates why that assertion is insufficient.

## 15. Repository files expected to change during implementation

The precise split can change after M1, but likely application scope includes:

**Renderer/runtime**
- src/web/features/rich-editor/blocks/mermaid-render.ts
- src/web/features/rich-editor/blocks/diagram-render.ts
- src/web/features/rich-editor/blocks/svg-sanitize.ts
- A dedicated Mermaid worker and worker-host adapter if the worker gate passes.
- package.json and bun.lock

**Editor/catalogue**
- src/web/features/rich-editor/insert-blocks.ts
- src/web/features/rich-editor/blocks/diagram-template-catalog.ts
- A shared MermaidSourceEditor and supporting styles/tests.
- src/web/features/rich-editor/blocks/mermaid-block-view.tsx
- src/web/features/visual-pages/mermaid-workspace.tsx

**Surfaces and export**
- src/web/features/rich-editor/blocks/diagram-export.ts
- src/web/features/markdown/markdown-mermaid.ts
- src/web/features/markdown/markdown-mermaid-hydrate.ts
- src/web/features/render-note/render-diagram-hydrate.ts
- Authored HTML preview hydration paths only as needed; do not change the inert runtime without a separate decision.

**Tests/docs**
- Existing Mermaid, diagram, security, Markdown and browser suites listed in section 2.3.
- New v13 fixture corpus, package capability tests, sanitizer tests and performance reports.
- docs/DIAGRAM_TEMPLATE_TRACKER.md
- New/superseding ADRs where required.

No persistence migration is expected. Mermaid source remains plain text in the current Rich Note and Visual Page structures.

**Additional Studio scope expected only after M7 (M8/M9):**
- Existing page-reference/backlink services and their tests, after an implementation audit identifies the actual owner paths.
- Existing AI integration and UI entry points, after confirming supported actions and permission/privacy contracts.
- A dedicated structured reference mapping or persistence change only if a reviewed ADR requires it.
- Any Excalidraw/draw.io adapter, artifact schema or package only after M9 receives explicit GO approval.

Do not assume these paths exist or create parallel services before auditing the current implementation.

## 16. Implementation discipline

1. Follow the repository's established project protocol: plan review first, bounded implementation phases, then a separate verification/audit pass.
2. Do not combine dependency migration, editor redesign, sanitizer rewrite and all diagram templates in one unreviewable change.
3. Keep a green baseline after every phase.
4. Keep the package lock exact and include every optional Mermaid package in the dependency/bundle audit.
5. Preserve old fixtures permanently as compatibility tests.
6. Do not weaken strict security to make a feature pass.
7. Do not make a template visible until its fixture passes.
8. Do not claim an untested surface is supported.
9. Keep the plan and ADR history accurate; correct prior assumptions in new records rather than silently rewriting history.
10. The final audit must be independent from the implementation agent and must inspect the complete changed tree, not just the files named in the original plan.
11. Treat M0–M7 as the core Mermaid v13 release. M8 is a separate RTWiki product increment; M9 is an optional experiment, not a hidden dependency of M0–M7.
12. Before M8, inspect actual page-link/backlink, permissions, search and AI implementations. Reuse them; do not guess file paths or add duplicate infrastructure.
13. Keep diagram source untrusted. Any node-to-page feature must pass through an RTWiki-owned allowlisted resolver and must not require Mermaid loose mode.
14. Any AI-generated or formatted source must be validated and presented as a diff before explicit apply. User-authored source is never silently overwritten.
15. Any Mermaid-to-canvas conversion must create a separate artifact, declare unsupported/lossy conversions and pass dependency/asset licence review. Never replace the original Mermaid source.
16. Do not introduce D2, a full draw.io editor, tldraw, or a second general-purpose canvas as part of the v13 migration.

## 17. Reference material

### Official Mermaid

- [v13.0.0 release](https://github.com/mermaid-js/mermaid/releases/tag/mermaid%4013.0.0)
- [v12 to v13 migration](https://mermaid.js.org/config/migration.html)
- [JavaScript API and render/mount/createMermaid](https://mermaid.js.org/config/usage)
- [Packages and all 34 diagram packages](https://mermaid.js.org/config/packages.html)
- [Plugins and layouts](https://mermaid.js.org/config/plugins.html)
- [CodeMirror/Monaco/LSP editor tooling](https://mermaid.js.org/config/editors.html)
- [Worker rendering and timeout guidance](https://mermaid.js.org/config/web-worker.html)
- [Embedded/nested diagrams](https://mermaid.js.org/syntax/embedded-diagrams.html)
- [JSON and YAML diagrams](https://mermaid.js.org/syntax/json.html)
- [Configuration reference](https://mermaid.js.org/config/schema-docs/config)
- [Mermaid v12 vs v13 output/performance comparison](https://mermaid.js.org/v13/)

### Open-source implementation references

- [Official Mermaid Live Editor](https://github.com/mermaid-js/mermaid-live-editor)
- [Excalidraw](https://github.com/excalidraw/excalidraw) — MIT editor; minimap, keyboard-first flowcharts, search/command palette and export patterns.
- [Mermaid to Excalidraw](https://github.com/excalidraw/mermaid-to-excalidraw) — editable conversion subset; review support matrix and licence at the selected version.
- [draw.io](https://github.com/jgraph/drawio) — Apache-2.0 source with separate asset terms.
- [draw.io Mermaid conversion documentation](https://www.drawio.com/docs/manual/mermaid/) — native shape conversion and regeneration trade-offs.
- [Obsidian Excalidraw plugin](https://github.com/zsviczian/obsidian-excalidraw-plugin) — knowledge-base integration patterns; AGPL-3.0, study UX only.
- [D2](https://github.com/d2lang/d2) — separate text-diagram language, MPL-2.0; future evaluation only.
- [tldraw SDK licence](https://github.com/tldraw/tldraw/blob/main/LICENSE.md) — production use requires an applicable licence key.

### RTWiki architecture/decisions

- [ADR-012: Diagram rendering and sanitisation](docs/adr/ADR-012-diagram-rendering-and-sanitisation.md)
- [ADR-019: One Mermaid page and block](docs/adr/ADR-019-one-mermaid-page-and-block.md)
- [ADR-039: Diagram renderer languages](docs/adr/ADR-039-diagram-renderer-languages.md)
- [ADR-041: Sandboxed diagram hydration](docs/adr/ADR-041-sandboxed-diagram-hydration.md)
- [ADR-042: Render Note diagram hydration](docs/adr/ADR-042-render-note-diagram-hydration.md)
- [ADR-047: Official diagram engines](docs/adr/ADR-047-diagram-official-engines.md)
- [ADR-049: Preview diagram dispatcher](docs/adr/ADR-049-preview-diagram-dispatcher.md)
- [ADR-051: Diagram dark adaptation](docs/adr/ADR-051-diagram-dark-adaptation.md)
- [Diagram block specification](docs/DIAGRAM_BLOCK_SPECIFICATION.md)
- [Diagram template tracker](docs/DIAGRAM_TEMPLATE_TRACKER.md)

---

**Decision requested before implementation:** review this revised direction and approve M0–M7 plus the M1 package-selection spike as the core Mermaid v13 work. M8 remains a separately gated RTWiki product increment; M9 remains optional and requires an explicit GO decision. Do not approve a blind mermaid 12.3.0 → 13.0.0 dependency-only change.
