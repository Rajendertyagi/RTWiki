# RTWiki Diagram Studio — Visual-First Diagram System Plan

| Field | Value |
|---|---|
| Status | Proposed — architecture and implementation plan only |
| Date | 2026-12-18 |
| Revision | 2 — defines the integrated Excalidraw Diagram Studio stack |
| Repository | Rajendertyagi/RTWiki |
| Planning branch | feature/rust-backend-migration |
| Product direction | Visual-first, freeform, editable diagram workspace |
| Primary canvas/editor | Excalidraw React editor, embedded directly in the RTWiki Diagram Studio |
| Source/conversion stack | Mermaid 13 renderer + Mermaid-to-Excalidraw + Excaliplant (PlantUML/DOT) |
| New document model | Versioned RTWiki diagram document containing a native editable scene |
| Change policy | Documentation only. No application implementation or data migration is authorised by this plan. |

## 1. Executive decision

RTWiki should become a **visual-first Diagram Studio**, not just a Mermaid source editor with a larger template list.

The native diagram document should be a collection of independently editable objects: shapes, text, connectors, groups, frames, images, chart primitives and other visual elements. Users should be able to create and modify a diagram with the mouse, keyboard or stylus without writing source code.

Mermaid 13 remains RTWiki's source-rendering engine and source-authoring option. Mermaid-to-Excalidraw converts supported Mermaid diagrams into editable scenes. Excaliplant converts supported PlantUML families and a documented DOT subset into Excalidraw scene JSON. The Excalidraw scene is the canonical representation of new visual diagrams; imported source is retained as provenance and for future source regeneration where supported.

### Product rules

1. **Visual editing is the default.** New diagrams open in the canvas editor. A source editor remains available as an optional advanced mode.
2. **The scene is the source of truth.** Saving a visual edit saves the editable object document, not a screenshot or a generated SVG.
3. **Every imported diagram should become editable.** Prefer semantic conversion into individual objects. Where source semantics cannot be retained, create an editable visual approximation and preserve the original source as an attached import artifact. An image-only fallback must be clearly labelled and offered only when object conversion is unavailable or the user chooses it.
4. **Do not destroy existing diagrams.** Existing Mermaid, PlantUML and Graphviz content continues to open. Conversion is explicit, reversible through the preserved source artifact, and never silently rewrites legacy content.
5. **Use mature open-source editor infrastructure.** Do not build selection, transforms, undo/redo, hit-testing and canvas input from scratch unless the integration spike proves that existing editors cannot meet the requirements.
6. **Make the application durable and offline-first.** Version the document format, persist through RTWiki's existing page/backup model where practical, self-host fonts and icons, and test restore and upgrade paths.
7. **Relax source-rendering restrictions for trusted local diagrams.** HTML labels, click actions, callbacks, rich labels and useful plugins are product features. Keep a separate restricted path only where RTWiki intentionally displays outside content.

### Proposed user experience

A Diagram page opens directly into a full workspace:

- A large infinite canvas with pan, zoom, fit, minimap, grid, guides and snap.
- A left tool/library rail for shapes, connectors, icons, templates and saved components.
- A contextual properties panel for geometry, text, fill, stroke, typography, routing, links and metadata.
- A top bar for undo/redo, layout, arrange, themes, import, export, presentation and AI.
- Optional layers, pages and frames for organising large diagrams.
- A dedicated import/source panel for Mermaid, PlantUML and Graphviz, routed through the correct converter and showing conversion coverage, warnings and fidelity before applying the result.
- Excalidraw is the actual embedded React editor. Excaliplant and Mermaid-to-Excalidraw are conversion services used by the Studio; neither is a second editor or a separate application page.
- A compact embedded preview in Rich Notes, with an action to open the same document in the full Studio.

This is a substantial product direction change. The phases below deliberately separate the canvas decision, data model, editor, conversion and RTWiki integration so that each can be reviewed independently.

## 2. Current RTWiki baseline

The following is the current implementation shape observed in the planning branch. M0 must refresh the exact branch head and rerun the baseline before code changes.

| Area | Current state | Planning consequence |
|---|---|---|
| Rich Note diagram block | src/web/features/rich-editor/blocks/diagram.tsx; BlockNote custom block whose editable content is plain source text | Add a new native visual-document path without breaking existing source blocks |
| Mermaid renderer | src/web/features/rich-editor/blocks/mermaid-render.ts | Retain as a source renderer/import dependency; do not make it the visual document model |
| Shared dispatcher | src/web/features/rich-editor/blocks/diagram-render.ts | Keep one source-render dispatch point for Mermaid, PlantUML and Graphviz |
| SVG sanitiser | src/web/features/rich-editor/blocks/svg-sanitize.ts | Review its current destructive handling of foreignObject and event bindings when enabling rich labels/interactions |
| Diagram export | src/web/features/rich-editor/blocks/diagram-export.ts | Extend beyond copy-SVG/download-PNG |
| Dedicated Diagram page | src/web/features/visual-pages/mermaid-workspace.tsx | Replace the source-first workspace with the full Excalidraw-based Diagram Studio; expose Excaliplant and Mermaid conversion through its import workflow |
| Diagram preview/canvas | src/web/features/visual-pages/diagram-canvas.tsx and diagram-block-card.tsx | Replace source-only card editing with a shared scene editor/viewer |
| Diagram page schema | src/shared/schemas/visual-page-content.ts | Current v1/v2 documents store source strings, language, ordering and optional size |
| Rich Note storage | BlockNote JSON | Add a native visual diagram block or reference to a shared diagram document |
| Current source languages | Mermaid, PlantUML and Graphviz | Preserve all three source paths and add conversion adapters |
| Markdown / preview surfaces | Markdown Mermaid hydration, Render Note hydration and authored HTML preview use host-side dispatch | Render native visual documents consistently; retain source rendering for old fences |
| Inert File Note preview | Deliberately restricted preview runtime | Keep its separate outside-content boundary; do not inline the full editor into it |
| Theme and viewing behaviour | Existing resize, fit, pan, zoom, fullscreen, dark-mode and autosave behaviours | Preserve the useful behaviour while making the actual object scene editable |
| Persistence and backup | Page JSON is stored in the existing SQLite-backed content model; images use the attachment system | Prefer versioned JSON and existing attachment/backup mechanisms before adding tables |

### Important existing contracts

- The dedicated Diagram page currently supports multiple source blocks and autosaves them. Keep the multi-diagram/page organisation, but each block becomes a native scene or a legacy source document.
- Visual page content currently has v1 single-source and v2 multi-block forms. Introduce a new version for native scenes; continue reading v1/v2 without rewriting them on read.
- Rich Note diagrams are stored as part of BlockNote JSON. Existing blocks must remain readable and must not silently turn into unknown blocks.
- The diagram sizing specification distinguishes the saved outer box from transient pan/zoom. Preserve that distinction: object geometry is saved; normal canvas navigation is not accidentally written as document geometry.
- The renderer is shared across source-based surfaces. Do not create three independent Mermaid configurations.
- Accepted ADRs must not be edited in place. Architecture changes require new ADRs that explicitly supersede the affected decisions.

## 3. Open-source product and implementation study

This plan uses the following projects as implementation references. The spike must inspect the exact package versions and licences selected at implementation time.

### 3.1 Excalidraw — primary visual editor

Repository: https://github.com/excalidraw/excalidraw

The React package is MIT-licensed and intended to be embedded in other React applications. It provides an infinite canvas, shape and free-draw tools, arrows, text, image support, shape libraries, undo/redo, zoom/pan and PNG/SVG/clipboard export. Its scene format is versioned JSON, and the editor exposes an imperative API for reading/updating elements and app state. Elements can carry application-owned customData.

Why it is the leading candidate:
- It already solves most of the hard canvas interaction work.
- It embeds into React rather than requiring a remote editor iframe.
- Its file format is portable JSON and can be exported as .excalidraw.
- customData gives RTWiki a place to attach element IDs, page links, import provenance and diagram-specific metadata.
- Its editor and runtime can be bundled locally; fonts must be self-hosted rather than fetched from a CDN.

Limitations to verify:
- Its native drawing model is a whiteboard model, not a full business-diagram semantic model. Professional architecture/UML/network shape libraries, inspector controls, automatic layout and structured chart editing will need RTWiki UI and adapters.
- The default hand-drawn aesthetic must be controllable. Provide clean/straight and professional styles as well as sketch styling.
- Its document schema is Excalidraw-owned. Wrap it in a versioned RTWiki envelope, preserve engine/version metadata and test upgrades. Do not scatter direct imports of Excalidraw types throughout the application.
- The published package's current dependency tree has an open issue concerning Sass as a runtime dependency and a vulnerable transitive braces version. Audit the exact lockfile and resolve/accept the finding deliberately before adoption; do not ignore it merely because the app is local.
- Verify React 19.3.1, Vite, Tauri/WebView, CSS, font loading, offline behaviour, large-scene interaction and autosave compatibility. Bundle size is not an adoption gate.

Official references:
- https://github.com/excalidraw/excalidraw
- https://docs.excalidraw.com/
- https://github.com/excalidraw/excalidraw/blob/master/dev-docs/docs/codebase/json-schema.mdx
- https://github.com/excalidraw/excalidraw/blob/master/dev-docs/docs/%40excalidraw/excalidraw/api/props/props.mdx
- https://github.com/excalidraw/excalidraw/blob/master/dev-docs/docs/%40excalidraw/excalidraw/api/props/excalidraw-api.mdx

### 3.2 Excaliplant — PlantUML and Graphviz-to-Excalidraw converter

Repository: https://github.com/grethel-labs/excaliplant  
Package: https://www.npmjs.com/package/@grethel-labs/excaliplant

Excaliplant is an MIT-licensed JavaScript conversion library, not a canvas editor or page UI. It parses supported PlantUML diagram families and a partial Graphviz DOT grammar, lays them out, and produces Excalidraw scene JSON. RTWiki should load that scene into the same embedded Excalidraw editor used for native diagrams and Mermaid imports. Its SVG/PNG output is an export path, not the editable-document source of truth.

The project currently advertises 29 registered diagram modules, including sequence, timing, activity, class, object, use-case, component, deployment, ER, state, Gantt, mind map, WBS, ArchiMate, DOT and other text/data formats. This is not full PlantUML language parity. Its DOT implementation is a custom partial parser using ELK rather than Graphviz itself; it must not be described as complete Graphviz support. Unsupported syntax must produce diagnostics and a fidelity report, not silently disappear.

Integration requirements:
- Pin a verified published npm version; verify the npm registry version independently from GitHub release tags before installation.
- Test the exact RTWiki runtime. The package declares a Node.js engine requirement, so verify browser/Vite use or choose a supported local execution boundary rather than assuming Bun compatibility.
- Use its clean/straight rendering option for professional technical diagrams; retain sketch styling as an optional visual choice.
- Preserve original PlantUML/DOT source, converter version, diagnostics and fidelity metadata in the RTWiki document envelope.
- Build real fixture coverage for common PlantUML families and DOT constructs. Keep the converter behind the shared Diagram IR/source-adapter boundary.
- Do not claim that visually editable Excalidraw objects remain semantically round-trippable as PlantUML or DOT after arbitrary manual edits.

References:
- https://github.com/grethel-labs/excaliplant
- https://github.com/grethel-labs/excaliplant/blob/main/src/diagrams/index.mjs
- https://github.com/grethel-labs/excaliplant/blob/main/src/diagrams/dot/index.mjs
- https://www.npmjs.com/package/@grethel-labs/excaliplant

### 3.3 Mermaid-to-Excalidraw — Mermaid-to-editable-scene converter

Repository: https://github.com/excalidraw/mermaid-to-excalidraw  
Package: https://www.npmjs.com/package/@excalidraw/mermaid-to-excalidraw

The current v3.6.0 documentation describes editable object conversion for Flowcharts/Swimlanes, Sequence, Class, ER, State, Gantt, Quadrant and Timeline diagrams. Other supported types may be inserted as an image. The v3 converter uses Pele for parsing/layout rather than rendering with Mermaid, so output geometry can differ and some valid Mermaid definitions may not parse identically.

Use it as the initial converter for the families it handles well. Do not describe it as converting all Mermaid v13 diagrams. RTWiki must own the remaining adapters and its own capability/fidelity test matrix.

References:
- https://plus.excalidraw.com/docs/mermaid-to-excalidraw
- https://plus.excalidraw.com/docs/mermaid-to-excalidraw/supported-diagrams
- https://plus.excalidraw.com/docs/mermaid-to-excalidraw/upgrading-from-v2
- https://www.npmjs.com/package/@excalidraw/mermaid-to-excalidraw

### 3.4 React Flow — graph editor alternative

Repository: https://github.com/xyflow/xyflow

React Flow is MIT-licensed and strong for node/edge editors: custom nodes and edges, handles, selection, viewport controls, keyboard shortcuts, minimap, background and efficient node rendering.

Use it as a comparison candidate for architecture graphs, workflows and node-based editors. It does not provide the same general whiteboard/free-draw authoring experience as Excalidraw without additional custom tools.

### 3.5 React Konva / Konva — lower-level canvas alternative

Repository: https://github.com/konvajs/react-konva

React Konva is MIT-licensed and provides a React scene graph with shapes, groups, layers, events and export. It can support highly custom editors, but RTWiki would have to implement much more of the editor itself: selection, transforms, connector binding/routing, keyboard operations, object history, text editing, libraries and document tools.

Keep it as the fallback if Excalidraw's document or rendering model blocks required functionality. Do not select it merely to avoid learning an existing editor API.

### 3.6 draw.io / diagrams.net — interoperability reference

Repository: https://github.com/jgraph/drawio

Its XML format represents pages, layers, shapes, connectors and groups. The standalone desktop application works offline. However, its documented embed mode communicates with the hosted embed.diagrams.net endpoint; that mode is not a local bundled editor integration.

Support .drawio import/export as an interchange target if feasible. Do not make a network-dependent iframe the primary RTWiki editor. Review icon, stencil and template asset terms separately from the source repository licence.

References:
- https://www.drawio.com/docs/reference/file-format/
- https://www.drawio.com/docs/reference/embed-mode/
- https://www.drawio.com/docs/manual/editor/offline/
- https://www.drawio.com/docs/manual/editor/save-file-formats/

### 3.7 tldraw — not the default dependency

tldraw's SDK is source-available but commercially licensed. Its production use requires an active trial, commercial or hobby licence key. A hobby licence may be an option for a personal app, but it is not assumed or treated as an OSI-licensed dependency.

References:
- https://tldraw.dev/sdk-features/license-key
- https://tldraw.dev/community/license

## 4. Recommended target architecture

### 4.1 Product shell

Build an RTWiki-owned Studio shell around the chosen editor engine. The third-party editor supplies canvas interaction primitives; RTWiki owns document lifecycle, navigation, autosave, templates, diagram-specific tools, page references, AI, import/export and theming.

The Studio has these parts:

| Part | Responsibility |
|---|---|
| Studio shell | Header, tool rail, canvas, inspector, layers/pages panel, status and command palette |
| Canvas adapter | Wrap the selected editor engine behind RTWiki-owned APIs |
| Native document model | Versioned RTWiki envelope plus editable scene, assets, imports and references |
| Object/shape library | RTWiki shape families, reusable local libraries, icons and templates |
| Layout service | Automatic layout, connector routing, alignment and distribution |
| Import pipeline | Mermaid-to-Excalidraw and Excaliplant adapters, format detection, parse, preview, conversion, fidelity report and explicit commit |
| Source renderer | Mermaid 13 rendering/configuration through the existing shared dispatcher; independent from source-to-scene converters |
| Export pipeline | Native document, SVG, PNG, PDF, Mermaid/PlantUML/Graphviz where possible and .drawio |
| RTWiki integration | Page embeds, internal links, backlinks, search and existing autosave/revision/backup |
| AI operations | Generate, explain, restructure and edit selected objects through validated scene operations |

Do not let individual page components talk directly to Excalidraw or a second rendering engine. Use one adapter and one document contract.

### 4.2 Canvas engine decision

**Primary approach:** use @excalidraw/excalidraw as the sole visual editor, embedded directly in the dedicated RTWiki Diagram Studio. Excaliplant and @excalidraw/mermaid-to-excalidraw are source converters feeding that editor; they are not separate editor surfaces. D1 is an integration/compatibility gate for this stack, not a broad search for another editor.

The integrated stack must pass:
- React 19.3.1 install/typecheck/build without unresolved duplicate React or peer-dependency problems.
- Vite production build and Tauri/WebView runtime.
- Fully offline startup, including self-hosted fonts, icons and other assets.
- Stable save/restore, undo/redo, image assets, customData and large-scene performance.
- Keyboard/mouse input, touch/pen behaviour and browser zoom.
- Theme integration and acceptable clean/professional rendering.
- Ability to add RTWiki-specific diagram shapes, link actions, object properties and converters without forking the upstream editor.

If Excalidraw has a hard integration blocker, stop and document the exact blocker before proposing a replacement. React-Konva or React Flow are fallback research options only; do not build or embed multiple overlapping editors by default.

### 4.3 Canonical native document

New visual diagrams use a versioned RTWiki envelope. The initial envelope should contain:

- format identifier and schema version;
- selected canvas engine and engine document version;
- editable scene payload;
- stable RTWiki object IDs, with Excalidraw customData used as an adapter field where supported;
- document metadata: title, description, theme, canvas background and optional presentation settings;
- source/import artifacts: original format, original text/file, digest, converter version, import date, fidelity level and warnings;
- RTWiki references: element ID to page ID, optional URL/action metadata and backlinks derivable from those links;
- asset references, with image/file bytes stored through the existing attachment system rather than duplicated as huge inline base64 strings;
- optional pages/frames/layers and their ordering.

The selected engine's scene is the editable visual source of truth. The RTWiki envelope prevents page references, import provenance and app metadata from being coupled to undocumented editor internals.

Do not store a rendered SVG or PNG as the canonical editable scene. Those are derived exports/previews.

### 4.4 Storage, autosave and revisions

Preferred first implementation:
- Dedicated Diagram pages store a new visual-page content version in the existing page content column.
- Rich Note diagrams use a new native visual block or a stable reference to a stored diagram document. Decide between inline JSON and a shared document reference during D2 after measuring page size, BlockNote behaviour and existing API contracts.
- Image binaries use the attachment repository and existing backup path.
- Save through RTWiki's existing version/CAS and autosave conventions. Do not create a second independent save loop inside the editor.
- Debounce frequent onChange events, snapshot immutable document state, prevent stale saves from overwriting newer edits, flush when navigating away and expose a visible save state.
- Keep editor undo/redo history separate from persisted page revisions. The undo stack is immediate interaction history; page revision/backup is long-term recovery.
- Add crash-recovery draft handling for unsaved edits if it can be implemented without fighting the existing autosave controller.
- Include all document JSON and binary assets in the existing backup/restore model.

Avoid adding a new SQL table until D2 proves that page JSON and BlockNote block storage cannot meet the size, query and reuse requirements. If a new table is needed, add ownership, revision/CAS, delete/restore and backup rules in a separate ADR.

### 4.5 Legacy compatibility

- Continue reading visual-page content v1 and v2 exactly as today.
- Continue reading existing BlockNote diagram and legacy mindMap blocks.
- Existing Mermaid, PlantUML and Graphviz sources keep rendering through the current dispatcher until converted.
- Add an explicit Convert to editable diagram action. Show a conversion preview and fidelity report before saving.
- Preserve the original source in the native document's import-artifact section. It must remain possible to inspect/copy/download it after conversion.
- Do not automatically convert all stored diagrams on application startup or on page read.
- Do not delete the legacy source renderer, Markdown fence support or host preview integration as part of the canvas migration.
- A legacy source diagram may remain source-native indefinitely; compatibility is not a forced migration.

## 5. Feature scope

The plan aims for a capable personal desktop diagramming application. These features are the target product, not a request to implement every tool in one commit.

### 5.1 Core canvas and object editing

- Infinite canvas, smooth pan/zoom, fit selection, fit page, actual size and minimap.
- Pointer, touch and stylus input; mouse-wheel zoom and space/hand pan.
- Select, multi-select, box/lasso select, move, resize, rotate, duplicate, delete and copy/paste.
- Undo/redo, keyboard shortcuts, command palette and contextual menus.
- Shapes: rectangle, rounded rectangle, ellipse, diamond, polygon, line, freehand, text, sticky note, image, frame, container and common flowchart/UML/network symbols.
- Connectors: straight, elbow/orthogonal, curved and free path; arrowheads, line styles, labels, anchor/port binding and automatic rerouting.
- Group/ungroup, lock/unlock, hide/show, reorder front/back and group hierarchy.
- Grid, snap-to-grid, snap-to-object, alignment guides, equal spacing and distribute.
- Layers with rename, reorder, visibility, lock and opacity; frames or pages for splitting a large drawing into sections.
- Resize handles and property inspector with fill, stroke, width, opacity, radius, shadows, fonts, alignment, label position and connector options.
- Text editing with multiline, rich formatting, links, lists and optional math.
- Local image upload, crop/resize and attachment-backed storage.
- Theme presets: clean/professional, monochrome, high-contrast, colorful, dark and hand-drawn. Hand-drawn is a choice, not the only visual style.
- Object-level metadata: IDs, title/description, tags, source trace, page links, tooltips and custom action.
- Duplicate/reuse elements and save reusable components/libraries.

### 5.2 Diagram-specific tools

Provide higher-level tools built from the same editable objects:

- Flowcharts, decision trees and process maps.
- Architecture, infrastructure, cloud, network and deployment diagrams.
- UML class, sequence, state, activity, component and use-case diagrams.
- ER diagrams with table fields, keys, relationship cardinality and connector rules.
- Swimlanes and cross-functional process diagrams.
- Mind maps, concept maps and org charts.
- Timelines, Gantt charts and roadmaps.
- Kanban boards and event-model diagrams.
- Requirement and dependency maps.
- Data-flow and Sankey diagrams.
- Pie, XY, quadrant, radar, treemap, Venn and other chart-like diagrams.
- Packet, tree view, C4, Wardley and other Mermaid families.
- Custom icon packs and common infrastructure/device/people/UI shapes.

Where a structure has meaningful data (for example a Gantt task or chart series), keep that data in object metadata so the properties panel can edit it. Do not flatten a chart into hundreds of unrelated line fragments when a group of editable data-driven objects will do.

### 5.3 Automatic layout and routing

Provide optional layout actions without removing manual control:
- Hierarchical/layered, left-to-right, top-to-bottom and radial layouts.
- Tree, mind-map, force-directed and swimlane layouts.
- Orthogonal connector routing, anchor selection and avoidance of node bodies.
- Align, distribute, tidy, equalise spacing and normalise node sizes.
- Auto-fit group/frame/page after layout.
- Preview the proposed layout before applying it, with undo available.
- Preserve user-pinned positions when the layout algorithm supports them.

Evaluate ELK and other proven layout libraries in D1/D4. Pin exact versions and test browser/WebView behaviour.

### 5.4 Studio productivity

- Search the current diagram by text and jump/zoom to matching objects.
- Search the entire wiki's diagram titles, text labels, tags and referenced pages.
- Symbol/object outline with keyboard navigation.
- Categorised, searchable templates with meaningful starter diagrams, not a long flat toolbar.
- Reusable local shape libraries and user-created templates.
- Diagram pages can contain multiple scenes or frames; make large diagrams manageable.
- Clean presentation mode, frame/slide navigation, print layout and high-resolution export.
- Clipboard support for object groups, SVG, image and supported source snippets.
- Import/export progress, validation errors, conversion warnings and recoverable failure states.
- Optional automatic layout recommendations and a readable-diagram check for overlaps, clipped text and connector collisions.

### 5.5 Rich labels, links and interactions

- Rich text labels, inline emphasis, line breaks, lists, code, equations and images where the canvas engine supports them.
- Internal links from objects to RTWiki pages, notes and other diagrams.
- External links and configurable click actions.
- Tooltips, hover details, expandable/collapsible groups and sequence/flow interactions.
- Local icon packs, math rendering and optional hand-drawn styling.
- RTWiki-owned custom actions such as open page, open diagram, search page, copy ID or run a user-defined action.
- Advanced callback/script extension points for trusted local documents, with clear ownership and no assumption that arbitrary JavaScript is portable to Mermaid/PlantUML/Graphviz exports.

### 5.6 AI assistant

Integrate with the existing RTWiki AI/provider system rather than adding a second provider layer.

Actions:
- Generate a complete diagram from a prompt or selected note content.
- Convert selected note paragraphs into a flowchart, architecture diagram, ER model, sequence diagram or mind map.
- Explain the whole diagram or a selected group.
- Rename, group, recolour or reorganise selected objects.
- Add missing steps, branches, relationships or infrastructure elements.
- Simplify a crowded diagram, improve spacing and recommend a layout.
- Generate Mermaid/PlantUML/Graphviz source from a visual diagram when a supported exporter exists.
- Read the current diagram and linked wiki pages as context, respecting existing AI permissions and data-selection rules.

AI should edit through validated scene operations (add/update/delete/move/group/connect), not by returning arbitrary HTML that replaces the canvas. Show a preview or diff, allow selective apply, support undo and protect newer concurrent edits from stale AI results.

### 5.7 Import and export

Import:
- .excalidraw and supported Excalidraw JSON.
- Mermaid source and Mermaid code fences.
- PlantUML source.
- Graphviz DOT source.
- .drawio XML and, where feasible, embedded diagram data from draw.io SVG/PNG.
- SVG as an editable vector import where object decomposition is supported; otherwise a grouped image with an explicit label.
- PNG/JPEG/WebP/SVG assets according to RTWiki attachment rules.
- Future D2 or other formats through adapters; do not add a new text language during the initial canvas foundation without a demonstrated need.

Export:
- Native RTWiki diagram document.
- .excalidraw JSON.
- SVG and PNG at configurable scale/dimensions, including transparent background.
- PDF and print-ready pages.
- Mermaid, PlantUML, Graphviz and .drawio where the scene can be represented by the target format.
- Source/artifact bundle containing the editable document, original imported source and linked assets.
- Frame-based slides/PDF; PPTX only if a reliable offline exporter is proven.

Round-trip exporters must report unsupported objects and lossy conversions. Do not silently discard content to produce a source file.

## 6. Source conversion strategy

### 6.1 Intermediate representation

Create a converter layer that turns each source format into a neutral Diagram IR before building canvas objects. The IR should represent:
- nodes, ports, edges, labels and endpoint relationships;
- groups, containers, subgraphs, lanes and nested regions;
- shape family, geometry, style, theme and connector type;
- sequence participants, messages, activation ranges and ordering;
- time ranges, tasks, dependencies and milestones;
- charts, axes, series, values, labels and visual encodings;
- entities, attributes, keys, cardinality and relationship direction;
- annotations, links, formulas, icons, metadata and warnings.

The native editor scene is then produced from the IR using one converter. This keeps source parsers separate from canvas objects and makes future import formats possible without duplicating editor code.

### 6.2 Mermaid coverage

The target is **all Mermaid v13 first-party diagram package families**, not only the subset supported by the existing Excalidraw converter.

Use @excalidraw/mermaid-to-excalidraw as the first adapter for its supported families. Build RTWiki adapters for the remaining Mermaid v13 families and syntax/features it does not preserve. Use package capability metadata and real fixtures rather than assumptions based on the diagram header. This converter is separate from the Mermaid 13 source renderer: test both independently because parser/rendering support does not guarantee editable conversion support.

Each type must have:
- A practical source fixture, not a header-only example.
- An editable-object conversion test.
- A visual fidelity test against the official Mermaid render.
- A report of source semantics retained, approximated or not represented.
- A round-trip/export test where the target format can express it.

If a diagram family is data-oriented, create editable chart primitives and retain the underlying data. If it is a specialised graph, produce individually editable nodes/connectors. The last-resort image fallback must be explicit and user-visible; it does not count as full editable coverage.

### 6.3 PlantUML and Graphviz conversion through Excaliplant

Excaliplant is the primary third-party adapter for PlantUML and supported DOT input. Its result is converted into the common Diagram IR/Excalidraw document boundary and opened in the same Diagram Studio editor. Do not add a second PlantUML or Graphviz visual editor.

Use Excaliplant first for its implemented diagram modules and supported DOT subset. Add RTWiki-owned IR adapters only where the fixture corpus demonstrates a worthwhile gap. Keep the existing PlantUML/Graphviz renderers for source previews and legacy/source-based surfaces. These rendering paths do not imply that every source feature can be imported as editable objects.

For every imported document, preserve the original text, detected family, converter version, diagnostics, fidelity rating and unsupported constructs. The importer must distinguish full object conversion, structured approximation, and image/vector fallback. A partial DOT parser must never be labelled as full Graphviz support.

### 6.5 Bidirectional source workflow

The visual scene remains canonical after conversion. The source panel is an import artifact unless a matching exporter supports the current scene.

- If the visual objects still map to a supported source subset, offer Generate/Refresh source.
- If manual edits introduce unsupported objects, mark the source as out-of-sync instead of silently regenerating it.
- Preserve the original source byte-for-byte in the import record.
- Show a conversion report explaining lost semantics, flattened elements and unsupported objects.
- Re-importing source creates a preview/new scene or an explicit replacement operation; it never overwrites the current scene without confirmation.

## 7. Mermaid v13 and relaxed trusted-local rendering

Mermaid remains important for interoperability and the existing source-based documents. Its v13 upgrade is retained, but it is no longer the main product architecture.

### Default local authoring profile

For diagrams created and edited inside the local RTWiki desktop application, support the richer trusted-local feature set:
- Mermaid v13 exact-pinned package set after a compatibility spike.
- securityLevel set to loose where required by Mermaid interactions.
- Register the official interactions plugin for click callbacks and sequence menus.
- Enable the HTML-label plugin and the required browser DOM mounting path.
- Support registered RTWiki callbacks/actions, node hyperlinks, tooltips and rich labels.
- Evaluate math, local icon packs, hand-drawn styling and optional layout plugins.
- Allow local images and other useful label content where the feature can be rendered and exported reliably.

Do not keep strict-only restrictions as a product rule for trusted local diagrams. The goal is to expose useful functionality, not silently strip supported features.

### Rendering integration requirements

- Refactor the current sanitizer/normalizer so it does not delete features that the trusted profile intentionally enables. In particular, do not remove every foreignObject or strip required callback bindings after Mermaid renders them.
- Treat HTML labels as HTML: define the exact mounting/sanitising boundary and test actual DOM output. The official plugin's supported requirements must be followed.
- Call Mermaid's binding function at the correct point after the output is mounted. Verify links/callbacks still work after theme changes, preview hydration and DOM moves.
- Keep the render dispatcher as the source-render entry point; do not add Mermaid configuration to React components.
- Add profile-aware output handling: trusted interactive authoring for local documents and a restricted/static renderer only for surfaces that deliberately display outside or inert content.
- Do not force the full editor runtime into the inert File Note preview. It can keep source as code or show an exported static representation.
- Preserve a user-visible way to disable interactions for a particular document when the user needs a static export or a portable preview.

### Source-language capabilities

The v13 spike must re-check current package/tag availability and exact compatible versions. Test:
- All package families and existing legacy sources.
- HTML labels and the HTML-label plugin in the actual RTWiki WebView.
- Click callbacks, links, tooltips, sequence menus and interaction binding.
- Math, icons, themes, layouts, embedded diagrams and JSON/YAML beta status.
- SVG and PNG export with labels, styles and links intact.
- Theme changes, multiple diagrams, concurrent renders and cleanup.
- Offline operation with fonts, icon packs and optional plugins locally available.

References:
- https://mermaid.js.org/config/usage.html
- https://mermaid.js.org/config/migration.html
- https://mermaid.js.org/config/plugins.html
- https://mermaid.js.org/config/packages.html
- https://mermaid.js.org/syntax/embedded-diagrams.html
- https://mermaid.js.org/syntax/json.html
- https://mermaid.js.org/config/editors.html

## 8. RTWiki integration

### Dedicated Diagram Studio page

- Make the existing Diagram page route the dedicated, full-page Excalidraw Studio. This is the primary standalone diagram-authoring experience, not a small Mermaid preview or a wrapper around another website.
- Embed the Excalidraw React editor directly in the RTWiki React application; no iframe, remote draw.io service or separate application window.
- Excaliplant is used from the Studio's PlantUML/Graphviz import flow. Mermaid-to-Excalidraw is used from its Mermaid import flow. Both load editable scene data into the same Excalidraw canvas.
- Provide New, Open, Import, Convert, Save, Export and Open-in-Note actions from the same Studio shell.
- Keep one Diagram page type. A mind map is a template/tool, not a separate page type.
- Support multiple scenes or pages within a Diagram document, with a navigator and an optional multi-block mode for related diagrams.
- Preserve existing page tree, tabs, selection, rename, move, trash, restore and revision semantics.
- Reuse the existing page autosave controller and version checks.
- Add a page overview/thumbnail that does not load the entire editor into the tree.

### Rich Notes

- Existing source-based diagram blocks continue to render and open in source mode.
- Add a native visual diagram block with a compact preview and Open in Studio.
- Support creating a diagram inline and expanding it to the full editor.
- Support links/embeds to a Diagram page so a single diagram can be reused without duplicate copies.
- Make conversion explicit and keep old blocks readable.

### Wiki links, backlinks and search

- Allow any visual object to link to a page or another diagram through a stable RTWiki page ID.
- Selecting a linked object opens the page using the normal RTWiki navigation.
- Derive backlinks from one authoritative relationship source; do not create a second independent backlink count system.
- Index object text, document title, tags and linked page titles so the existing search can find diagrams and objects.
- Handle rename, move, trash, restore and permanent delete according to the existing page identity contract.

### Assets and libraries

- Use existing attachments for image bytes and include them in database backup/restore.
- Add a user-managed library of shapes, diagrams, icons and templates stored locally.
- Allow import/export of libraries. Validate file sizes and provide recovery from a damaged library.
- Self-host editor fonts and icons. Startup and editing must work without internet access.

## 9. Phased implementation roadmap

Each phase has its own deliverables, tests and independent gate. Do not bundle the entire product into one large implementation change.

### Phase D0 — Current-state audit and baseline

**Work**
- Confirm the exact branch HEAD and inspect the full current tree before implementation.
- Re-audit the Rich Note diagram block, Diagram page, shared renderer, sanitiser, page schemas, autosave/CAS, page revisions, attachments, backup/restore, search, links/backlinks and desktop WebView.
- Re-run current unit, integration, browser, visual, lifecycle, build and documentation checks.
- Save screenshots/fixtures for existing diagram types, themes, resizing, fullscreen, Markdown, Render Note and authored HTML preview.
- Record cold/warm source-render times, representative scene sizes, editor responsiveness and save timings. Do not use bundle size as a product or adoption gate.
- Build a representative import corpus for Mermaid, PlantUML and Graphviz from real current usage.
- Identify every ADR and documentation claim that would be superseded by visual-first editing.

**Deliverables**
- Current implementation audit with exact file/line references.
- Green test baseline and visual fixture corpus.
- Persistence, API, backup and page-revision map.
- Dependency/runtime constraints report.

**Gate**
- No implementation until the baseline is reproducible and the actual save/restore contracts are understood.

### Phase D1 — Integrated editor/converter runtime spike

**Work**
- Integrate @excalidraw/excalidraw directly into a throwaway RTWiki route using the actual React 19.3.1/Vite/Tauri stack.
- Verify customData, scene import/export, React lifecycle, fonts/assets, clean styling, custom shapes, keyboard integration, resizing and embedded editor sizing.
- Integrate @grethel-labs/excaliplant and verify its actual runtime compatibility, PlantUML parsing, DOT subset, clean rendering and returned Excalidraw scene format.
- Integrate @excalidraw/mermaid-to-excalidraw and test its supported Mermaid families against RTWiki fixtures.
- Test representative small, medium and large scenes, image-heavy documents, text-heavy nodes, many connectors and groups for editing responsiveness and correct serialization.
- Test offline launch, import, edit, save, export and restart with network access disabled.
- Verify exact published package versions, licences and required runtime dependencies. Do not use bundle size as an adoption gate.
- Confirm all three components feed the same Excalidraw editor and the same RTWiki document envelope; record any unsupported syntax and runtime blockers.

**Deliverables**
- Excalidraw + Excaliplant + Mermaid-to-Excalidraw integration spike.
- Runnable dedicated-page prototype with all three import/edit paths.
- Runtime, licence and conversion-fidelity report.
- Confirmed native document storage envelope and converter adapter boundaries.

**Gate**
- Excalidraw mounts directly in RTWiki, and Mermaid/PlantUML/DOT imports that pass the documented converter subset load as editable objects in that same editor. Save/restore, offline operation and core interaction work. Any unsupported family or runtime incompatibility is documented before D2; do not pretend partial conversion is complete.

### Phase D2 — Native document contract and persistence

**Work**
- Define the RTWiki diagram document envelope and runtime validators.
- Add a new visual-page content version for editable scenes while preserving v1/v2 readers.
- Decide how Rich Note visual blocks store inline scene JSON or stable document references.
- Define stable object IDs, element customData contract, assets, source artifacts, links, page/frame/layer metadata and unknown-version behaviour.
- Use existing attachment storage for binary assets.
- Extend the current API with stable document IDs and version/CAS semantics where required; do not rely only on traversal indices for long-lived object identity.
- Add page revision, autosave, backup/restore, trash/restore and deletion handling.
- Add import provenance and a source-preservation contract.

**Deliverables**
- Versioned schema and serialization/deserialization layer.
- Read compatibility tests for existing v1/v2 and BlockNote data.
- Save/CAS/restore/backup implementation plan and ADR.
- Test fixtures for old and new documents.

**Gate**
- Existing pages remain byte-preserved until an explicit save/conversion. New scenes survive restart, backup/restore and version conflict handling. Unsupported future versions fail visibly without destroying data.

### Phase D3 — Canvas shell and core editing

**Work**
- Build the dedicated full-page RTWiki Diagram Studio shell around Excalidraw.
- Make Excalidraw the primary canvas for new Diagram pages; implement the core editing toolset in section 5.1.
- Add selection, multi-selection, transforms, grouping, keyboard shortcuts, copy/paste, object inspector, undo/redo, zoom/fit, minimap and responsive layout.
- Add RTWiki theme integration and self-hosted fonts/assets.
- Add save status, debounced autosave, stale-save rejection and navigation flush.
- Preserve native editor undo/redo and connect app-level undo/redo to a consistent command surface.
- Add basic accessibility and keyboard-only operation.

**Deliverables**
- One working native canvas editor.
- The dedicated Diagram page opens directly into the native Excalidraw editing experience; a new page creates a native visual scene.
- Stable scene persistence and restore.
- Browser/e2e regression suite for editing and save lifecycle.

**Gate**
- Users can create, edit, save, close, reopen and export a fully visual scene with independent editable objects. No screenshot-only or SVG-only implementation qualifies.

### Phase D4 — Diagram tools, libraries and automatic layout

**Work**
- Add professional diagram shape libraries and reusable local components.
- Add domain-aware connectors/ports, labels, groups/containers and route styles.
- Add layout engine adapters and the layout algorithms in section 5.3.
- Add diagram-specific editors for UML, ER, sequence, swimlane, mind map, Gantt, timeline, architecture and charts.
- Add chart data metadata/editing so chart objects remain meaningful after manual edits.
- Add snap/alignment/distribution, shape inspector improvements, object outline and search/focus.
- Add clean/professional, monochrome, colorful, dark and hand-drawn theme presets.

**Deliverables**
- Useful shape/template libraries.
- Layout and routing service.
- Diagram-family editing test fixtures.
- Documented object metadata and custom shape extension contract.

**Gate**
- All included object families are individually editable, survive save/restore, preserve connectors and labels and work across themes. Automatic layout never silently removes manual content.

### Phase D5 — Source import and editable conversion

**Work**
- Implement the Diagram IR and source adapter contract.
- Integrate @excalidraw/mermaid-to-excalidraw for the Mermaid families it can convert reliably.
- Integrate @grethel-labs/excaliplant for its implemented PlantUML families and supported DOT grammar; load returned Excalidraw JSON into the same Studio canvas.
- Add RTWiki-owned Diagram IR adapters for remaining Mermaid v13 families and high-value PlantUML/DOT gaps based on the fixture corpus.
- Add .drawio XML import/export if it passes the offline and fidelity tests.
- Add SVG vector decomposition where useful; clearly distinguish independently editable paths from a flattened image.
- Add a preview/compare screen, object-count/fidelity report and explicit commit.
- Preserve original source and warnings in every imported document.
- Add conversion tests for shapes, labels, edges, layout, nested groups, styles, links and unsupported constructs.

**Deliverables**
- Import adapters and converter matrix.
- Editable conversion coverage for every Mermaid v13 type.
- Excaliplant PlantUML-family and DOT-subset support matrix, including known unsupported syntax.
- Import preview and loss-report UX.

**Gate**
- Every Mermaid package type has a positive import fixture producing editable objects or a clearly documented structured approximation. Image-only fallback does not count as complete editable coverage. Original source is always preserved.

### Phase D6 — Mermaid v13 and advanced source rendering

**Work**
- Upgrade the existing shared source-rendering path to the verified Mermaid v13 package set.
- Keep Mermaid 13 rendering and Mermaid-to-Excalidraw conversion as separate adapters with separate compatibility/fidelity tests.
- Wire source editing/preview in the Diagram Studio to the same document/import workflow without making source text the canonical visual scene.
- Add trusted-local rendering profile with loose interactions and HTML labels as described in section 7.
- Register selected plugins and layouts lazily; compare mermaid and mermaid-max before choosing.
- Add source editor with official Mermaid language service/CodeMirror for users who want source mode.
- Add diagnostics, autocomplete, folding, source mapping and warnings where supported.
- Preserve a last-valid source preview and show when it is stale.
- Ensure SVG/PNG exports preserve labels, links and interaction-independent appearance.

**Deliverables**
- Exact-pinned Mermaid v13 source renderer.
- Trusted-local label and interaction features.
- Source editor and diagnostics.
- Updated compatibility and security/trust-profile ADRs.

**Gate**
- Legacy sources remain readable; supported interactions and HTML labels work in the actual app; callbacks bind after mount; no feature is stripped by sanitisation or lost during export. The visual scene remains the canonical new authoring format.

### Phase D7 — RTWiki page, note and knowledge integration

**Work**
- Complete cross-surface integration of the dedicated Diagram Studio already introduced in D3.
- Add the native visual block and Open in Studio flow for Rich Notes.
- Add embed/reference semantics and thumbnails.
- Add page-to-object and object-to-page references using stable page IDs.
- Integrate backlinks and search through the current authoritative page mechanisms.
- Make rename/move/trash/restore/revision/backup behaviour correct.
- Keep Markdown and Render Note source render paths working; add native visual preview hydration where appropriate.
- Keep the inert File Note preview's existing trust boundary and use static exports there where required.

**Deliverables**
- Visual diagrams work in standalone pages and Rich Notes.
- Internal object links and backlinks.
- Updated search extraction and preview behaviours.
- Cross-surface lifecycle tests and superseding ADRs.

**Gate**
- The same native scene appears consistently in the Studio and its embedded preview. Page operations do not orphan visual documents, links or assets.

### Phase D8 — AI-assisted visual editing

**Work**
- Audit and reuse existing RTWiki AI/provider tools.
- Add generation from prompt/selected page text.
- Add diagram explanation and selected-object explanation.
- Add object-level edits (rename, connect, group, style, align, add/remove) as structured operations.
- Add layout/simplification suggestions and source export generation.
- Show operation preview, affected-object list and explicit apply/reject; preserve undo.
- Add cancellation, provider errors, stale-state and malformed-operation handling.

**Deliverables**
- AI assistant in Studio with explicit, reversible scene changes.
- Tests for safe operation validation and stale scene conflict.
- Updated AI tool descriptions/contracts only where required.

**Gate**
- AI cannot silently replace the entire diagram. Every operation validates against the native document schema and applies only to the scene version the user reviewed.

### Phase D9 — Export, presentation and library workflows

**Work**
- Add SVG, PNG, PDF and print exports with transparent/background options and configurable scale.
- Add native RTWiki and .excalidraw export/import.
- Add Mermaid/PlantUML/Graphviz/.drawio export where representable, with loss reports.
- Add frame-based presentation/slide mode and ordered PDF export.
- Add templates, component libraries, library import/export and diagram thumbnails.
- Add global diagram/object search and reusable cross-page components.

**Deliverables**
- Reliable export/import workflows and user library.
- Presentation mode and print layout.
- Export fidelity tests and documentation.

**Gate**
- Exported assets are not clipped, labels are readable, and unsupported source conversions are reported before output. Native files round-trip.

### Phase D10 — Performance, reliability and independent audit

**Work**
- Stress-test large diagrams, many objects, complex paths, thousands of edges, images and multiple open pages.
- Profile input latency, object rendering, selection, layout, serialization, autosave and memory use.
- Add spatial indexing/virtualisation only where measurements require it.
- Move expensive import, parsing and layout work to workers if supported and beneficial.
- Test cancellation, stale render/import results, editor unmount/remount and memory cleanup.
- Test database backup/restore, app upgrade, scene schema migration and attachment retention.
- Run unit, integration, browser, visual, accessibility, lifecycle, build and full verification suites.
- Compare results against D0 baseline and perform a separate independent audit of the entire diff.

**Deliverables**
- Performance report and regression thresholds.
- Migration/backup verification report.
- Updated architecture and ADRs.
- Independent final audit and implementation closeout.

**Gate**
- No data loss, no broken legacy sources, no unexplained render regressions, acceptable performance under the agreed stress corpus and all acceptance criteria met.

## 10. Acceptance criteria

### Product direction
- [ ] New Diagram documents are visual-first and use editable objects as the canonical scene.
- [ ] Source editors remain optional interoperability tools, not the required authoring path.
- [ ] Excalidraw is embedded directly as the sole primary visual editor; D1 verifies the actual RTWiki integration.
- [ ] Excaliplant and Mermaid-to-Excalidraw feed editable scenes into that same editor rather than introducing second editor surfaces.
- [ ] The document format is versioned, portable and included in backup/restore.

### Editing
- [ ] Shapes, text, images, groups, frames and connectors are individually editable.
- [ ] Multi-select, transforms, keyboard shortcuts, undo/redo, copy/paste and properties work.
- [ ] Grid, snap, guides, alignment, distribution, layers and minimap work.
- [ ] Clean/professional and hand-drawn styles are available.
- [ ] Layout and connector routing are optional, repeatable and undoable.
- [ ] Domain-specific object groups retain editable metadata where appropriate.

### Conversion and compatibility
- [ ] All Mermaid v13 package families have editable object import fixtures.
- [ ] Excaliplant converts its documented PlantUML families and supported DOT subset into editable Excalidraw elements; unsupported syntax is reported accurately.
- [ ] PlantUML and Graphviz source documents remain readable; their conversion coverage is explicit and tested.
- [ ] Source and conversion provenance is preserved.
- [ ] Existing visual page v1/v2 and legacy BlockNote blocks still load without forced migration.
- [ ] Import preview shows warnings, loss and image fallbacks before commit.
- [ ] Source export reports unsupported objects and never silently discards them.

### Rich source features
- [ ] Trusted local Mermaid mode supports HTML labels and required interaction/callback plugins.
- [ ] Callback bindings survive mount, update, theme changes and preview hydration.
- [ ] Source preview/export retains rich labels and styles.
- [ ] The sanitizer/normalizer no longer strips supported trusted-local features by default.
- [ ] Restricted/static preview remains available where the surface is intentionally inert.

### RTWiki integration and durability
- [ ] Diagram pages and Rich Note visual blocks use the same native document contract.
- [ ] Autosave, CAS, revision, backup, restore, trash and restore flows preserve documents/assets.
- [ ] Page references/backlinks/search use stable RTWiki page identities.
- [ ] Fonts, icon packs and editor assets work offline.
- [ ] App restart and upgrade do not corrupt the scene or lose its imported source.

### AI and exports
- [ ] AI edits are structured, validated, previewed and reversible.
- [ ] SVG, PNG, PDF and native scene exports are tested for clipping and fidelity.
- [ ] Mermaid/PlantUML/Graphviz/.drawio exports disclose lossy conversions.
- [ ] Presentation frames export in the intended order.

## 11. Verification matrix

| Area | Unit/integration | Browser/e2e |
|---|---|---|
| Canvas engine adapter | API, schema and lifecycle | React/Tauri mount, resize, unmount, theme |
| Native document schema | v1/v2/v3 read/write, unknown version | Save/reopen, backup/restore |
| Object editing | geometry, transforms, grouping, connectors | pointer, keyboard, copy/paste, undo/redo |
| Large canvas | spatial/layout/serialization | large-scene responsiveness, memory |
| Autosave/CAS | sequencing, stale versions, cancellation | navigate/save/reopen, conflict recovery |
| Conversion | each source-family adapter | imported scene geometry, labels, styles and fidelity |
| Mermaid v13 | API, plugins, callbacks, limits | HTML labels, click actions, sequence menus, export |
| Page references | resolver, backlinks, lifecycle | navigate, rename, move, trash, restore |
| Rich Note integration | block serialization and parsing | embedded preview and Open in Studio |
| Assets | attachment references, retention | image import, export and offline load |
| AI | operation schema, version check, cancel | preview, apply, reject, undo |
| Export | SVG/PNG/PDF/source unit tests | dimensions, transparency, print and round-trip |
| Accessibility | keyboard/action semantics | keyboard-only editing, focus and screen reader |
| Offline | asset and package manifest checks | app launch/edit/export without network |

Do not accept a test that only asserts that an SVG or canvas element exists. Tests must inspect object count, labels, geometry, connectors, persistence and actual editability.

## 12. Expected implementation areas

The exact file split is determined after D0/D1. Expected areas include:

**Existing diagram/source modules**
- src/web/features/rich-editor/blocks/diagram.tsx
- src/web/features/rich-editor/blocks/mermaid-render.ts
- src/web/features/rich-editor/blocks/diagram-render.ts
- src/web/features/rich-editor/blocks/svg-sanitize.ts
- src/web/features/rich-editor/blocks/diagram-export.ts
- src/web/features/rich-editor/insert-blocks.ts
- src/web/features/rich-editor/blocks/diagram-template-catalog.ts

**Existing visual page modules**
- src/web/features/visual-pages/mermaid-workspace.tsx
- src/web/features/visual-pages/diagram-canvas.tsx
- src/web/features/visual-pages/diagram-block-card.tsx
- src/web/features/visual-pages/diagram-toolbar.tsx
- src/shared/schemas/visual-page-content.ts

**New modules likely required**
- Diagram Studio shell and canvas adapter.
- RTWiki native diagram document schema and migrations.
- Diagram IR and source adapter registry.
- Mermaid-to-Excalidraw, Excaliplant PlantUML/DOT and remaining Mermaid/PlantUML/Graphviz/.drawio import/export adapters.
- Object library, layout service and connector routing.
- Asset adapter and stable object/page-link resolver.
- Scene serialization, autosave and recovery bridge.
- AI diagram operations and validation layer.

**Tests/docs**
- Existing Mermaid, source renderer, visual page, BlockNote, diagram export, Markdown, Render Note and authored preview suites.
- New native-scene, object editing, converter coverage, data migration, backup/restore, performance and accessibility suites.
- New/superseding ADRs for canvas engine, native document model, trusted Mermaid rendering and source conversion.
- Update docs/DIAGRAM_BLOCK_SPECIFICATION.md and docs/ARCHITECTURE.md only after implementation contracts are real.

Do not create every listed module before the engine and data model decisions have passed their gates.

## 13. Architecture and implementation discipline

1. The primary product is a visual editor. Do not optimise the roadmap around preserving Mermaid as the canonical model.
2. The native editable scene is the source of truth for new diagrams; original source is retained as an import artifact.
3. All imports must use a format adapter and the shared Diagram IR. Do not build a one-off converter inside a React component.
4. Full editable import means independently selectable/editable scene objects, not an SVG image placed on the canvas.
5. Source-to-scene conversion can be lossy semantically. Preserve the original source and display the loss report.
6. Do not automatically convert existing documents or rewrite their source on read.
7. Use the selected canvas library through one RTWiki adapter. Keep third-party editor types behind that boundary.
8. Use the existing page save/revision/backup and attachment systems unless an audited limitation justifies a new persistence layer.
9. Keep UI interactions responsive. Debounce persistence, avoid re-rendering the entire canvas on every pointer movement, and measure before adding workers or virtualisation.
10. Relaxed Mermaid features are enabled for trusted local documents. Do not strip HTML labels or callbacks as a blanket policy.
11. Keep the inert outside-content preview separate from the trusted local Studio.
12. Pin dependencies exactly and audit licence, React peer requirements, WebView support, offline assets and transitive dependency health.
13. Never edit accepted ADRs in place. Supersede them with explicit rationale and migration/compatibility rules.
14. Every phase ends with a separate review of the actual diff and its acceptance gate.
15. The implementation agent and final auditor must be independent. Audit the entire changed tree, not only the planned file list.
16. No database migration or source conversion is authorised until its phase is reviewed and approved.

## 14. Decisions requested

The plan proposes the following product decisions:

1. Approve visual-first editing and the native editable scene as the source of truth for new diagrams.
2. Approve Excalidraw as the first canvas-engine spike, not as an unconditional dependency. D1 may select a fallback.
3. Approve editable conversion as the goal for all Mermaid v13 diagram families, with the original source retained and lossy approximations disclosed.
4. Approve trusted-local Mermaid features including HTML labels, interactions and callbacks; keep only the deliberately inert outside-content preview restricted.
5. Approve D0–D10 as the roadmap, with each phase separately gated.

**No implementation starts from this document alone.** The next approved task should be D0 audit and D1 canvas-engine spike, not a direct package installation or a broad UI rewrite.

## 15. Reference material

### RTWiki
- docs/DIAGRAM_BLOCK_SPECIFICATION.md
- docs/ARCHITECTURE.md
- docs/adr/ADR-012-diagram-rendering-and-sanitisation.md
- docs/adr/ADR-019-one-mermaid-page-and-block.md
- docs/adr/ADR-039-diagram-renderer-languages.md
- docs/adr/ADR-041-sandboxed-diagram-hydration.md
- docs/adr/ADR-047-diagram-official-engines.md
- docs/adr/ADR-049-preview-diagram-dispatcher.md
- docs/adr/ADR-051-diagram-dark-adaptation.md

### Canvas/editor references
- https://github.com/excalidraw/excalidraw
- https://docs.excalidraw.com/
- https://github.com/excalidraw/mermaid-to-excalidraw
- https://github.com/grethel-labs/excaliplant
- https://github.com/xyflow/xyflow
- https://github.com/konvajs/react-konva
- https://github.com/jgraph/drawio
- https://tldraw.dev/community/license

### Mermaid
- https://github.com/mermaid-js/mermaid/releases
- https://mermaid.js.org/config/usage.html
- https://mermaid.js.org/config/migration.html
- https://mermaid.js.org/config/plugins.html
- https://mermaid.js.org/config/packages.html
- https://mermaid.js.org/config/editors.html
- https://mermaid.js.org/syntax/embedded-diagrams.html
- https://mermaid.js.org/syntax/json.html

### Important implementation-time checks
- Re-check exact Mermaid v13 package status and package tags.
- Re-check Excalidraw package version, peer dependencies and dependency audit.
- Re-check @excalidraw/mermaid-to-excalidraw support matrix and known conversion gaps.
- Verify the exact published Excaliplant npm version and runtime compatibility; re-check PlantUML modules and DOT grammar coverage.
- Verify all packages, fonts, icon packs and layout engines can be bundled locally.
- Confirm all selected project/package licences and asset licences.
