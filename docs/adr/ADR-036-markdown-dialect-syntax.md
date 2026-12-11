# ADR-036: Markdown Dialect Syntax

| Field | Value |
|-------|-------|
| **Status** | **Accepted** (the dialect features are implemented and audited; owner sign-off on this record pending) |
| **Date** | 2026-12-10 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | Nothing. It records the dialect decisions made under the Markdown parity plan; [ADR-017](ADR-017-markdown-engine-micromark.md) remains the engine decision. |
| **Remains unchanged** | [ADR-004](ADR-004-canonical-block-json-format.md) (BlockNote JSON is canonical for Rich Notes), [ADR-017](ADR-017-markdown-engine-micromark.md) (micromark is the engine), the DOMPurify sanitizer profile, and the portable data layout. |

## Context

RTWiki's Markdown page type supports four constructs that CommonMark and GFM do not define:

| Syntax | Meaning | Phase |
|--------|---------|-------|
| `[[<uuid>]]` | Internal note link; the source carries the id, the preview shows the target's current title | M2 |
| `==highlight==` | Highlighted text, rendered as `<mark>` | M1d |
| `::page-break` | Leaf directive; a page break in print and a dashed hint on screen | M1c |
| `* (x)` / `* ( )` | Radio list items for multiple-choice study notes | M5 |
| `Term` + `: definition` | Definition lists, rendered as `<dl>`/`<dt>`/`<dd>` | M6a |
| `---` / `+++` fence at document start | YAML/TOML frontmatter; consumed by the renderer, never rendered; parsed for a read-only properties panel | M6b, M7c1 |
| `## Title {#my-id}` | Stable heading id on ATX headings; `[[<uuid>#my-id]]` links to it | M6c |
| `>` / `^` table-cell markers | Extended tables: `>` widens the next cell (`colspan`), `^` widens the cell above (`rowspan`) | M6d |
| `%%...%%` inline / block | Hidden comments: swallowed in preview, export, outline, and search; dimmed in the editor | M7a, M7a2 |
| `:::include` + `[[<uuid>]]` | Transclusion: embeds another Markdown note live (or one `{#section}` of it), read-only, depth-capped with cycle detection | M7b |

These are not presentation hints: they change what a **stored document means**. A Markdown page's envelope stores the source verbatim, so a dialect construct is persisted as typed and re-interpreted on every render. ADR-004 establishes BlockNote JSON as canonical for Rich Notes; this ADR is the Markdown counterpart for the dialect layer.

The implementation needed a consistent policy for three recurring questions: whether to adopt a package or hand-roll a construct, how ids are validated, and how a reader can tell that a construct did not resolve. The Markdown parity plan (owner-approved) required an ADR for each dialect extension; this single record covers them all so the policy is written once.

## Decision

1. **The source is canonical and verbatim.** Dialect syntax is stored in the Markdown envelope exactly as typed and exported unchanged. Rendering is a pure function of the source: the same source always produces the same HTML, and no renderer-generated markup is written back. A title is never baked into a link's source — `[[<uuid>]]` carries only the id, so renaming the target cannot break the link.

2. **Dialect constructs are micromark extensions composed in one factory.** `createMarkdownOptions()` in `markdown-render.ts` builds the full extension set once per resolver; a module-level no-resolver default serves callers that have no page list. Every construct has a syntax half and an HTML half, registered together. The wiki-link and include serialisers are stateful halves (title/content resolvers, include ancestor chain), which is why the options are a factory rather than a constant.

3. **Package fit check before adoption.** A package is adopted only if its runtime entry is clean: no test framework or other development-only dependency in the shipped path, a small dependency surface, an MIT-compatible licence, and compatibility with the pinned micromark version. Two packages failed this check and were hand-rolled as self-contained text constructs following the `math-inline-github-rule.ts` precedent:
   - `micromark-extension-wiki-link@0.0.4` targets micromark ^2 and dates from 2021.
   - `micromark-extension-highlight-mark@1.2.0` imports `uvu/assert` (a test framework) in its runtime `lib/index.js` plus six dependencies.
   One package passed and was pinned at exactly `2.1.0`: `micromark-extension-misc-radio-list-item` (five small dependencies, no test framework in the runtime path, composes with the existing `gfm()` flag). A hand-rolled construct is ours to maintain; that cost is accepted only when the package is unfit.

   The backlog constructs (M6) applied the same check with three further outcomes:
   - **Adopted pinned:** `micromark-extension-definition-list@2.0.2` (seven small dependencies, no test framework in the runtime path) and the official `micromark-extension-frontmatter@2.0.0` (four small dependencies; its HTML half buffers and discards the block, so frontmatter is consumed and never rendered).
   - **Syntax adopted, HTML hand-rolled:** `micromark-extension-extended-table@2.0.3` tokenizes `>`/`^` cell markers but generates no span HTML (its README states this; its HTML half writes the markers back as text). RTWiki adopts its syntax half pinned at exactly `2.0.3` and hand-rolls the HTML assembly (whole-table buffering with grid placement), because spans mutate cells whose tags a streaming serialiser has already emitted. Marker semantics follow the upstream references (crossnote and mdast-util-extended-table): `>` widens the next cell to its right, `^` widens the cell above.
   - **Hand-rolled entirely:** `micromark-heading-id@2.0.0` is syntax-only with no HTML serializer, so it cannot emit `id` attributes in a micromark-compile pipeline. Heading ids are therefore a hand-rolled construct plus serialiser (ATX headings only; setext headings keep the marker literal). One measured limitation: DOMPurify's anti-clobbering check drops ids colliding with document/form built-ins (such as `target`) in real browsers; the marker is still swallowed and no sanitiser weakening was made for it.

   The extensions constructs (M7) applied the same check:
   - **Hand-rolled:** `%%comment%%` (no clean standalone micromark package exists) and `:::include` (a directive handler over the existing wiki-link shapes, with Rich Include's depth/cycle guards). Comments emit no HTML at all, so preview, export, outline, and search cannot leak hidden text; the one backend change is a narrow, owner-authorized strip in search extraction.
   - **Adopted pinned, lazy:** frontmatter parsers `yaml@2.9.1` (ISC) and `smol-toml@1.9.1` (BSD-3-Clause), zero runtime dependencies, loaded only via dynamic import when a fence is present and capped at 16 KiB. Metadata is display-only in this phase: values are atomic text (no Markdown rendering inside properties, following Obsidian's deliberate limitation), with `[[uuid]]` link segments clickable. Editable write-back and property search/sync remain deferred decisions.

4. **Ids are UUID-only for new note links.** A new canonical `isUuid` predicate gates the `[[ ]]` construct. `parseInternalLinkHref` deliberately stays loose (any id of 8+ characters) because stored Rich Note links depend on that tolerance; tightening it would break links that already exist. The two predicates are not interchangeable.

5. **Unresolved is one case.** An id that never existed and a deleted page are indistinguishable to a resolver that only knows living pages. Both render as the literal `[[<id>]]` inside a `<span class="rtwiki-broken-link">`, never as an anchor. The reader sees exactly what was written and the id survives for repair.

6. **Escapes and a compatibility matrix are mandatory.** Every dialect feature ships with a documented escape and a compatibility matrix covering: normal use, code span, fenced code, escaped form, malformed/unmatched input, sanitization, import/export round-trip, and unknown/deleted references where applicable. The supported page-break escape is `\:\:page-break`; `\::page-break` is measured to parse differently and is documented, not special-cased.

7. **Sync-scroll anchors are best effort.** The renderer emits no source offsets or block ids in v1, so the split Edit view anchors preview blocks to source text by the normalized first 40 code points. When fewer than half the text-bearing blocks anchor, both the cursor marker and automatic scrolling are disabled rather than showing a wrong marker. Repeated identical snippets remain inherently ambiguous without renderer-emitted offsets.

## Alternatives Considered

- **Adopt the wiki-link package.** Rejected: it targets an incompatible micromark major and is unmaintained.
- **Adopt the highlight package.** Rejected: its runtime entry imports a test framework, which would land in the client bundle for one delimiter pair.
- **Hand-roll radio lists too.** Rejected: the pinned package is clean, small, MIT, and composes with the existing GFM flag; duplicating it would add maintenance for no benefit.
- **Adopt the heading-id package.** Rejected: it is syntax-only with no HTML serializer, so it cannot emit `id` attributes in this pipeline; the construct and serialiser are hand-rolled instead.
- **Use the extended-table package's HTML half.** Rejected: it writes the marker characters back as text and generates no `colspan`/`rowspan` attributes (by its own README); only its syntax half is adopted, with hand-rolled HTML assembly.
- **Store rendered HTML instead of source.** Rejected: it would bake titles into links, break rename safety, and contradict the canonical-source model of ADR-004.
- **Emit source offsets or block ids from the renderer for exact sync.** Deferred: it would require a custom HTML extension over every block constructor or a second extension-matched pass, both larger than the feature earns. Text anchoring with an anchorage floor is the v1 trade-off.

## Consequences

**Positive:** one policy governs all dialect syntax; source stays portable and rename-safe; two packages were kept out of the client bundle; every construct has a measured escape and compatibility matrix; unresolved links are visible and repairable.

**Negative:** hand-rolled constructs are ours to maintain, including their tokenizer state machines and token-name contracts. The wiki-link construct deliberately does not parse inline markup inside a highlight or a link label inside link text — documented simplifications. Sync-scroll can mis-anchor repeated identical snippets.

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| A hand-rolled construct mishandles an edge case | Medium | Compatibility matrix tests, independent audits, and the math-rule precedent for the state-machine shape |
| A future package reintroduces a test framework into the runtime path | Medium | The fit check is a decision rule, not a one-time review; apply it to every new dialect dependency |
| Tightening id validation breaks stored links | Low | `isUuid` is additive and used only by new Markdown links; a compatibility test proves stored `#/page/<id>` links still parse |
| Sync-scroll marks the wrong block | Medium | Anchorage floor disables marker and scroll below half; repeated-snippet limitation documented |

## Revisit Conditions

- A new dialect construct requires an update to this ADR (syntax, escape, fit-check outcome, compatibility matrix).
- If the renderer starts emitting source offsets or block ids, the best-effort text-anchor decision (7) can be superseded by a new ADR.
- If a package that failed the fit check is later fixed, re-run the check before adopting it; do not grandfather it.
- [ADR-017](ADR-017-markdown-engine-micromark.md) §Maths was updated under owner authorization on 2026-12-10 to describe the options factory; no decision in ADR-017 changed.
