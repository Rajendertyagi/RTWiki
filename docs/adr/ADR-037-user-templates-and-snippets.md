# ADR-037: User Templates and Snippets

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (implemented and audited on `feature/templates-snippets`; owner sign-off pending) |
| **Date** | 2026-12-11 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. It records the templates/snippets data-model decision; [ADR-036](ADR-036-markdown-dialect-syntax.md) remains the dialect-syntax record (authored on `feature/markdown-extensions`, since merged to `develop`). |
| **Remains unchanged** | [ADR-004](ADR-004-canonical-block-json-format.md) (canonical stored content per page type), [ADR-005](ADR-005-portable-data-layout.md) (portable data layout and backup model), and the single-parent page tree. |

## Context

RTWiki shipped hardcoded rich-note presets (`RICH_TEMPLATES`: blank/subject/chapter/revision)
chosen in the new-page dialog, but users could not define their own templates, and there was no
way to reuse a fragment across notes. Trilium's model (studied from its primary docs) is:
template notes marked with a `#template` label, instances linked by a `~template` relation,
content copied on assignment, child notes deep-duplicated, plus snippet notes inserted via
`/snippet` in the matching editor.

RTWiki has no label/relation attribute system, so Trilium's mechanism does not transfer
directly. The decision below adapts the *outcomes* (reusable whole-note skeletons and reusable
fragments) to RTWiki's existing page model with the smallest schema change that supports them.

## Decision

1. **Two boolean flags, one migration.** Migration `017_template_snippet_flags` adds
   `is_template` and `is_snippet` (`INTEGER NOT NULL DEFAULT 0`) to both `pages` and
   `page_revisions`, following the 016 icon/color precedent: revision snapshots capture and
   restore flag state, so undo/restore-to-revision cannot silently drop a marking.
   A page may carry either or both flags. Existing rows backfill to unflagged.

2. **Backup compatibility is exact-match, as with every migration.** This repo's backup
   validator requires exact `_migrations` set equality in both directions
   (`schema-missing-migration` / `schema-too-new`). After 017, pre-migration backups are
   rejected by new builds and post-migration backups by old builds. No silent cross-version
   acceptance was added; the 016→017 upgrade path is tested instead.

3. **Template application is a server-side verbatim copy.** `POST /api/pages` accepts an
   optional `templateId`. The server loads the template and rejects missing, trashed, or
   non-template ids with a 400 and **no page written**. On success the template wins for
   type, content, icon, and color (client-sent values for those fields are ignored);
   content is copied byte-for-byte from the stored canonical string (rich JSON, Markdown
   envelope, code envelope, or file bytes reference alike) and search/link indexing proceeds
   from the copy. The dialog title always comes from the user. Built-in rich presets keep
   their existing client-side path and are unaffected.

4. **Duplicate clears both flags.** `duplicatePage` copies a page as an ordinary page
   (`is_template = 0`, `is_snippet = 0`): template/snippet status is never silently cloned.
   Flag toggles go through the existing versioned PATCH update path, so they participate in
   optimistic concurrency and revision capture like any other field change.

5. **Visibility is normal; pickers filter.** Template and snippet pages are ordinary pages
   in the tree and in search (badged in the tree with an icon and accessible label). Only
   the template picker, snippet completions, and the `template=true` / `snippet=true` list
   filters (strict: only the literal `true` is accepted, anything else is a 400; trashed
   pages always excluded) select by flag.

6. **Snippet insertion is plain insertion, per surface.**
   - *Markdown:* a `/snippet` completion source (same factory/ref pattern as wiki-link
     completion) triggered by `matchBefore(/\/snippet(?:[ \t]+[^\n]*)?$/)`, filtered by
     title (cap 8, `filter: false`, no `validFor` so options narrow per keystroke),
     inert inside code spans/fences via the syntax-tree guard, replacing the whole trigger
     span with the snippet's Markdown source.
   - *Code:* the same trigger/filter contract plumbed through `CodeEditor`'s existing
     `extraExtensions` seam. Because a `CompletionSource` is not an `Extension` and code
     grammars load per-note, the extension registers `autocompletion({ override })` with a
     combined source that returns snippet results on a `/snippet` match and otherwise
     delegates to the active language's autocomplete sources (merging results), preserving
     built-in language completion.
   - *Rich:* a `/snippet` suggestion menu (self-gated: unmounted when no rich snippets
     exist) that inserts the snippet's parsed BlockNote blocks after the caret block.
   Snippet filtering/extraction is single-sourced in `src/web/features/snippets/snippet-sources.ts`
   (`listTextSnippets` for Markdown/Code envelope extraction, `listRichSnippets` for parsed
   blocks); invalid stored content is excluded at list level. Snippets are copies, unlike
   live `:::include` transclusion.

7. **Known limitations (recorded, not hidden).**
   - The code-editor guard is a heuristic (`/comment|string/i` ancestor names vary by
     language); the distinctive `/snippet` trigger keeps the risk low.
   - Merged multi-source completion results drop `validFor` (re-query per keystroke);
     single-source results are returned intact.
   - Rich insertion always lands *after* the caret block (the cleared trigger block
     remains, usually an empty paragraph), matching existing insert precedents.
   - Template application copies content only: no child-note deep duplication, no
     `child:template` auto-apply, no default-parent relations, no title expressions.
     Those Trilium mechanisms need a relations system RTWiki does not have.

## Alternatives Considered

- **Trilium's label/relation model (`#template`, `~template`, `~child:template`).**
  Rejected for v1: RTWiki has no attribute system; building one to support templates would
  dwarf the feature. Two booleans carry the same user-visible outcomes for marking and picking.
- **Frontmatter flags (`template: true` in Markdown frontmatter).** Rejected: only covers
  Markdown pages, while templates/snippets must work for rich and code pages too.
- **Client-side copy (fetch template content, create with it).** Rejected: the server copy
  is atomic (invalid template ⇒ no page), validates type/icon/color in one place, and keeps
  the dialog free of per-type content handling.
- **Child-note deep duplication on template apply.** Deferred: needs subtree-copy semantics
  (id remapping, link rewriting) that deserve their own phase; content-only copy ships first.
- **Editable includes / box sizes (Trilium).** Not part of this ADR; includes remain
  read-only full-width embeds (see ADR-036 branch work).

## Consequences

**Positive:** users can define reusable note skeletons for every page type and reusable
fragments for Markdown, Code, and Rich notes; marking is a tree-menu toggle; template
creation is atomic and validated server-side; flag state survives revisions and restores.

**Negative:** two more booleans on the page row and in every select/insert/update list;
cross-version backups are rejected after 017 (existing validator behavior, now documented);
snippet lists are computed from the already-loaded page collection, so very large vaults
pay a filter pass per completion invocation (bounded by the cap-8 slice after filtering).

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| Migration breaks existing databases | Low | Additive columns with defaults; fresh + 016→017 upgrade tests; backup validator unchanged |
| Revision restore drops flag state | Low | Flags on `page_revisions` + snapshot capture/restore wiring mirroring 016; round-trip test |
| Invalid templateId creates a partial page | Low | Validation before insert inside the create transaction; count-unchanged tests |
| Snippet completion fires in code contexts | Low | Syntax-tree guard (Markdown) / ancestor heuristic (Code); inertness tests |
| Rich snippet JSON is malformed | Low | Excluded at list level; insertion guards empty blocks and missing caret |

## Revisit Conditions

- Child-note duplication, `child:template` auto-apply, default parents, or title
  expressions require a relations/attributes decision — a new ADR, not an amendment here.
- If a general attributes system (labels/relations) is ever adopted, these flags should be
  re-expressed in it and this ADR superseded.
- Editable includes or include box sizes (Trilium-style) are separate features; they do not
  change this ADR.
