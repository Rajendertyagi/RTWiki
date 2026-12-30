import DOMPurify, { type Config } from 'dompurify'
import { micromark, type Options } from 'micromark'
import { defList, defListHtml } from 'micromark-extension-definition-list'
import { type Directive, directive, directiveHtml } from 'micromark-extension-directive'
import { extendedTable } from 'micromark-extension-extended-table'
import { frontmatter, frontmatterHtml } from 'micromark-extension-frontmatter'
import { gfm, gfmHtml } from 'micromark-extension-gfm'
import { math, mathHtml } from 'micromark-extension-math'
import { radioListItem, radioListItemHtml } from 'micromark-extension-misc-radio-list-item'
import { codes } from 'micromark-util-symbol'
import { UI_TEXT } from '../../config/index.js'
import { commentBlockRule, commentHtml, commentTextRule } from './comment-inline-rule.js'
import { extendedTableHtml } from './extended-table-html.js'
import { headingIdHtml, headingIdTextRule } from './heading-id-inline-rule.js'
import { highlightHtml, highlightTextRule } from './highlight-inline-rule.js'
import { isCalloutDirective, renderCalloutDirective } from './markdown-callouts.js'
import {
  COLUMN_CHILD_DIRECTIVE_NAME,
  COLUMNS_DIRECTIVE_NAME,
  type ColumnDirectiveInput,
  renderColumnChild,
  renderColumnsDirective,
  renderUnknownDirective,
  setColumnsDividerLabel
} from './markdown-columns.js'
import { createIncludeHandler, type MarkdownIncludeLookupResult } from './markdown-include.js'
import { mermaidHtml } from './markdown-mermaid.js'
import { mathTextGithubRule } from './math-inline-github-rule.js'
import { wikiLinkHtml, wikiLinkTextRule } from './wiki-link-inline-rule.js'

/**
 * The extension set: YAML/TOML frontmatter at the very start of the document
 * (consumed, never rendered — see {@link createMarkdownOptions}), plus
 * GitHub-Flavored Markdown, plus `$…$` inline and `$$…$$`
 * display maths, plus `==highlight==`, plus `%%comment%%` hidden text in both
 * forms — inline, and block (a `%%` line hiding to the next `%%`; swallowed
 * whole — see `comment-inline-rule.ts`), plus `* (x)` radio list items for
 * multiple-choice study notes, plus definition lists (`Term` followed by
 * `: definition`), plus stable heading ids (`## Title {#my-id}` →
 * `<h2 id="my-id">Title</h2>`, ATX headings only — see
 * `heading-id-inline-rule.ts`), plus extended-table cell markers (`>` →
 * `colspan`, `^` → `rowspan` — syntax from the pinned
 * `micromark-extension-extended-table`, HTML assembly hand-rolled in
 * `extended-table-html.ts` because the package generates no span HTML).
 *
 * Each extension has two halves — the first parses the syntax, the second
 * serialises it — and both are composed here, once, at module scope, so every
 * render shares one configuration and none of them can drift.
 *
 * ## Why the inline construct is ours and the rest is the package's
 *
 * `micromark-extension-math` decides inline maths by **marker count**, not by
 * character adjacency, and its only option is a boolean that governs marker count. It
 * therefore cannot express GitHub's rule, and with the default setting two dollar
 * amounts in a sentence became an equation — measured: `Pay $5 or $10 today.` and
 * `It cost $20,000 and $30,000 won.` both rendered as maths.
 *
 * So the package's **`flow`** is reused unchanged (display maths, `$$`, is correct
 * and is not the problem) and its **`text`** is replaced by
 * {@link mathTextGithubRule}, which implements the three adjacency conditions. The
 * serialiser, `mathHtml`, is the package's unchanged — it is the KaTeX renderer, it
 * is correct, and it matches on the token names the replacement deliberately keeps.
 *
 * **We now own this tokenizer instead of receiving it from a maintainer.** That is the
 * deliberate cost of correct behaviour and GitHub parity, and it is a real one: a bug
 * in it is ours to fix. It is one construct in one file, not a fork.
 *
 * ## `trust: false` is pinned, not defaulted
 *
 * KaTeX's `trust` flag gates `\href`, `\url`, `\htmlClass`, `\htmlId` and
 * `\includegraphics`. With it on, TeX in a note becomes an injection vector: a
 * study note containing `\href{javascript:alert(1)}{click}` would produce a live
 * link in RTWiki's own origin. It is set explicitly rather than left to KaTeX's
 * default so that a future KaTeX release cannot quietly change what the default
 * means. `tests/markdown-render.test.ts` asserts the effect, not the flag.
 *
 * ## `throwOnError: false` is deliberate
 *
 * With throwing enabled, one malformed expression in a note makes the whole
 * preview fail to render — a single typo would blank the page. Disabled, KaTeX
 * renders the source in its error colour, so the reader sees what they wrote and
 * the rest of the page survives.
 *
 * ## `[[page-id]]` note links, and why the options are a factory
 *
 * `[[<uuid>]]` is RTWiki's own text construct (`wiki-link-inline-rule.ts`),
 * keyed on `[` — the one code core micromark also claims for ordinary links.
 * Extension constructs are spliced before core ones, so the wiki construct
 * is attempted first at every `[` and must fail cleanly (rewind, never
 * swallow) for `[text](url)` and `[[a]](url)` to keep their ordinary-link
 * meaning. See that module for the full precedence table.
 *
 * The construct's serialiser needs a title resolver — the source carries
 * only the id — so the extension set is built by {@link createMarkdownOptions}
 * rather than written once as a constant. The module-level default is built
 * with no resolver, whose resolver returns `undefined` for every id: every
 * `[[<uuid>]]` then renders as the unresolved literal inside the broken-link
 * span, never as an anchor, and never throws. Callers that know living pages
 * (the Markdown workspace, in M2b) pass a resolver and memoize the resulting
 * options on the resolver alone — never on the draft, which changes per
 * keystroke.
 */
const baseMath = math()

/**
 * The `:::columns` handler, and the fallback for every name it does not claim.
 *
 * ## A handler emits with `this.tag`/`this.raw`, not by returning a string
 *
 * Measured: a handler that *returns* `"<i>x</i>"` emits nothing at all.
 * micromark's compiler calls each handler and **discards the return value** —
 * `micromark/lib/compile.js` calls `handle.call({...context}, token)` with no
 * assignment. Output is written through `this.tag(html)` (respects the image
 * alt-text tag suppression) or `this.raw(html)`.
 *
 * What the return value *does* control is one thing only, inside the
 * extension's own `exit()`: `found = result !== false`, which decides whether
 * the `'*'` fallback runs. So a named handler returns `false` to hand a name
 * over to the fallback, and anything else to keep it. The fallback's return
 * value is likewise only that flag.
 *
 * ## The `'*'` fallback is not defensive
 *
 * See `renderUnknownDirective`. The extension **buffers** a container's body
 * and hands it to the handler, so a container nothing writes is deleted along
 * with the rest of the document. Without this fallback,
 * `before\n\n:::warning\n**be careful**\n\nafter\n` renders as `<p>before</p>`
 * and loses two paragraphs silently. This is the measured reason the fallback
 * exists, and it is asserted by a test.
 *
 * ## All three directive kinds arrive here
 *
 * `directiveHtml` takes a record of name to handler, so one function sees
 * container, leaf and text directives alike, distinguished by `d.type`. That
 * is a structural property of the API rather than three separate
 * registrations: a leaf `::columns` and an inline `:::columns` reach this
 * fallback too, and are rendered inline rather than as a two-pane block.
 */
interface EmitContext {
  /** micromark's escaper. Apply to every value taken from the document. */
  encode: (value: string) => string
  /** Writes output respecting the image alt-text tag suppression. */
  tag: (value: string) => void
  /** Writes output verbatim. Used for `directive.content`, which is already
   *  compiled HTML and must not be escaped a second time. */
  raw: (value: string) => void
}

const DIRECTIVE_HTML_OPTIONS = {
  [COLUMNS_DIRECTIVE_NAME](this: EmitContext, directive: Directive): boolean | undefined {
    // A text directive is inline: emitting block-level panes into a paragraph
    // would be malformed HTML, and `:::columns` used inline is not a layout
    // request anyway. `false` hands it to the fallback, which renders it inline
    // and visibly. (Measured: a mid-line `:::columns` never reaches a handler
    // at all — it stays literal text — so this only fires for one on its own
    // line.)
    if (directive.type === 'textDirective') return false
    this.raw(renderColumnsDirective(this.encode, directive as ColumnDirectiveInput))
    return undefined
  },
  /*
   * One `:::column` child. It renders **itself**, completely.
   *
   * That is measured, not stylistic. Nested directives compile inside out, so
   * this handler always runs before the parent `::::columns` and its compiled
   * HTML is already sitting in the parent's `content` when the parent runs. So
   * there is no need to hand anything over — and passing it over through
   * micromark's compile-data store was tried and **lost content**: an orphan
   * `:::column` outside any `::::columns` was pushed onto the store, never
   * reached the output, and vanished. The parent finds its children in the
   * compiled string instead.
   */
  [COLUMN_CHILD_DIRECTIVE_NAME](this: EmitContext, directive: Directive): boolean | undefined {
    if (directive.type === 'textDirective') return false
    this.raw(renderColumnChild(this.encode, directive as ColumnDirectiveInput))
    return undefined
  },
  /*
   * `::page-break` — a leaf directive only.
   *
   * The emitted markup is a fixed string: no attribute or label from the
   * directive is ever interpolated, so there is nothing here for a document
   * to inject through. Any other kind (`:::page-break` as a container, or a
   * text directive) returns `false`, handing it to the `'*'` fallback below
   * exactly as an unclaimed name is handled — its content is preserved and
   * visible rather than swallowed by a handler that only knows how to emit
   * an empty break.
   */
  'page-break'(this: EmitContext, directive: Directive): boolean | undefined {
    if (directive.type !== 'leafDirective') return false
    this.tag('<div class="page-break"></div>')
    return undefined
  },
  '*'(this: EmitContext, directive: Directive): boolean | undefined {
    /*
     * A callout name is claimed before the fallback runs, so a `:::warning` becomes
     * a panel instead of the fallback's diagnostic box.
     *
     * The check is on the *name*, not on a list written here: `isCalloutDirective`
     * reads the same registry `renderCalloutDirective` does, so the set of names
     * that are callouts and the set that render as callouts cannot disagree.
     *
     * A text directive is handed back to the fallback, for the reason the columns
     * handler gives: `:::note` inline is not a panel request, and emitting a
     * `<div>` into a `<p>` would be malformed HTML.
     */
    if (directive.type !== 'textDirective' && isCalloutDirective(directive.name)) {
      this.raw(renderCalloutDirective(this.encode, directive as ColumnDirectiveInput))
      return undefined
    }
    this.raw(renderUnknownDirective(this.encode, directive as ColumnDirectiveInput))
    // `undefined` is the "handled, and there is nothing after me" signal. It is
    // written explicitly because the return type is `boolean | undefined` and a
    // bare `void` body would not satisfy it.
    return undefined
  }
}

// The divider's accessible name is user-facing text, so it comes from the UI text
// dictionary ([DEVELOPMENT_STANDARDS](../../docs/DEVELOPMENT_STANDARDS.md) §5.2)
// rather than being written into the feature module. Injected once at module
// scope so the render path stays a pure function of its input.
setColumnsDividerLabel(UI_TEXT.columnsResizeLabel)

/**
 * Options for {@link createMarkdownOptions} and {@link renderMarkdownWithOptions}.
 *
 * `resolvePageTitle` maps a canonical page id to its current title, or
 * `undefined` when the id is not a living page (never existed, or deleted —
 * one case, because the resolver only knows living pages). Omitting it
 * selects the default resolver, which returns `undefined` for every id.
 *
 * `resolvePageContent` maps a canonical page id to that page's Markdown
 * **source** for `:::include` transclusion, or `undefined` when the id is
 * not an includable Markdown page (unknown, deleted, or another page
 * type — the title resolver distinguishes the last case, which renders
 * the unsupported placeholder with a link). Omitting it selects the
 * default resolver, which returns `undefined` for every id, so every
 * include renders the missing placeholder and never throws.
 *
 * `hostPageId` is the page being rendered, when the caller knows it. It
 * seeds the include ancestor chain (`[hostPageId]`, empty when omitted),
 * so a page that includes itself is a cycle immediately — the same
 * seeding Rich Include uses. The Markdown workspace passes its own
 * `pageId`; file-note and theme callers omit it.
 */
export interface MarkdownRenderOptions {
  resolvePageTitle?: (id: string) => string | undefined
  resolvePageContent?: (id: string) => string | undefined
  resolveInclude?: (id: string) => MarkdownIncludeLookupResult
  onTargetReferenced?: (id: string) => void
  hostPageId?: string
}

/**
 * Builds the full micromark extension set: YAML/TOML frontmatter (consumed
 * at document start, never rendered), GFM, definition lists, `* (x)`
 * radio list items, directives, maths (package `flow`, our GitHub-adjacency
 * `text`), `==highlight==`, `%%comment%%` hidden text in both forms (inline
 * and block; consumed and discarded — nothing is emitted for the comment
 * itself), `[[page-id]]` note links (with an optional
 * `#fragment` naming a heading id on the target page), `{#id}` heading
 * ids on ATX headings, extended-table `>`/`^` cell markers, and
 * `:::include` transclusion of another Markdown page (see
 * `markdown-include.ts`).
 *
 * This is a factory rather than a module constant for one reason only: the
 * wiki-link serialiser needs the title resolver, which is caller state. Every
 * other extension is stateless and identical across calls. Callers that pass
 * a resolver must memoize the result on the resolver alone (stabilized with
 * `useCallback` at the call site) — never on the document draft, which
 * changes per keystroke and would rebuild the options on every keypress.
 *
 * The `:::include` handler needs the same resolvers plus the include
 * ancestor chain and depth, so the build is split in two: this internal
 * builder takes `(resolvers, ancestors, depth)` and its `renderTarget`
 * recursively builds and renders with the extended chain, while the
 * public {@link createMarkdownOptions} below delegates with the host
 * seeded as the first ancestor at depth 0. The recursion is bounded by
 * the handler's depth cap (see `markdown-include.ts`), and each level's
 * output is sanitised by {@link renderWithOptions} before the outer pass
 * re-sanitises the composed document.
 */
function buildMarkdownOptions(
  resolvers: MarkdownRenderOptions,
  ancestors: readonly string[],
  depth: number
): Options {
  const resolvePageTitle = resolvers.resolvePageTitle ?? ((): string | undefined => undefined)
  const resolvePageContent = resolvers.resolvePageContent ?? ((): string | undefined => undefined)
  const { resolveInclude, onTargetReferenced } = resolvers
  return {
    extensions: [
      // YAML (`---`) and TOML (`+++`) frontmatter, first and before GFM:
      // frontmatter is a document-start flow construct, so it must claim the
      // opening fence before core/GFM constructs can read that same `---` as
      // a thematic break or a setext heading underline. With the default
      // `anywhere: false` it is recognised only at the very start of the
      // document, so a `---` later in the document is unaffected (asserted by
      // test). Both presets are registered because notes in the wild carry
      // either fence; this phase only consumes the block — no metadata is
      // parsed into page fields and nothing is rendered from it (see
      // `frontmatterHtml` below).
      frontmatter(['yaml', 'toml']),
      gfm(),
      // Extended-table cell markers (`>` → colspan, `^` → rowspan), after
      // GFM: the constructs are text constructs that only fire at the start
      // of a table cell, so GFM's table tokenizer must own the cell first.
      // The package exports `extendedTable` as a plain extension object, not
      // a factory, so it is composed uncalled — measured against
      // `micromark-extension-extended-table@2.0.3`. Only the syntax half is
      // adopted: the package's HTML writes the marker characters back as
      // text and generates no span attributes (see `extended-table-html.ts`).
      extendedTable,
      // Definition lists (`Term` then `: definition`), after GFM. The package
      // exports `defList` as a plain extension object keyed on `:` (58) in
      // `document`, not as a factory, so it is composed uncalled — measured
      // against `micromark-extension-definition-list@2.0.2`. It only claims a
      // `:` line when a preceding paragraph can be the term and the marker is
      // followed by whitespace, so footnote definitions (`[^1]: …`, keyed on
      // `[`), directives (`::…`, whose second `:` is not whitespace) and a
      // lone `: definition` all fall through untouched; the tests pin each.
      defList,
      // `* (x)` / `* ( )` radio list items, after GFM: the construct relies on
      // `self._gfmTasklistFirstContentOfListItem`, a flag `gfm()` sets on the
      // tokenizer, so it only fires as the first content of a list item and
      // only when GFM ran first. See `radioListItemHtml()` below for why the
      // sanitiser needs no change for the markup it emits.
      radioListItem(),
      directive(),
      {
        // `flow` is the package's `$$` handling, kept verbatim. `text` is replaced.
        ...baseMath,
        text: { [codes.dollarSign]: mathTextGithubRule() }
      },
      // `==highlight==`, after maths: our own text construct, keyed on `=` (61),
      // which no other text construct in this composition claims. Hand-rolled
      // rather than `micromark-extension-highlight-mark` because that package's
      // runtime entry imports a test framework — see `highlight-inline-rule.ts`.
      { text: { [codes.equalsTo]: highlightTextRule() } },
      // Block `%%` comments, immediately before the inline form below: our
      // own flow construct, keyed on `%` (37) at block starts, which no other
      // flow construct in this composition claims — so its position among
      // the flow extensions is not load-bearing. It sits with its inline
      // sibling because both forms are one rule in one module
      // (`comment-inline-rule.ts`), and flow registration guarantees it is
      // attempted before content (paragraph) parsing can claim a `%%` line.
      // The construct refuses to interrupt a paragraph (`this.interrupt`
      // guard), so a mid-paragraph `%%` line still belongs to the inline
      // form below.
      { flow: { [codes.percentSign]: commentBlockRule() } },
      // Inline `%%comment%%` hidden text, after highlight: our own text
      // construct, keyed on `%` (37), which no other text construct in this
      // composition claims. Hand-rolled rather than a package because no
      // clean standalone `%%comment%%` package exists — see
      // `comment-inline-rule.ts`.
      { text: { [codes.percentSign]: commentTextRule() } },
      // `[[page-id]]`, after highlight: our own text construct, keyed on `[`
      // (91), which core micromark also claims for ordinary links. Extension
      // constructs splice before core ones, so this is attempted first at
      // every `[` and must rewind cleanly on anything that is not a complete
      // `[[<uuid>]]` — see `wiki-link-inline-rule.ts` for the precedence table.
      { text: { [codes.leftSquareBracket]: wikiLinkTextRule() } },
      // `{#id}` heading ids, after the wiki link: our own text construct,
      // keyed on `{` (123), which no other text construct in this composition
      // claims. It recognises the `{#id}` shape anywhere in inline text; the
      // ATX-heading gate lives in its serialiser (see
      // `heading-id-inline-rule.ts` for why the tokenizer cannot see the
      // heading token), so outside an ATX heading the slice stays literal.
      { text: { [codes.leftCurlyBrace]: headingIdTextRule() } }
    ],
    htmlExtensions: [
      // The serialiser half of frontmatter, first for the same reason as the
      // syntax half above. It buffers the block and discards it: nothing is
      // generated in the output HTML for frontmatter, so no sanitiser change
      // is needed and frontmatter content can never reach the output
      // (asserted by test).
      frontmatterHtml(['yaml', 'toml']),
      gfmHtml(),
      // Extended-table HTML assembly, immediately after `gfmHtml()` — the
      // position is load-bearing. micromark combines HTML extensions by
      // assignment in order, so a later handler for the same token+phase
      // replaces an earlier one: registering this after `gfmHtml()` makes
      // its `table`/`tableRow`/`tableData`/`tableHeader`/`tableHead`/
      // `tableBody` handlers replace gfm-table's, which is what lets a
      // `>`/`^` marker widen a cell whose tag gfm-table would already have
      // emitted. The package's own `extendedTableHtml` is deliberately not
      // registered (it only writes the marker characters back as text).
      // gfm-table's `codeTextData` handler is not replaced and keeps
      // unescaping `\|` in cells, because `extendedTableHtml` still stores
      // the alignment array under gfm-table's `tableAlign` key. No sanitiser
      // change is needed: `colspan`, `rowspan` and `align` survive
      // DOMPurify's html profile on `td`/`th` — asserted by test, so a
      // future profile narrowing is noticed there rather than silently
      // dropping the spans. See `extended-table-html.ts` for the full
      // placement rules and orphan-marker decisions.
      extendedTableHtml(),
      // `<dl>` / `<dt>` / `<dd>` for the definition-list construct above, after
      // GFM. `defListHtml` is likewise a plain object in 2.0.2, not a factory,
      // so it is composed uncalled. No sanitiser change is needed:
      // `MARKDOWN_SANITIZE_OPTIONS` uses DOMPurify's html profile, which
      // already allows `dl`, `dt` and `dd`, and the serialiser emits them with
      // no attributes — asserted by test, so a future profile narrowing is
      // noticed there rather than silently dropping definition lists.
      defListHtml,
      // `<input type="radio" disabled>` (plus `checked` when chosen) for the
      // radio construct above, after GFM for the same composition reason. No
      // sanitiser change is needed: `MARKDOWN_SANITIZE_OPTIONS` already allows
      // the `input` tag with `type`, `checked` and `disabled` attributes for
      // GFM task lists, so the radio markup survives with no profile widening.
      radioListItemHtml(),
      // After gfm: the directive extension's handlers cover different token types,
      // so the order is not load-bearing, and keeping our own after the packages
      // makes the composition read top-down as "GFM, maths, then RTWiki's own".
      // The `include` handler is built per render level (it closes over this
      // level's ancestors and depth) and spread over the shared options, so
      // every existing registration — columns, column, page-break and the
      // `'*'` fallback — is unchanged and the fallback still claims any
      // include the handler declines by returning `false`.
      directiveHtml({
        ...DIRECTIVE_HTML_OPTIONS,
        include: createIncludeHandler({
          resolvePageContent,
          resolveInclude,
          onTargetReferenced,
          resolvePageTitle,
          ancestors,
          depth,
          renderTarget: (source, nextAncestors, nextDepth) =>
            renderWithOptions(source, buildMarkdownOptions(resolvers, nextAncestors, nextDepth))
        })
      }),
      mathHtml({ throwOnError: false, trust: false }),
      // `<mark>` for the highlight construct above. It handles token types no
      // other extension here claims, so its position is not load-bearing.
      highlightHtml(),
      // The swallow for both `%%comment%%` constructs above (inline `comment`
      // and block `commentBlock`): it buffers the comment and discards it, so
      // nothing — not even a span — is emitted and no sanitiser change is
      // needed. The block form's trailing paragraph is a sibling token
      // outside `commentBlock`, so it renders normally. It handles token
      // types no other extension here claims, so its position is not
      // load-bearing.
      commentHtml(),
      // Anchors and broken-link spans for the `[[page-id]]` construct above.
      // It handles token types no other extension here claims, so its position
      // is not load-bearing either; it sits with RTWiki's own constructs.
      wikiLinkHtml(resolvePageTitle),
      // The deferred ATX opening tag (with the captured `id`, when the
      // heading carried a `{#id}`) and the swallow/literal decision for the
      // `{#id}` construct above. It replaces core's `atxHeadingSequence` and
      // `atxHeading` exit handlers, so it must sit with RTWiki's own
      // constructs rather than after a package that might claim the same
      // token types. No sanitiser change is needed: `MARKDOWN_SANITIZE_OPTIONS`
      // uses DOMPurify's html profile, which already allows the `id`
      // attribute — asserted by test, so a future profile narrowing is
      // noticed there rather than silently dropping heading ids.
      headingIdHtml(),
      // ` ```mermaid ` fences, as a placeholder. It replaces three of micromark's
      // own fenced-code handlers so it can read the info string and choose, and it
      // captures the default output rather than rewriting it — see that module for
      // why a fence that is not a diagram is still byte-identical.
      mermaidHtml()
    ]
  }
}

/**
 * The built extension set returned by {@link createMarkdownOptions}.
 *
 * Named for the callers that memoize it, and aliased to micromark's own
 * `Options` rather than inferred from the builder: the builder recurses
 * through `renderTarget`, so an inferred return type would reference
 * itself. The alias is the explicit annotation that breaks that cycle.
 */
export type MarkdownOptions = Options

/**
 * Builds the public extension set for one document render.
 *
 * Delegates to the internal builder with the include ancestor chain seeded
 * from `hostPageId` (`[hostPageId]` when given, empty otherwise) at depth
 * 0, and with default resolvers that return `undefined` for every id when
 * the caller supplies none — so the no-resolver default renders every
 * `:::include` as the missing placeholder, never as embedded content and
 * never by throwing. Callers that pass resolvers must memoize the result
 * on the resolvers alone, never on the document draft (see the internal
 * builder's note).
 */
export function createMarkdownOptions(options: MarkdownRenderOptions = {}): MarkdownOptions {
  return buildMarkdownOptions(options, options.hostPageId ? [options.hostPageId] : [], 0)
}

/**
 * The no-resolver default, built once at module scope for the callers that
 * have no living-page list to resolve against (file-note workspace, theme
 * showcase). Its resolver returns `undefined` for every id, so every
 * `[[<uuid>]]` renders as the unresolved literal inside the broken-link
 * span: it never emits an anchor and never throws. Its content resolver
 * likewise returns `undefined` for every id, so every `:::include`
 * renders the missing placeholder — the default path embeds nothing.
 */
const DEFAULT_MARKDOWN_OPTIONS = createMarkdownOptions()

/**
 * Renders Markdown source to a sanitised HTML string for preview.
 *
 * ## Security
 *
 * RTWiki forbids raw HTML execution inside Markdown, and the parser now enforces
 * that at the source rather than relying on the sanitiser alone: **micromark
 * escapes raw HTML**, so `<b>x</b>` arrives here as visible text `&lt;b&gt;x&lt;/b&gt;`
 * and never becomes an element. `marked` allowed it through, leaving the whole
 * burden on DOMPurify. The sanitiser still runs, because a parser bug must not be
 * the only thing standing between a document and script execution.
 *
 * ## Why the sanitiser profile includes MathML and SVG
 *
 * The profile was `{ html: true }`, which silently removed every `<math>` and every
 * `<svg>`. Measured: one of each in, zero of each out, while the surrounding
 * `<span class="katex-html">` survived byte-identically — so the damage was
 * invisible in a DOM snapshot. A KaTeX radical is a MathML `<msqrt>` with an SVG
 * overlay, so `\sqrt{2}` was losing both and rendering as a bare `2`, and maths
 * were invisible to a screen reader.
 *
 * **This is the reason maths work at all.** The profile was widened in anticipation
 * of them; `micromark-extension-math` is what makes the widening load-bearing. A
 * reader with a screen reader gets the MathML subtree, and everyone else gets the
 * SVG overlay.
 *
 * Widening the profile was checked against the attacks it could plausibly admit,
 * rather than assumed safe. Under the widened profile: `<script>`, `<img onerror>`,
 * `<svg><script>`, `<math><mtext><script>`, `<svg><animate onbegin>` and
 * `<iframe src=javascript:>` are all still neutralised. `tests/markdown-render.test.ts`
 * keeps that check, and re-runs it against real hostile TeX rather than only against
 * hand-written markup.
 */
/**
 * The sanitiser configuration, exported so it can be asserted directly.
 *
 * It is applied to *generated* markup as well as parsed source, and the two cases
 * are not the same risk. From Markdown source, raw HTML is escaped by the parser
 * and no MathML or SVG ever reaches this function — the only way such markup gets
 * here is an extension we wrote emitting it (KaTeX, a diagram). So the widened
 * profile widens what *our own* output is allowed to contain, not what a user's
 * keystrokes can, and this constant is where that boundary is written down.
 */
export const MARKDOWN_SANITIZE_OPTIONS: Config = {
  USE_PROFILES: { html: true, mathMl: true, svg: true, svgFilters: true },
  ADD_TAGS: ['input'],
  ADD_ATTR: ['type', 'checked', 'disabled'],
  FORBID_TAGS: [
    'style',
    'iframe',
    'form',
    'object',
    'embed',
    'link',
    'meta',
    'script',
    'frame',
    'frameset',
    'textarea',
    'select',
    'button',
    'base',
    'noscript'
  ]
}

function renderWithOptions(source: string, options: MarkdownOptions): string {
  const rawHtml = micromark(source, options)
  // DOMPurify's overloads return `TrustedHTML` when `RETURN_TRUSTED_TYPE` is on.
  // RTWiki does not enable that, and the value is injected as a string, so the
  // widening is asserted rather than cast: if trusted types were ever switched on,
  // this would stop compiling instead of silently changing the injected value.
  return DOMPurify.sanitize(rawHtml, MARKDOWN_SANITIZE_OPTIONS) as unknown as string
}

/**
 * Renders Markdown with an explicit title resolver for `[[page-id]]` links.
 *
 * Exists for callers (and tests) that know living pages; the existing
 * no-resolver callers keep using {@link renderMarkdown} and its module-level
 * default. The options are built per call here — a caller rendering on every
 * keystroke should use {@link renderMarkdownWithBuiltOptions} with a set
 * memoized on the resolver instead.
 */
export function renderMarkdownWithOptions(
  source: string,
  options: MarkdownRenderOptions = {}
): string {
  return renderWithOptions(source, createMarkdownOptions(options))
}

/**
 * Renders Markdown with a pre-built extension set.
 *
 * The set is opaque to callers: build it once with {@link createMarkdownOptions}
 * and memoize it on the resolver alone (never on the document draft), then pass
 * it here on every render. This is the path for a caller that renders on every
 * keystroke — it avoids rebuilding the micromark extension set per keypress,
 * which is the reason the options are a factory in the first place.
 */
export function renderMarkdownWithBuiltOptions(source: string, options: MarkdownOptions): string {
  return renderWithOptions(source, options)
}

export function renderMarkdown(source: string): string {
  return renderWithOptions(source, DEFAULT_MARKDOWN_OPTIONS)
}
