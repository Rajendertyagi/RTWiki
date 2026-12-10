# ADR-031: JSX Note — Source Stored Directly on the Page

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorised via the F4/R-B UX-fix task) |
| **Date** | 2026-11-30 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Only the linked-source workflow of [ADR-028](ADR-028-render-note-isolated-runtime.md): the companion Code Note, the link/source dropdown, the `Run as` selector and the manual Refresh. ADR-028 is not edited in place. |
| **Remains unchanged** | ADR-028's compiler (oxbox in a dedicated worker), the isolated `sandbox="allow-scripts"` iframe without `allow-same-origin`, the in-`srcdoc` CSP, the versioned message bridge and its three allowlisted operations, the watchdog, and the "disabled by default" rule. ADR-007, ADR-022 and ADR-024 are unchanged. |

> **Language-selection note (2026-12-08).** Stored Render content is now v2 with a required `language` (`jsx` | `tsx`), and the compiler uses that stored value instead of guessing; see [ADR-033](ADR-033-render-note-language-selection.md). v1 documents are read as `jsx`. Everything else in this ADR remains in force.

## Context

The visual/UX audit of 2026-11-30 measured the Render Note screen (finding F4, requirement R-B in [PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md](../PLAN_IMPORT_SEARCH_HTML_CODE_FILE.md)). The shared toolbar row was an empty 40px skeleton; `Run as`, `Refresh preview` and `Rendering off` lived in the page body; and creating one Render Note silently created a second companion Code Note, so the tree showed two rows for one note. The linked-source design in ADR-028 was the cause: the page held a reference to another page rather than its own content.

## Decision

1. A Render Note (JSX Note) stores its JSX source **directly** in `pages.content` as `RenderContentSchema.source`. The schema version stays at 1: `source` already means authored source text in the Code Note schema, and the plain-text and search extractors already read it as readable text. No new field is introduced.
2. Creating a Render Note creates exactly one page. `createPageCore` no longer auto-generates a companion Code Note, and the `code -> render` conversion copies the Code Note's source text into the new Render Note instead of creating a companion.
3. The workspace has no link dropdown, no `Run as` selector and no manual Refresh. `mode` is retained in the stored document for notes authored before this decision, but the workspace no longer exposes a control to change it; new notes default to `component`.
4. One `Enable rendering` toggle is published into the shared toolbar shell (ADR-022 / R-A) as the page's trailing control. Source edits recompile automatically after a short debounce (`RENDER_COMPILE_DEBOUNCE_MS`) and the isolated frame rebuilds from the new compiled code without a user action.
5. The compiler, sandbox, CSP, bridge and disabled-by-default rule are unchanged. Compilation is still a transformation, not a safety boundary; the iframe remains the boundary.

## Consequences

Easier: one tree row per note, one visible toggle, no two-page workflow to explain in the New Page dialog, and a card/search preview that shows the authored JSX instead of an opaque page id. Harder: a Render Note can no longer share one source across several notes — each note owns its copy.

## Risks

Stored Render Notes written before this decision have a page id in `source`. On this unreleased feature branch there is no production data to migrate; a future release that must read such rows needs an explicit conversion that resolves the referenced Code Note, rather than treating the id as JSX. The frame is still not a hard CPU/memory sandbox; the watchdog remains the termination path.

## Revisit Conditions

A requirement to share one JSX source across multiple notes, a shipped database containing legacy linked-source Render Notes, or a finding that automatic recompilation is too costly at the maximum source size.
