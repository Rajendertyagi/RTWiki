# Plan: Preview-First Editors — Colours, Language Detection, Minimal Toolbars

**Status:** Living plan, revised 2026-12-08 after audit · **Baseline:** `feature/external-ai-integration` @ `824094e` plus uncommitted work (HTML single-document work is committed at `fc59232`; see [ADR-032](adr/ADR-032-html-note-single-document.md))

**Progress since the first draft (measured):**

- **Done, committed:** HTML Note is one complete document in a single workspace that opens **preview-only** by default, with one **Edit/Preview** toggle (editor hidden by CSS class, never unmounted) in the shared toolbar (`html-editor.tsx` `viewMode` default `'preview'`; `html-editor.module.css` `.splitPreviewOnly`/`.editorPaneHidden`).
- **Done, uncommitted:** Render Note language is an explicit persisted choice (`jsx` default / `tsx`) in content schema v2, compiled by one shared OXC transform with `sourceType: 'unambiguous'` and no parser guessing (`src/web/features/render-note/compiler-transform.ts:20-27`); the editor grammar follows the choice (`use-codemirror.ts` maps `jsx`/`tsx`) ([ADR-033](adr/ADR-033-render-note-language-selection.md)).
- **Done, uncommitted (workspace freshness):** the app detects a changed served build and shows a “RTWiki was updated” reload banner (`src/web/features/workspace/build-update.ts`, `use-build-update.ts`, `build-update-banner.tsx`), and self-heals a stale lazy chunk via `vite:preloadError` (`src/web/main.tsx`).
- **Done, uncommitted (Phases 1–5 of this plan, each with a passing iceman-free audit):**
  - Phase 1: token colour coverage fixed (`:global` in the CSS module) + autocomplete declared.
  - Phase 2: lean lazy language packages (JSON + legacy modes) and one shared loader for Code Notes and Markdown fences.
  - Phase 3: code-language auto-detection on open.
  - Phase 4: HTML toolbar trimmed to the workspace controls.
  - Phase 5: JSX preview-first workspace (ADR-034), including Render frame reliability fixes (stable listener, render-phase channel mirror, keyed iframe).
- **Done, uncommitted (Phase 6, owner sign-off):** the read-only authored-HTML bridge (ADR-035) with accepted exfiltration risk, rate limiting and strict message validation.
- **Done, uncommitted (Phase 7):** DOM-name completion for JavaScript-family editors, extracted from `lib.dom.d.ts` at build time (79.5 KB gzip including receiver data, no runtime dependency).

This plan was produced by auditing every RTWiki page type against reference behaviour (Trilium code notes — also CodeMirror-based, coloured in-editor, minimal chrome) rather than fixing symptoms one at a time. No code change is authorized by this document alone; each phase needs its own go-ahead and ends with a fresh read-only subagent audit.

## 1. Findings (current tree)

| Page type | Opens on | Editor colours | Language handling |
|---|---|---|---|
| Rich | Block editor ✓ | n/a (blocks) | — |
| Markdown | Preview ✓ (`markdown-workspace.tsx:168`) | ❌ observed monochrome (cause unmeasured) | — |
| HTML | Preview-only by default with one Edit/Preview toggle ✓ (ADR-032) | ❌ observed monochrome (cause unmeasured) | v3 fixed; JS off default ✓; HTTPS resources/API allowed in preview |
| Code | Editor ✓ (content is code) | ❌ observed monochrome; `json` has no editor grammar | Manual dropdown only; import detects by filename extension; AI-created pages keep whatever language string was sent (owner page `sfsdf`: React code saved as `json`) |
| JSX (Render) | Editor + “rendering disabled” placeholder stacked (no view mode yet) | ❌ observed monochrome (cause unmeasured) | `language` (`jsx`/`tsx`) persisted and honoured ✓ (ADR-033); `enabled` toggle |
| File | Viewer ✓ | Shiki preview already coloured | By detected file type ✓ |

The ❌ entries are the owner-observed appearance (screenshots 2026-12-07), not a proven cause: token CSS already exists for a subset of classes (root cause 1), so re-measuring is the first Phase 1 step.

Root causes:

1. **Token CSS is partial, and the cause of the monochrome appearance is unmeasured.** `syntaxHighlighting(classHighlighter)` is wired (`editor-theme.ts:61`, imported at `use-codemirror.ts:27` and used at `:208`) and `.host`-scoped `.tok-*` rules exist in `src/web/features/html-editor/code-editor.module.css:20-86` (Mantine variables, light + dark) for keyword, string, number/bool/null, comment/meta, tagName, attributeName, propertyName, definitionKeyword/operator and invalid. Not covered: `variableName`, `typeName`/`className`, `labelName`, `punctuation`, `atom`, `url`, `link`, `heading`, `emphasis`/`strong`, `inserted`/`deleted`, `namespace`, `macroName`, `literal`. `editor-theme.ts:10` comments that tokens are styled in `html-editor.module.css`; the real file is `code-editor.module.css`.
2. **Editor grammars are narrower than the language registry.** The Code Note bridge resolves only html/css/javascript/markdown (`src/web/features/code/code-editor-language.ts:21-26`) and `json` has no grammar at all. The Render Note editor now maps `jsx → javascript({jsx:true})` and `tsx → javascript({typescript:true, jsx:true})` in `use-codemirror.ts` (ADR-033) — a different file from the Code Note bridge.
3. **Language is never auto-detected from content.** It comes from the manual dropdown, the import filename extension (`SOURCE_CODE_LANGUAGES`, `src/server/ingest/routing.ts:76`), or whatever an AI client sends. A wrong value persists verbatim forever.
4. **Autocomplete is wired but unverified and undeclared.** `autocompletion()` + `closeBrackets` are loaded (`use-codemirror.ts:1,197-198`) and the html/css/javascript packs register completion sources via language data. `@codemirror/autocomplete` (6.20.4 installed) is only a transitive dependency, not declared in `package.json`.
5. **The HTML toolbar still carries the old IDE row** (~17 controls: find/replace/fold/font/indent/comment/save/fullscreen) inherited from the pre-ADR-032 subfile editor. Shiki is not a candidate for the editable surface: it is a one-way, async code→HTML tokeniser for read-only previews.

## 2. Target design (all types)

- **Reading first:** pages open on their rendered form (HTML ✓, Markdown ✓, JSX to do; Code and Rich open in their editors because the editor *is* the content).
- **One Edit/Preview button** in the shared toolbar trailing slot toggles editing; the editor pane is hidden by CSS class only, never unmounted, so undo history, caret and scroll survive and the preview never remounts (HTML pattern, ADR-032).
- **Coloured editing everywhere:** one complete set of theme-aware `.tok-*` rules for every CodeMirror surface.
- **Correct language, automatically:** strong content signals correct an absent/wrong language once on open; an explicit user choice always wins afterwards.
- **Minimal toolbars:** only controls that act on the current surface.
- **Sandbox unchanged:** authored execution stays inside opaque sandboxed frames under preview-only CSPs (ADR-007/028/031/032). Shiki stays read-only-preview-only.

## 3. Phases

Every phase’s **done criterion** is: the named commands exit 0 (`bun run typecheck`, `bunx biome check <touched files>`, `bun run build:web` when web code changes) and every named test file passes with the listed assertions.

### Phase 1 — Editor colours, grammar flags, autocomplete declaration

**Files:** `src/web/features/html-editor/code-editor.module.css` (token rules), `src/web/features/html-editor/use-codemirror.ts` (grammar mapping), `src/web/features/html-editor/editor-theme.ts` (correct the wrong-file comment), `package.json` (declare `@codemirror/autocomplete` at 6.20.4).

**Work:**
- **Measure first.** Add a temporary debug dump in the browser (or use an existing Playwright run) that lists every `span[class]` inside `.cm-content` for an HTML document containing tags, attributes, strings, comments, a `<style>` block and a `<script>` block, plus a JavaScript document. Record which emitted classes have no colour.
- Extend `code-editor.module.css` to cover every emitted class (at minimum: `variableName`, `typeName`, `className`, `labelName`, `punctuation`, `atom`, `url`, `link`, `heading`, `emphasis`, `strong`, `inserted`, `deleted`, `namespace`, `macroName`, `literal`, `regexp`), using Mantine variables with dark overrides.
- **Scope decision (made):** keep the rules `.host`-scoped. `CodeEditor` is the single host for HTML, Markdown, Code and JSX source (`code-editor.tsx:56`), so `.host` already means “every CodeMirror surface”; moving them global would be churn without benefit.
- **Grammar mapping:** already in the working tree (`use-codemirror.ts:75-78` maps `jsx → javascript({ jsx: true })` and `tsx → javascript({ typescript: true, jsx: true })`). Phase 1 keeps it and adds no further grammar work; the Code Note bridge (`code-editor-language.ts`) is untouched here and belongs to Phase 2.
- **Autocomplete:** declare the direct dependency; no code change needed (extension and language sources are already loaded).
- **DOM-typed completion is not in this phase** (see Phase 7).

**Tests:**
- New `tests/browser/editor-tokens.pwspec.ts`: for an HTML note and a Markdown note in Edit view, every `span.tok-*` inside `.cm-content` must have a computed colour different from the editor’s base text colour, in light and dark schemes. Fails today for the uncovered classes.
- New `tests/browser/editor-autocomplete.pwspec.ts`: typing `<` in the HTML editor shows a completion popup; typing an identifier in JS shows one.

**Done:** both browser specs pass; no IDE/toolbar changes in this phase.

### Phase 2 — Lean language packages and one shared loader

**Files:** `package.json` (+`@codemirror/lang-json`, `@codemirror/legacy-modes`, direct `@codemirror/lint`), new `src/web/features/code/editor-language-loader.ts`, `src/web/features/code/code-editor-language.ts`, `src/web/features/html-editor/use-codemirror.ts` (async language reconfigure), `src/web/features/markdown/markdown-workspace.tsx` (`codeLanguages`).

**Work:**
- `editor-language-loader.ts` owns the lazy `LanguageDescription[]` and `loadEditorLanguage(id: string): Promise<Extension | null>`; results are cached in a `Map`, a failed load resolves `null` (plain-text fallback) and logs through `debugLog`, never throws.
- `code-editor-language.ts` maps the 12 canonical ids: `javascript`/`typescript` → `@codemirror/lang-javascript` flags; `json` → `lang-json` + `jsonParseLinter` + `lintGutter`; `python`, `bash`, `yaml`, `sql`, `java`, `csharp` → `StreamLanguage.define(...)` from `@codemirror/legacy-modes`; `css`/`html`/`markdown` already present.
- `use-codemirror.ts` loads the description for the selected language and reconfigures the existing language compartment (no editor remount).
- Markdown Edit mode passes the same list as `markdown({ codeLanguages: EDITOR_LANGUAGES })`; `@codemirror/language-data` is never installed.

**Tests:**
- New `tests/code-editor-language-loader.test.ts`: all 12 `CODE_LANGUAGES` ids resolve a non-null loader; an unknown id resolves `null`; the cache returns the same promise; loaders are lazy (strategy chosen: dynamic-import spy on a loader that has not been called yet, asserting no import happened).
- New `tests/browser/code-note-languages.pwspec.ts`: open Code Notes in `json`, `python` and `yaml`; assert token classes are coloured; a malformed JSON note shows a lint marker in the gutter.
- New `tests/browser/markdown-code-fence.pwspec.ts`: a fenced `python` block in Markdown Edit mode is coloured.

**Done:** the three browser specs pass; `bun run build:web` shows one lazy chunk per grammar, and the before/after entry-chunk gzip sizes are recorded in `test-results/phase2-bundle-size.txt` (gitignored) with the entry growing < 5 KB.

### Phase 3 — Code language auto-detection

**Files:** new `src/web/features/code/language-detection.ts`, `src/web/features/code/code-note-workspace.tsx`.

**Work:**
- Pure `detectCodeLanguage(source: string, stored: string): string | null` with strong signals only: JSX/JS (`import … from`, JSX tags), valid `JSON.parse`, `<?php`, shebang, `<!DOCTYPE html>`, CSS rule blocks.
- Apply **once on mount**, only when (a) the stored language is `plaintext`/unknown, or (b) the stored grammar is unavailable and detection returns a language that has one. Never after `languageTouchedRef` is set by a manual dropdown change.
- Persistence: one `notifyEdit` with the detected language, so the normal autosave stores it. No per-keystroke detection.

**Tests:** new `tests/language-detection.test.ts` over committed fixtures (React+JSX → `javascript`, valid JSON stays `json`, ambiguous prose → `null`, PHP/shebang/HTML); browser check in `tests/browser/code-note-languages.pwspec.ts`: seed a Code Note as `json` containing React code, open it, assert the dropdown reads JavaScript and the API content is saved with `"language":"javascript"`.

**Done:** unit + browser cases pass.

### Phase 4 — HTML toolbar trim

**Files:** `src/web/features/html-editor/html-editor.tsx` (build a reduced action set for `SourceToolbarBridge` in both the normal and fullscreen rows), `src/web/features/html-editor/source-capabilities.ts` (only if a type change is needed), `tests/browser/html-toolbar-unified.pwspec.ts`, `tests/browser/code-ide.pwspec.ts`.

**Work:** the HTML toolbar keeps exactly the trailing cluster: Edit/Preview toggle, JavaScript switch + badge, Refresh. IDE commands (`ide-*`) are no longer declared for this surface. Keyboard paths remain available and are asserted: `Ctrl+F`/`Ctrl+H` (find/replace dialog via the existing host keydown), `Ctrl+S` (save), `Shift+Alt+F` (format), `F11` (fullscreen).

**Tests:** update `html-toolbar-unified.pwspec.ts` to assert the three trailing controls exist and `ide-find`/`ide-format`/`ide-fullscreen`/`ide-indent` do not; adapt the `code-ide.pwspec.ts` HTML cases to the keyboard paths (or delete them only where the control is intentionally gone, replacing each with its keyboard equivalent). Add a 390×844 and 1000×1400 capture asserting `documentScrollWidth <= innerWidth` and toolbar height 40.

**Done:** updated specs pass; no overflow screenshots.

### Phase 5 — JSX preview-default (ADR-034)

**Files:** `src/web/features/render-note/render-note-workspace.tsx`, `render-note.module.css`, `src/web/config/index.ts`, new `docs/adr/ADR-034-jsx-preview-first-workspace.md`, `docs/adr/README.md`, `tests/browser/audit-page-types.pwspec.ts` (J07), `tests/browser/audit-conversion-backup.pwspec.ts` (D03), `tests/browser/render-note-runaway.pwspec.ts`.

**Work:** `viewMode` state defaulting to `preview`; one trailing Edit/Preview button beside the Enable-rendering badge (keep `onToolbarTrailingReady` + `DocumentToolbar`); editor hidden by CSS class only (mounted). Preview-state matrix:
- `enabled=false`: alert + **Enable rendering** button (persists through the existing toggle).
- `enabled=true`, empty source: “Nothing to render yet. Click Edit to write some JSX.”
- compile error: existing red alert stays in the preview pane; Edit button visible.
- runtime/watchdog error: existing frame alert; Edit button visible.
- ready: rendered frame.

No schema, sandbox, bridge or compiler change. Render keeps `connect-src 'none'` and no host storage (the HTML preview’s HTTPS/storage decision does not extend here).

**Tests:** J07/D03 click Edit before typing; runaway spec unchanged; add disabled/empty/compile-error assertions to J07.

**Done:** all three specs pass, including the five preview states.

### Phase 6A/6B — Authored-HTML bridge (proposed ADR-035), blocked on the decision

**6A (decision, no code):** ADR-035 must settle the exfiltration policy before implementation, because the preview now allows HTTPS requests. Options to decide: (a) bridge only while a strict-CSP preview is active, (b) an allowlisted destination set, (c) an accepted risk with owner sign-off. It also fixes the initial read-only op set (`readNote`, `listPages`, `showMessage`), response caps, and rate limits. **No code starts until the owner signs 6A.**

**6B (implementation, only after 6A):** files would be new `src/shared/schemas/html-bridge-messages.ts`, the bootstrap in `src/web/features/html/preview-document.ts`, the parent handler in `src/web/features/html/preview-frame.tsx`, constants for caps/timeouts in `src/shared/constants/index.ts`, plus `tests/html-bridge-messages.test.ts` and `tests/browser/html-bridge.pwspec.ts`. Parent-side checks: own `contentWindow` source, opaque origin, strict Zod schema both ways, exact channel ID, per-op argument validation, rate limit, timeout, size caps. The bridge exists only when `jsEnabled` is true; File Note HTML never gets it. **Done (6B):** both test files pass covering the allowed read, no bridge when JS is off, and rejection of unknown op / wrong channel / spoofed source / oversized args / rate-limit overflow; plus `bun run typecheck` and `bunx biome check` on the touched files.

### Phase 7 (done 2026-12-08) — DOM-typed JavaScript completion

Owner gave the go-ahead. The planned runtime TypeScript language service was **not** built: it would ship the whole compiler (multiple MB, far over the 500 KB budget) and TypeScript 7’s JS API differs from the 5.x service `@typescript/vfs` targets. Instead the DOM names are extracted from TypeScript’s own `lib.dom.d.ts` at build time (TypeScript is already a devDependency) and shipped as one lazy dataset.

- `scripts/build-dom-completion.ts` generates `src/web/features/code/dom-completion-data.ts` (resolves the lib path in both TS 5 `typescript/lib` and TS 7 `@typescript/typescript-<platform>/lib`).
- `src/web/features/code/dom-completion.ts` is the completion source, registered through language data for the JavaScript/JSX/TypeScript/TSX grammars in `use-codemirror.ts`; a load failure resolves `null` and keeps CodeMirror’s local source.
- **Measured:** 6467 unique names, 346,749 bytes raw, **79,547 bytes gzip** (Bun.gzipSync; other gzip implementations differ by a few hundred bytes) — well under the 500 KB budget, with no new runtime package and no worker. The dataset also carries per-interface members, the extends map, and global→type mappings for receiver-aware completion (added 2026-12-08): `document.` resolves through Document (inherited members included, declaring interface shown as detail), and the source stays silent inside strings/comments. Unresolved receivers (`el.`) still fall back to the flat list; there is no variable type inference.
- **Tests:** `tests/dom-completion.test.ts` (real names such as `addEventListener`/`HTMLDataListElement`/`MediaKeySystemAccess`, sorted and unique, bounded size, **in sync with the installed lib.dom.d.ts** as a drift guard, plus extraction/receiver-helper units) and `tests/browser/dom-completion.pwspec.ts` (the popup offers `MediaKeySystemAccess`, `document.ad` offers `addEventListener`, `document.cre` offers Document members with detail, and no offers inside a string literal).

Known limit: this is name-based completion from the DOM lib, not a type checker, so it does not infer variable types — only known-global receivers (`document`, `window`, `localStorage`, …) are resolved.

## 4. Rendering other pages inside a page

Already possible: **Rich notes** embed any page read-only through Include blocks; **JSX notes** can read other notes through the bridge (`readNote`/`createNote`/`showMessage`, ADR-028/031); **HTML notes** now have the same allowlisted pattern under ADR-035 (read-only, rate-limited, only when authored JavaScript is enabled). The frame stays opaque-origin and the app CSP is unchanged. The preview CSP allows HTTPS resources/API (owner decision 2026-12-07), and the owner accepted the exfiltration risk with sign-off (2026-12-08): authored HTML is trusted like a local script.

## 5. Risks / open questions

- Auto-detect false positives: strong signals + once-on-open + manual override always wins.
- Markdown/Code/JSX surface colour changes: intended, but verify none relied on monochrome.
- Toolbar trim removes discoverable buttons; keyboard paths stay and are asserted.
- JSX copy for disabled/empty/error states needs owner approval at implementation time.
- Phase 6 risk is accepted by the owner (ADR-035): authored HTML can read notes and exfiltrate them over HTTPS. The sandbox still protects the host.

## 6. Researched additions and optimizations (proposed)

Sources: CodeMirror 6 performance guidance, CodeMirror extension docs, iframe-sandbox/CSP security guidance, Trilium/Obsidian/Joplin comparisons. Priorities: P0 = clear win, low risk; P1 = valuable, needs a decision; P2 = optional. None implemented yet unless marked.

### Additions

- **A1 (P0, Phase 1): token coverage.** See Phase 1.
- **A2 (P0, Phase 1): JSX/TSX editor grammar.** Already implemented in the working tree (`use-codemirror.ts:75-78`, ADR-033); Phase 1 keeps it. See Phase 1.
- **A3 (P0, Phase 1): declare `@codemirror/autocomplete`.** See Phase 1.
- **A4 (P2, deferred): Emmet abbreviations in HTML.** Candidate `@emmetio/codemirror6-plugin`; offline/MIT/NOTICE review required.
- **A5 (P2, deferred, Phase 7): DOM-typed JS completion.** See Phase 7.
- **A6 (P1): multiple cursors.** `EditorState.allowMultipleSelections.of(true)`, `rectangularSelection()`, `crosshairCursor()`; measured: not set today (`use-codemirror.ts:181-206`).
- **A7 (P2): linting.** JSON lints ship with Phase 2; broader JS/HTML/CSS diagnostics later.
- **A8 (P2): Vim mode option** (`@replit/codemirror-vim`, behind a preference).
- **A9 (P2): indent/tab-size control + display.**
- **A10 (P2): go-to-line (`Ctrl+G`).**
- **A11 (P2): spellcheck for prose** (never on code tokens).
- **A12 (P3): format-on-save option.**
- **A13 (P3): paste image into an HTML note → attachment.**
- **A14 (done 2026-12-08): build-update banner + `vite:preloadError` self-heal** so an open tab never silently runs old code.

### Editor language packages (lean & durable)

Owner-approved strategy (2026-12-07).

1. **Phase 1 stays first and adds 0 new language-grammar packages.** It only extends token CSS, keeps the already-done `jsx`/`tsx` grammar mapping (ADR-033), and declares the already-installed (transitive) `@codemirror/autocomplete` as a direct pinned dependency.
2. **Minimum official packages for all 12 languages** (MIT, offline, lazy): `@codemirror/lang-json` (+ `jsonParseLinter`/`lintGutter` from the installed `@codemirror/lint`) and `@codemirror/legacy-modes` (via `StreamLanguage.define`). `typescript` needs no package (`javascript({ typescript: true })`); `css`/`html`/`markdown` already exist.
3. **One shared loader** (`src/web/features/code/editor-language-loader.ts`) for Code Notes and Markdown fenced blocks through `codeLanguages`; `@codemirror/language-data` is not installed.
4. **Trade-off:** legacy modes colour but do not provide structural folding/completion; a native grammar can replace one entry later. Official `@codemirror/lang-yaml` and `@codemirror/lang-xml` also exist as later options.
5. **Exclusions:** `@codemirror/language-data`, `@marimo-team/codemirror-languageserver`, `php`/`cpp` (not in `CODE_LANGUAGES`), editor themes, ProseMirror/Yjs/React wrappers.
6. **Optional deferred P2:** Emmet, indentation markers, colour extension, Vim (subject to offline/MIT/NOTICE review).
7. **Shiki remains read-only-preview-only.**
8. **Ordering:** Phase 2 (language packages) lands after Phase 1 and before Phase 3 (auto-detection), which benefits from real grammars. Phases 4–5 are independent; Phase 6 is blocked on its ADR; Phase 7 is optional.

### Optimizations

- **O1 (P0, measured in code): per-keystroke full-document serialization + React state write.** `use-codemirror.ts:220-225` calls `update.state.doc.toString()` and `onChange` on every `docChanged`. Proposal: coalesce the string materialization and state write (rAF or the existing debounce), keep CodeMirror as the live source, derive caret stats from `state.doc.lineAt(pos)`. Needs a before/after measurement on a 2 MiB document.
- **O2 (P0, measured in code): toolbar element recreated on every caret movement.** `stats` is in the `toolbarNode` memo deps (`html-editor.tsx:453-482`). Proposal: a version counter that changes only when `undoDepth`/`redoDepth` change.
- **O3 (P1, needs measurement): authored preview re-POSTs every debounced rebuild.** Skip the POST when the built document hash is unchanged and reuse the stored id for identical content.
- **O4 (P1, needs measurement): preview iframe reload on every rebuild.** Guard with the same content hash; prove with a latency test.
- **O5 (P1, measured by build warning): oversized lazy chunks.** The build reports `index` 851 KB, `schema` 1.04 MB, `render-note-workspace` 1.34 MB, `elk` 1.5 MB. Re-measure with the Vite chunk report before changing anything.
- **O6 (P2): repeated DOMParser work per rebuild.** Cache normalized head/body when the source is unchanged; skip rebuilds when only `jsEnabled` toggles.
- **O7 (P2): status lift re-renders the app tree.** If profiling shows it, move `editorStatus` into a subscribe-able store read only by the status bar.

Security research corroborates the existing sandbox decisions (opaque origin, `allow-scripts` only, never with `allow-same-origin`, `default-src 'none'`, sender + schema checks on `postMessage`); no change is proposed beyond Phase 6.

## 7. Non-goals

Shiki in the editor · schema changes for Code/JSX · sandbox/CSP loosening · writable operations in the HTML bridge (Phase 6 starts read-only) · full IDE command parity for JSX · committing any of this without explicit authorization.
