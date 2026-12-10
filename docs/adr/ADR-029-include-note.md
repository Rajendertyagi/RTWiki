# ADR-029: Include Note — Read-Only Embedded Preview

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (owner-authorised via the Include Note audit-fix task) |
| **Date** | 2026-11-28 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. This ADR records the Include Note block semantics; it does not supersede [ADR-004](ADR-004-canonical-block-json-format.md), [ADR-006](ADR-006-rich-content-and-import-contract.md), or [ADR-008](ADR-008-page-hierarchy-and-workspace-tree.md). |

## Context

RTWiki needs a way to embed a referenced page inside another Rich Note without copying content. The Include block stores only the authoritative target page ID. The implementation must be read-only, safe, and must not create a second editor or autosave lifecycle.

## Decision

1. **Read-only inclusion.** The Include block renders a read-only card. It never mounts a BlockNote editor, Markdown workspace, or autosave hook. The card shows a "Read-only" badge and an Open action that navigates through RTWiki's normal page flow.

2. **Preview scope (F2 owner-accepted scope decision).** The Include block renders a read-only text/metadata preview derived live from the referenced page via the shared safe plain-text reducers (`page-plain-text.ts`), not a full rendered transclusion. HTML tags/scripts are stripped by the plain-text reducer; no authored HTML/JS is executed. No editor/autosave is mounted.

3. **File Note preview scope (F3 owner-accepted scope decision).** Include cards show metadata/text only for File Notes. No inline viewer is mounted inside an include card. The plan wording "metadata/preview only if viewer policy permits" needs owner alignment; a PENDING_ACTIONABLE item records this.

4. **Cycle and depth policy.** Resolution checks depth before lookup: `MAX_INCLUDE_DEPTH = 4`. A target already present in the ancestor chain is reported as a cycle. Both states render a clear non-destructive placeholder; no recursion or content copy occurs.

5. **Allowed targets and missing/deleted handling.** Living pages of includable types resolve to previews. Missing targets and trashed pages resolve to a missing state. Active Render Notes (`pageType: 'render'`) are excluded from inclusion and render an explicit excluded state.

6. **Authoritative ID recovery.** The block stores only `targetId`. Duplicate, trash, restore, and revision restore preserve the stored content including the include block's target ID. Resolution is live against current page data.

7. **Insertion surfaces.** The Include Note block is insertable from the Rich Note toolbar Insert menu and the slash menu through the shared insert-entry registry. The toolbar capability is `insert.include`; the insert entry key is `insert-include`.

## Alternatives Considered

| Alternative | Reason not chosen |
|-------------|-------------------|
| Full rendered transclusion (mount target page renderer inside card) | Too large/risky for this fix; would require careful isolation, nested editor/autosave prevention, and HTML/JS execution policy. The text/metadata preview is safe and explicit. |
| Inline file viewer inside include card | Would couple include cards to viewer policy/runtime and expand scope. Metadata/text only is honest and safe. |
| Copy rendered content into host page | Forbidden. It would duplicate content, break authoritative references, and create stale copies. |

## Consequences

- Include cards are safe and lightweight: no second editor, no autosave, no script execution.
- Users see a preview, not a full embedded document; opening the target page gives the full view.
- File Note includes show metadata/text only, even when a standalone File Note viewer could render the file.

## Risks

- The text/metadata preview may be less rich than users expect from "embed". The Read-only badge and card presentation make the scope visible.
- Plan wording for File Note include preview still needs owner alignment (tracked in PENDING_ACTIONABLE).

## Revisit Conditions

- Owner authorizes full rendered transclusion with explicit isolation/autosave guarantees.
- Owner aligns plan wording and authorizes inline file preview inside include cards.
- Include depth/cycle policy needs to change for a supported use case.