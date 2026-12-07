# Plan: Preview-First Editors — Colours, Language Detection, Minimal Toolbars

**Status:** Proposed (not implemented) · **Date:** 2026-12-07
**Baseline:** `feature/external-ai-integration` @ `824094e` (HTML single-document work committed; see [ADR-032](adr/ADR-032-html-note-single-document.md))

This plan was produced by auditing every RTWiki page type against reference behaviour (Trilium code notes — also CodeMirror-based, coloured in-editor, minimal chrome; see owner screenshot 2026-12-07 and Trilium code-notes docs) rather than fixing symptoms one at a time. No code changes are authorized by this document alone; each phase needs its own go-ahead and ends with a fresh subagent audit.

## 1. Findings (measured, current tree)

| Page type | Opens on | Editor colours | Language handling |
|---|---|---|---|
| Rich | Block editor ✓ | n/a (blocks) | — |
| Markdown | Preview ✓ (`markdown-workspace.tsx:168`) | ❌ monochrome | — |
| HTML | Preview ✓ (ADR-032) | ❌ monochrome | v3 fixed; JS off default ✓ |
| Code | Editor ✓ (content is code) | ❌ monochrome; `json`/`jsx` stored ids fall back to plain text | Manual dropdown only; import detects by filename extension; AI-created pages keep whatever language string was sent (owner page `sfsdf`: React code saved as `json`) |
| JSX (Render) | Editor + “rendering disabled” placeholder stacked | ❌ monochrome | `enabled` toggle only; no view mode at all |
| File | Viewer ✓ | Shiki preview already coloured | By detected file type ✓ |

The ❌ “monochrome” entries are the owner-observed appearance (screenshots 2026-12-07). Token CSS exists but covers only a subset of emitted classes, so re-measuring is the first Phase 1 step (root cause 1).

Root causes:

1. **Token CSS exists but is partial, and the monochrome observation needs re-measuring.** `syntaxHighlighting(classHighlighter)` is wired (`editor-theme.ts:61`, used at `use-codemirror.ts:197`) and `.host`-scoped `.tok-*` rules already exist in `src/web/features/html-editor/code-editor.module.css:20-86` (Mantine variables, light + dark overrides) for keyword, string, number/bool/null, comment/meta, tagName, attributeName, propertyName, definitionKeyword/operator and invalid. Not covered: `variableName`, `typeName`/`className`, `labelName`, `punctuation`, `atom`, `url`, `link`, `heading`, `emphasis`/`strong`, `inserted`/`deleted`, `namespace`, `macroName`, `literal`. The owner's HTML/Code screenshots appeared monochrome, so the first implementation step is to measure which classes the HTML/JS grammars actually emit versus which are styled (and to decide whether the rules stay `.host`-scoped or become shared) before claiming the cause. `editor-theme.ts:10` points at `html-editor.module.css`, which is the wrong file.
2. **Editor grammars are narrower than the language registry.** Only html/css/javascript/markdown have CodeMirror grammars (`src/web/features/code/code-editor-language.ts:21-26`); `jsx` aliases to `javascript` for Shiki preview but the editor loads plain `javascript()` without `jsx:true`, and `json` has no editor grammar at all (plain-text fallback with banner).
3. **Language is never auto-detected from content.** It comes from the manual dropdown, the import filename extension (`SOURCE_CODE_LANGUAGES`, `routing.ts:76`), or whatever an AI client sends. A wrong value persists verbatim forever.
4. **Autocomplete is wired but unverified and undeclared.** `autocompletion()` + `closeBrackets` are loaded (`use-codemirror.ts:186-187`); lang-css/javascript/html register completion sources via language data. `@codemirror/autocomplete` (6.20.4 installed) is only a transitive dependency — not declared in `package.json`.
5. **HTML toolbar still carries the old IDE row** (find/replace/fold/font/indent/comment/save/fullscreen, ~17 controls) inherited from the pre-ADR-032 subfile editor. Shiki is *not* a candidate for the editable surface: it is a one-way, async code→HTML tokeniser for read-only previews (Code Note preview, File Note code view) — correct there, unusable as an editor.

## 2. Target design (all types)

- **Reading first:** pages open on their rendered form (HTML ✓ done, Markdown ✓, JSX to do; Code opens in editor because the code *is* the content, Rich opens in its block editor).
- **One Edit/Preview button** in the shared toolbar trailing slot toggles editing; editor pane is hidden by CSS class only — never unmounted — so undo history, caret, and scroll survive, and the preview iframe never remounts/flickers (HTML pattern, ADR-032).
- **Coloured editing everywhere:** one set of theme-aware `.tok-*` rules (Mantine variables, light/dark automatic), scoped so every CodeMirror surface benefits.
- **Correct language, automatically:** strong content signals correct an absent/wrong language once on open; explicit user choice always wins afterwards.
- **Minimal toolbars:** only controls that act on the current surface. Rich keeps its formatting toolbar (it *is* the editor); HTML drops to Edit/Preview + JavaScript gate + Refresh; JSX keeps Enable-rendering + Edit/Preview; Code keeps language + Edit/Preview.
- **Sandbox unchanged:** HTML/JSX authored execution stays inside opaque sandboxed frames under preview-only CSPs (ADR-007/028/031/032). Shiki remains read-only-preview-only.

## 3. Phases

### Phase 1 — Colours + JSX grammar + autocomplete declaration (foundation)
- Audit and extend `.tok-*` coverage in `code-editor.module.css` (Mantine variables, light/dark): measure what the HTML/JS grammars emit, add the missing classes (variable/type/class names, punctuation, atom, url/link, heading, emphasis/strong, inserted/deleted, namespace, macroName, literal), and decide whether the rules stay `.host`-scoped or move to shared theme CSS. `CodeEditor` is shared by HTML, Markdown, Code and JSX source, so one decision benefits all.
- Grammar mapping: `jsx → javascript({jsx:true})`, `tsx → typescript({jsx:true})` in the editor bridge (Shiki registry mapping unchanged).
- Declare `@codemirror/autocomplete` as a direct pinned dependency at the installed version (6.20.4); verify tag/attribute completion popup in a browser test (type `<` in HTML, identifier in JS).
- **DOM-typed JS completion (Trilium parity, separate sub-item).** CodeMirror's local JS source completes only identifiers already in the document plus keywords/snippets; Trilium's popup offers real browser DOM typings (`HTMLDataListElement`, `MediaKeySystemAccess`, …). Parity requires a JS language service: TypeScript's completion API running in a worker with the DOM lib (e.g. `@typescript/vfs` + bundled `lib.dom.d.ts`), bridged into `@codemirror/autocomplete` as a completion source, with a bundle-size budget and a fallback to the local source when the service fails to load. Sized separately from the CSS/grammar fix; no new runtime CDN (types ship with the app).
- **Verify:** colour screenshots (light+dark) for HTML/Markdown/Code editors; typecheck/lint; affected editor specs; completion popup evidence for HTML tag/attribute, local JS, and (after the DOM sub-item) a DOM type such as `document.createElement` suggestions.
- **Ordering:** Phase 1 deliberately adds no language packages. The lean language-package rollout (JSON, legacy modes, shared Markdown loader) follows it as P1 work described in §7 “Editor language packages (lean & durable)”.

### Phase 2 — Code language auto-detection
- One shared detector (content-based, in the code feature): strong signals only — JSX/JS (`import … from`, JSX tags), valid JSON parse, `<?php`, shebangs, `<!DOCTYPE html>`, CSS rule blocks. Filename extension (import path) stays primary when present.
- Apply **once on open** when the stored language is `plaintext`/unknown or strongly mismatched (e.g. stored `json` but content is unparseable-as-JSON React code); the detected value then persists through the normal autosave. A manual dropdown change afterwards is never overridden. No per-keystroke re-detection.
- Found page `sfsdf` is the acceptance case: opens as plain text today; after this phase it opens as JavaScript with colours and saves as such.
- **Verify:** unit tests for the detector (positive/negative/ambiguous), browser check on the `sfsdf` shape.

### Phase 3 — HTML toolbar trim
- Reduce the HTML workspace toolbar to the trailing cluster only: Edit/Preview toggle, JavaScript switch + active-content badge, Refresh. Remove the IDE command declarations for this surface (CodeMirror search/format keybindings and the find dialog remain reachable by keyboard; right-click/toolbar parity is explicitly not a goal).
- Keep the 40px shared shell height and status-bar save/caret reporting.
- **Verify:** toolbar specs updated (counts/absence), narrow-width (390px/1000px) screenshots with zero overflow.

### Phase 4 — JSX preview-default (per 2026-12-07 audit)
- `viewMode` state defaulting to `preview`; single trailing Edit/Preview button beside the existing Enable-rendering badge (keep the `onToolbarTrailingReady` + `DocumentToolbar` seam — do not refactor JSX onto `SourceToolbarBridge`).
- Editor hidden by CSS class only (mounted; undo/caret preserved); compile-error and runtime-error surfaces stay visible in preview-only; disabled state becomes an explicit **Enable rendering** call-to-action in the preview pane (persisted via the existing toggle path) instead of a dead placeholder; empty-source enabled state gets an intentional empty message.
- No schema (`enabled` default stays `false`), sandbox, bridge, or compiler changes. New ADR-033 superseding only ADR-031’s workspace-surface description.
- **Scope note after the 2026-12-07 HTML preview decision:** that decision (HTTPS resources/API, in-memory storage) applies to the HTML preview only. Render Note keeps its strict runtime ([ADR-028](adr/ADR-028-render-note-isolated-runtime.md)): `connect-src 'none'`, no host storage. One open question for ADR-033: the Render Note frame is also opaque-origin, so authored JSX that touches `localStorage` crashes exactly as the HTML note did; whether to add the same frame-local in-memory storage layer there is a separate decision, not an automatic extension of this phase.
- **Verify:** J07/D03 specs adapted (click Edit first), runaway spec re-run, disabled/enabled/compile-error browser checks.

### Phase 5 — Authored-content bridge for HTML Notes (ADR-034)
- Give authored HTML the same allowlisted bridge pattern JSX already has, without weakening the sandbox: the frame stays opaque-origin (`sandbox="allow-scripts"`, no `allow-same-origin`); data flows only through validated `postMessage`. The preview's own CSP now allows HTTPS resources and HTTPS API requests (owner decision 2026-12-07), which makes the exfiltration reconciliation below mandatory.
- New ADR (ADR-034) must define: the minimal operation set (start with `readNote(pageId) → {title, content}`, `listPages() → [{id, title, pageType}]`, `showMessage(text)`; nothing writable initially), response size caps, and the exfiltration analysis. **That analysis changed on 2026-12-07:** the one preview system now allows HTTPS resources and HTTPS API requests (`connect-src https:`), so a frame that can read notes *could* send them to an external host. ADR-034 must reconcile this explicitly (for example: the bridge only in a strict-CSP mode, an allowlist of destinations, or an accepted risk with owner sign-off) before any note data is exposed to authored content. The opaque origin still prevents host DOM/storage access either way.
- Bootstrap API injected into the authored document (`buildAuthoredPreviewDocument`, like JSX's `buildRenderDocument`): `window.rtwiki.readNote(id)` posts `{type, channel, requestId, op, args}` and resolves from validated responses.
- Parent handler in `PreviewFrame` with all four checks: `event.source === iframe.contentWindow`, opaque-origin identity, strict Zod schema both directions, exact per-preview channel ID; plus per-op argument validation (UUID page ids, array caps), rate limiting, request timeout, and bounded response sizes. Reuse/extract JSX's bridge helpers rather than duplicating them.
- Gated on `jsEnabled` (bridge exists only in authored mode); File Note HTML never gets it (`execution="inert"`). Disabled pages keep the inert srcdoc path with no bridge.
- Browser security tests: authored page reads a seeded note and renders it; no bridge when JS is off; unknown op / wrong channel / spoofed source / oversized or malformed args rejected; rate limit enforced; frame still cannot touch parent DOM, storage, cookies, or the network.
- Owner sign-off after the security review, because this deliberately expands what authored content can reach.

Each phase ends with a fresh read-only subagent audit (iceman-free); findings fixed and re-audited before the next phase. Final phase: full gates (`typecheck`, `format:check`, `lint`, `bun test`, `verify-docs`, `build:web`, relevant browser suites) + separate final verification. No commit/push without explicit authorization.

## 4. Rendering other pages inside a page — today and options

Already possible, by design, in two places:

- **Rich notes** can embed any other page type read-only via **Include blocks** (and link cards for navigation). This is the supported “render another page here” for composed documents.
- **JSX (Render) notes** can pull other notes’ content into their rendered output through the allowlisted bridge operations (`readNote`/`createNote`/`showMessage`, ADR-028/031) — data-level embedding, still sandboxed.

**HTML Notes: now planned.** Phase 5 above adds the same allowlisted bridge pattern (read-only operation set) to authored HTML under ADR-034 with a security review. The frame stays opaque-origin and the sandbox attributes stay `allow-scripts` only; the app-wide CSP is unchanged. The *preview* CSP now allows HTTPS resources and HTTPS API requests (owner decision 2026-12-07), which is exactly why ADR-034 must reconcile exfiltration before any note data is exposed. This is a deliberate, reviewed expansion of what authored content can reach, not a CSP loosening of the app.

## 5. Risks / open questions

- Auto-detect false positives: mitigated by strong-signals-only + once-on-open + manual override always available.
- Token CSS scope choice (global vs per-pane) affects Markdown/Code editors simultaneously — intended, but verify no surface relied on monochrome.
- HTML toolbar trim removes discoverable Format/Find buttons; keyboard paths (Ctrl+F in CM search, Ctrl+S) remain. Confirm no other spec asserts those buttons for HTML.
- JSX disabled-state copy and empty-state wording need owner approval at implementation time.

## 7. Researched additions and optimizations (2026-12-07, proposed)

Sources: CodeMirror 6 performance guidance (zudo-codemirror-wisdom, discuss.codemirror.net), CodeMirror extension docs, iframe-sandbox/CSP security guidance (nhimg, 7asecurity, cellwall), and Trilium/Obsidian/Joplin feature comparisons. Priorities: P0 = clear win, low risk; P1 = valuable, needs a decision; P2 = optional polish. None is implemented yet.

### Additions

- **A1 (P0, Phase 1): token coverage.** Audit and extend the existing `.tok-*` rules (`code-editor.module.css:20-86`) to every class the grammars emit; re-measure the monochrome HTML screenshot before claiming a cause.
- **A2 (P0, Phase 1): JSX/TSX editor grammar.** Already planned.
- **A3 (P0, Phase 1): declare `@codemirror/autocomplete` + verify popup.** Already planned.
- **A4 (P2, deferred): Emmet abbreviations in HTML.** Expansion for `div.card>p` style input. Candidate package `@emmetio/codemirror6-plugin`; must pass the offline/licence/NOTICE review (no CDN).
- **A5 (P1, Phase 1 sub-item, separately sized): DOM-typed JS completion.** TypeScript language service in a worker with the DOM lib (see Phase 1).
- **A6 (P1): multiple cursors.** `EditorState.allowMultipleSelections.of(true)`, `rectangularSelection()`, `crosshairCursor()`; `Ctrl+D` next-occurrence comes from the search keymap once multiple selections are enabled. Measured: `allowMultipleSelections` is not currently set (`use-codemirror.ts:181-206`).
- **A7 (P2): linting.** JSON syntax underlines ship with the JSON package in P1 (`jsonParseLinter` + `lintGutter`, already-installed `@codemirror/lint`). Broader JS/HTML/CSS diagnostics via `@codemirror/lint` come later. Inert, editor-only.
- **A8 (P2): Vim mode option.** `@replit/codemirror-vim`, behind an editor preference (Trilium ships this).
- **A9 (P2): indent/tab-size control + display.** Trilium shows `Spaces: 4` in its status bar; RTWiki fixes the indent unit at `DEFAULT_INDENT_UNIT` (`use-codemirror.ts:207`) with no UI.
- **A10 (P2): go-to-line (`Ctrl+G`)** and a visible line:column already exists in the status bar.
- **A11 (P2): spellcheck for prose** in Markdown/HTML text (browser `spellcheck` attribute or `@codemirror/spellcheck`), never on code tokens.
- **A12 (P3): format-on-save option** (Prettier is already loaded lazily for Format Document).
- **A13 (P3): paste image into an HTML note → attachment** (product decision; touches the attachment pipeline).

### Editor language packages (lean & durable)

Owner-approved strategy (2026-12-07). Goal: every language in `CODE_LANGUAGES` is editable with highlighting, using the fewest official MIT packages, fully offline, and with zero startup cost.

1. **Phase 1 stays first and adds 0 language packages.** It is only: `.tok-*` token CSS (Mantine variables, light/dark), `jsx`/`tsx` via the already-installed `@codemirror/lang-javascript` (`jsx: true`, `typescript: true` for TS), and declaring `@codemirror/autocomplete` explicitly at its pinned version.
2. **Minimum official packages to cover all 12 languages** (MIT, 100% offline, lazy-loaded):
   - **`@codemirror/lang-json`** (P1, highest value) — native Lezer highlighting, folding and indent for JSON notes, **plus live syntax-error underlines** via `jsonParseLinter` + `lintGutter` from `@codemirror/lint` (6.9.8, already installed transitively via `@codemirror/lang-javascript` — no extra package download). A typo such as a missing comma or bracket shows a red underline in place.
   - **`@codemirror/legacy-modes`** (P1) — ONE official MIT package, used through `StreamLanguage.define` from the already-installed `@codemirror/language`, covering the remaining registry IDs exactly: `python`, `bash` (alias `shell`), `yaml`, `sql`, `java`, `csharp` (plus `xml`, which is not a `CODE_LANGUAGES` member but is a useful extra mode). (`typescript` needs no package: `javascript({ typescript: true })`; `json` is covered above; `css`/`html`/`markdown` already have grammars.)
   - **Every grammar is loaded lazily** via dynamic `import()` per language, so startup bundle size and RAM are unchanged until a note actually uses that language.
3. **One shared loader for Code Notes AND Markdown fenced code blocks.** Reuse the same lazy `LanguageDescription` list (`@codemirror/language`) in `@codemirror/lang-markdown`'s `codeLanguages` option, so fenced blocks in Markdown Edit mode highlight lazily while typing — without installing `@codemirror/language-data`. The list is owned by one module, `src/web/features/code/editor-language-loader.ts`, consumed by both `use-codemirror.ts` (Code/HTML/Markdown/JSX panes) and the Markdown workspace's `codeLanguages` option.
4. **Honest trade-off.** `@codemirror/legacy-modes` gives syntax colouring only — not language-specific structural folding or completion. A native grammar such as `@codemirror/lang-python` or `@codemirror/lang-sql` can replace an individual entry later in one line if deeper folding or autocomplete is ever needed. Official `@codemirror/lang-yaml` and `@codemirror/lang-xml` packages also exist; the legacy modes are used for now, and either can be swapped in later if wanted.
5. **Exclusions.** `@codemirror/language-data` (unnecessary ~15-package footprint for 100+ unused languages), `@marimo-team/codemirror-languageserver`, `php`/`cpp` (not in `CODE_LANGUAGES`), editor themes, and ProseMirror/Yjs/React wrappers.
6. **Optional, deferred P2** (only if later picked, and subject to the offline/MIT/NOTICE check): `@emmetio/codemirror6-plugin` (A4), `@replit/codemirror-indentation-markers`, `@uiw/codemirror-extensions-color`, `@replit/codemirror-vim` (A8).
7. **Shiki remains read-only-preview-only** (Code Note preview, Markdown preview, File Note) and is never used as the editing grammar.
8. **Ordering.** The P1 language packages land after Phase 1 and before (or together with) Phase 2 auto-detection, since detection benefits from real grammars. Phases 3–5 are independent of them. `lang-json` and `legacy-modes` may be one phase or two, but both are P1 and neither may be pulled into Phase 1.

### Optimizations

- **O1 (P0, measured in code): per-keystroke full-document serialization + React state write.** `use-codemirror.ts:209-218` calls `update.state.doc.toString()` and `onChange` on every `docChanged`, and the workspace stores the whole document in React state. CodeMirror's own guidance names `doc.toString()` as the bottleneck for large documents. Proposal: coalesce the string materialization and state write (rAF or the existing debounce), keep CodeMirror as the live source, and derive caret stats from `state.doc.lineAt(pos)` instead of the full string. Needs a before/after measurement on a 2 MiB document.
- **O2 (P0, measured in code): toolbar element recreated on every caret movement.** `stats` was added to the `toolbarNode` memo deps to refresh undo/redo (`html-editor.tsx:453-482`), but stats change on every keystroke/caret move. Proposal: a small version counter that changes only when `undoDepth`/`redoDepth` change, so the toolbar re-renders on history changes, not on every cursor move.
- **O3 (P1, needs measurement): authored preview re-POSTs every debounced rebuild.** Skip the POST when the built document hash is unchanged (the inert builder already hashes for debug logging), and reuse the stored id for identical content instead of creating a new entry each time.
- **O4 (P1, needs measurement): preview iframe reload on every rebuild.** Guard with the same content hash so unchanged previews are not reloaded (the iframe is keyed by mode/session today, and `previewNonce` forces refresh). Must be proven by a debounce/latency test, not assumed.
- **O5 (P1, measured by build warning): oversized lazy chunks.** The build reports `index` 851 KB, `schema` 1.04 MB, `render-note-workspace` 1.34 MB, `elk` 1.5 MB. Proposal: ensure oxbox/WASM, ELK and heavy schemas load only on the pages that need them (several already do); re-measure with the Vite chunk report before changing anything.
- **O6 (P2): repeated DOMParser work per rebuild.** The preview document is re-parsed and re-serialized on every debounced change; cache the normalized head/body when the source is unchanged, and skip rebuilds when only `jsEnabled` toggles (the transport changes, not the document).
- **O7 (P2): status lift re-renders the app tree.** `editorStatus` is lifted to `App` once per animation frame (`html-editor.tsx:341-368`); if profiling shows it, move it into a small subscribe-able store read only by the status bar.

Security research corroborates the existing sandbox decisions (opaque origin, `allow-scripts` only, never with `allow-same-origin`, `default-src 'none'`, sender + schema checks on `postMessage`); no change is proposed there beyond the Phase 5 bridge design.

## 8. Non-goals

Shiki in the editor · schema changes for Code/JSX · sandbox/CSP loosening · writable operations in the HTML bridge (Phase 5 starts read-only) · full IDE command parity for JSX · committing any of this without explicit authorization.
