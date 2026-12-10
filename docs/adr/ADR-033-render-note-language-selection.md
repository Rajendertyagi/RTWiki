# ADR-033: Render Note Language Selection (JSX / TSX)

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorised 2026-12-08) |
| **Date** | 2026-12-08 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the content shape and compiler-language input of [ADR-031](ADR-031-jsx-note-direct-source.md): `source` gains a persisted `language` field and the compiler no longer guesses. ADR-031's direct-source decision, one-tree-row rule and the disabled-by-default gate remain. |
| **Remains unchanged** | The isolated `sandbox="allow-scripts"` frame without `allow-same-origin`, its in-`srcdoc` CSP, the versioned bridge and allowlisted operations, the watchdog, the oxbox compiler in a dedicated worker, and the "disabled by default" rule (ADR-028, ADR-007). |

## Context

The Render Note compiler originally asked OXC for `lang: 'jsx'` only. A note whose source is TypeScript/TSX therefore failed with a parse error ("Expected a semicolon or an implicit semicolon after a statement, but found none"), even though oxbox supports `js`, `jsx`, `ts` and `tsx`. Guessing between JSX and TSX is unreliable: some source is valid under both parsers with different meaning, and a failed parse says nothing about which language the author intended. The owner's `math` note (99 KB of typed React) is the concrete case.

## Decision

1. **Two explicit language choices**, stored per note: `jsx` (JavaScript + React JSX, default) and `tsx` (TypeScript + React JSX). Plain JavaScript is valid JSX, so there is no separate JavaScript option; declaration-only `dts` is not executable and is not offered.
2. **Persist the choice.** Render content is schema **v2**: `{version: 2, source, mode, enabled, language}` with `language: 'jsx' | 'tsx'` required. v1 documents are read as `jsx` in memory and become v2 on the next save, so existing notes stay accessible.
3. **One compiler implementation.** A single shared transform (`compiler-transform.ts`) is used by both the worker and the direct non-browser path. It performs exactly one OXC transformation with the stored language and `sourceType: 'unambiguous'`. There is no retry with another parser; syntax errors are reported as syntax errors.
4. **Keep compilation off the UI thread.** Browser compilation stays in the dedicated compiler worker. A worker infrastructure failure is reported to the user; the app no longer silently falls back to synchronous compilation on the UI thread. Direct compilation remains for non-browser tests.
5. **Matching editor highlighting.** The CodeMirror grammar follows the stored language: `javascript({ jsx: true })` for JSX and `javascript({ typescript: true, jsx: true })` for TSX.
6. **Scope.** OXC strips TypeScript syntax before execution; there is no type-checking and no package installation. The sandbox, bridge, React runtime and worker CSP are unchanged.

## Alternatives Considered

| Alternative | Reason for Rejection |
|------------|---------------------|
| Auto-detect JSX vs TSX by retrying on parse failure | Ambiguous by construction; a failure does not identify the intended language, and the error shown would depend on the second parser. |
| One `tsx` parser for everything | TSX rejects some otherwise-valid JSX/JS (e.g. generic arrow functions need a trailing comma) and hides the author's intent. |
| Separate JavaScript, JSX, TypeScript and TSX options | Four choices where two cover every renderable combination; `js` is valid JSX and TS (without JSX) is not a React component language here. |
| Keep `version: 1` and add an optional field | `strictObject` would accept documents with and without the field, making the compiler's input ambiguous. A version bump makes the upgrade explicit. |
| Fall back to main-thread compilation when the worker fails | Hides an infrastructure failure, blocks the UI, and duplicates the compiler path. |

## Consequences

**Positive:** TypeScript/TSX notes compile and render; the language is explicit and survives reloads; one compiler implementation serves both paths; the editor grammar matches the compiled language.

**Negative:** v1 notes are upgraded to v2 on their first save; a worker failure now surfaces as an error instead of a slower success.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| TSX-only syntax still fails in JSX mode | Low | The error is explicit; the user switches the selector to TSX. |
| Worker unavailable | Low | Clear error with retry; no UI-thread compile. |
| Stored language disagrees with source | Low | The author chooses; the compiler never guesses. |

## Revisit Conditions

If more languages become executable in the frame (for example a future non-JS runtime), or if language detection becomes reliable enough to be offered as an explicit, opt-in convenience.
