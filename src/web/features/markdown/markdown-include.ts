import { buildInternalLinkHref, isUuid } from '@rtwiki/shared/schemas/page-links'
import type { Directive } from 'micromark-extension-directive'
import { UI_TEXT } from '../../config/index.js'
import { MAX_INCLUDE_DEPTH } from '../rich-editor/blocks/include-resolution.js'

/**
 * `:::include` transclusion for Markdown pages (M7b, plan F2).
 *
 * A container directive whose body is exactly one wiki link embeds the
 * target Markdown page's rendered content, read-only, inside the host page:
 *
 * ```
 * :::include
 * [[<uuid>]]
 * :::
 * ```
 *
 * ## Why the target id is extracted from compiled HTML, not from source
 *
 * `directiveHtml` handlers receive only the compiled `directive.content`
 * HTML — there is no source slice available to a handler (measured against
 * `micromark-extension-directive@4.0.0`: the handler argument carries
 * `name`, `type`, `attributes`, `label` and the compiled `content`, and
 * nothing else). So the handler cannot re-read the author's `[[<uuid>]]`
 * text. Instead {@link extractIncludeTargetId} accepts the compiled body
 * only when it is *exactly* one wiki-link output and nothing else, and
 * recovers the id from the href (resolved) or the literal (unresolved),
 * re-validating it with {@link isUuid}. Anything else — extra text, two
 * links, a non-UUID, an empty body — is not an include: the handler returns
 * `false` and the existing `'*'` fallback renders the body visibly, so
 * content is preserved and never swallowed (plan invariant 3).
 *
 * The accepted compiled shapes were measured against the real pipeline
 * (a lone wiki link as the directive body, trailing newline trimmed):
 *
 * | Body source              | `directive.content` (trimmed)                                       |
 * | ------------------------ | --------------------------------------------------------------------- |
 * | `[[<uuid>]]` resolved    | `<p><a href="#/page/<uuid>">Title</a></p>`                            |
 * | `[[<uuid>#slug]]`        | `<p><a href="#/page/<uuid>#slug">Title</a></p>`                       |
 * | `[[<uuid>]]` unresolved  | `<p><span class="rtwiki-broken-link">[[<uuid>]]</span></p>`           |
 * | `[[<uuid>#slug]]` unres. | `<p><span class="rtwiki-broken-link">[[<uuid>#slug]]</span></p>`      |
 *
 * A fragment (`#slug`) is accepted by the same shapes and ignored in v1:
 * the whole target page is included. Heading-scoped slicing is a recorded
 * fast-follow, not v1 scope.
 *
 * ## Guards mirror Rich Include, in the same order
 *
 * `resolveInclude` in `rich-editor/blocks/include-resolution.ts` checks
 * depth, then cycle (ancestor chain), then lookup, then exclusion. This
 * handler keeps that order — depth (`depth + 1 > MAX_INCLUDE_DEPTH`), then
 * `ancestors.includes(id)`, then the content/title lookup — so a circular
 * chain reports as a cycle even when every target exists, and an over-deep
 * chain degrades to a placeholder instead of recursing forever. The depth
 * cap itself is the Rich Include constant, imported rather than restated,
 * so the two surfaces cannot drift apart.
 *
 * ## Read-only v1, and frontmatter exclusion
 *
 * Embedded content is a live view, never a copy and never editable in the
 * host — the same deliberate divergence from Logseq/Trilium editable
 * embeds that Rich Include blocks (ADR-029) already take. The recursive
 * render consumes the target's frontmatter (the renderer's frontmatter
 * extension discards the block), so a target's frontmatter is never shown
 * inside the embed — consistent with Obsidian's transclusion behaviour
 * and deliberate, not an omission.
 *
 * ## Sanitisation
 *
 * The recursive render (`renderTarget`, supplied by `markdown-render.ts`)
 * returns DOMPurify-sanitised HTML, and the outer render pass re-sanitises
 * the composed document, so hostile target content cannot inject markup
 * through an include. Placeholder text and titles are written through
 * `this.encode`; the only interpolated attribute value is an href built
 * from a validated UUID via {@link buildInternalLinkHref}.
 */

/**
 * The emit context a directive handler writes through.
 *
 * Structurally identical to the `EmitContext` interface in
 * `markdown-render.ts` (`encode`/`tag`/`raw`), declared here rather than
 * imported so this module does not create a cycle with the composition
 * root that imports it. Structural typing makes the two interchangeable.
 */
export interface EmitContextLike {
  /** micromark's escaper. Apply to every value taken from the document. */
  encode: (value: string) => string
  /** Writes output respecting the image alt-text tag suppression. */
  tag: (value: string) => void
  /** Writes output verbatim. Used for already-compiled/sanitised HTML. */
  raw: (value: string) => void
}

/** Dependencies for {@link createIncludeHandler}. */
export interface IncludeHandlerDeps {
  /**
   * The target page's Markdown **source**, or `undefined` when the id is
   * not an includable Markdown page (unknown, deleted, or another type).
   * The title resolver distinguishes the last case from the first two.
   */
  resolvePageContent: (id: string) => string | undefined
  /** The target page's current title, or `undefined` for an unknown id. */
  resolvePageTitle: (id: string) => string | undefined
  /** Page ids already on the include chain, host first. */
  ancestors: readonly string[]
  /**
   * Include hops already taken to reach the host document: `0` for the
   * top-level render, incremented by each nested include.
   */
  depth: number
  /**
   * Renders a target's Markdown source with the extended ancestor chain
   * and depth. Supplied by `markdown-render.ts`, which owns the recursive
   * build; the returned HTML is already sanitised.
   */
  renderTarget: (source: string, ancestors: readonly string[], depth: number) => string
}

/**
 * The resolved-anchor shape: a single paragraph holding a single internal
 * link and nothing else. The link text is `[^<]*` because the wiki-link
 * serialiser writes the title through `this.encode`, so a title can never
 * contain a raw `<` — a nested tag therefore cannot match.
 */
const RESOLVED_INCLUDE_PATTERN = /^<p><a href="#\/page\/([^"]+)">[^<]*<\/a><\/p>$/

/**
 * The unresolved shape: a single paragraph holding a single broken-link
 * span whose text is the literal `[[<uuid>…]]` source.
 */
const BROKEN_INCLUDE_PATTERN = /^<p><span class="rtwiki-broken-link">\[\[([^\]]+)\]\]<\/span><\/p>$/

/**
 * Extracts the include target id from a directive's compiled content, or
 * `null` when the body is not exactly one wiki link.
 *
 * Pure and exported for tests. The content is trimmed first (the compiler
 * leaves a trailing newline after the closing `</p>`), then matched in
 * full against the two measured shapes above — a partial match is a
 * rejection, so extra text or a second link can never slip through. The
 * id is the href after `#/page/` up to an optional `#fragment`, or the
 * literal inside `[[…]]` up to an optional `#fragment`; it is returned
 * only when {@link isUuid} accepts it. The fragment is accepted and
 * ignored in v1 (the whole page is included).
 */
export function extractIncludeTargetId(contentHtml: string): string | null {
  const trimmed = contentHtml.trim()
  if (trimmed === '') return null

  const resolved = RESOLVED_INCLUDE_PATTERN.exec(trimmed)
  if (resolved !== null) {
    const hrefTail = resolved[1] ?? ''
    const hashIndex = hrefTail.indexOf('#')
    const id = hashIndex === -1 ? hrefTail : hrefTail.slice(0, hashIndex)
    return isUuid(id) ? id : null
  }

  const broken = BROKEN_INCLUDE_PATTERN.exec(trimmed)
  if (broken !== null) {
    const literal = broken[1] ?? ''
    const hashIndex = literal.indexOf('#')
    const id = hashIndex === -1 ? literal : literal.slice(0, hashIndex)
    return isUuid(id) ? id : null
  }

  return null
}

/**
 * Builds the `include` directive handler for one render level.
 *
 * Returning `false` hands the directive to the `'*'` fallback in
 * `markdown-render.ts`, which renders it visibly — that is the outcome for
 * every non-container kind and every body that is not exactly one wiki
 * link, so malformed includes preserve their content instead of vanishing.
 * Every other outcome emits a visible box: the embedded content, or one of
 * the four placeholders (too-deep, cycle, unsupported, missing), checked
 * in Rich Include's order.
 */
export function createIncludeHandler(
  deps: IncludeHandlerDeps
): (this: EmitContextLike, directive: Directive) => boolean | undefined {
  const { resolvePageContent, resolvePageTitle, ancestors, depth, renderTarget } = deps

  return function includeHandler(this: EmitContextLike, directive: Directive): boolean | undefined {
    if (directive.type !== 'containerDirective') return false

    const id = extractIncludeTargetId(directive.content ?? '')
    if (id === null) return false

    // Depth before cycle before lookup — the Rich Include order. A chain
    // deeper than the cap reports too-deep even if it is also circular,
    // and a cycle reports before any resolver is consulted.
    if (depth + 1 > MAX_INCLUDE_DEPTH) {
      this.tag('<div class="rtwiki-include rtwiki-include--too-deep">')
      this.raw(this.encode(UI_TEXT.includeTooDeep))
      this.raw(' ')
      this.raw(this.encode(`[[${id}]]`))
      this.tag('</div>')
      return undefined
    }

    if (ancestors.includes(id)) {
      this.tag('<div class="rtwiki-include rtwiki-include--cycle">')
      this.raw(this.encode(UI_TEXT.includeCycle))
      this.raw(' ')
      this.raw(this.encode(`[[${id}]]`))
      this.tag('</div>')
      return undefined
    }

    const source = resolvePageContent(id)
    if (source === undefined) {
      const title = resolvePageTitle(id)
      if (title !== undefined) {
        // The target exists but is not a Markdown page: it cannot be
        // embedded, so the placeholder links to it by title instead. The
        // href is built from the validated UUID; the title is encoded
        // text, never markup.
        this.tag('<div class="rtwiki-include rtwiki-include--unsupported">')
        this.raw(this.encode(UI_TEXT.includeUnsupported))
        this.raw(' ')
        this.tag(`<a href="${buildInternalLinkHref(id)}">`)
        this.raw(this.encode(title))
        this.tag('</a>')
        this.tag('</div>')
        return undefined
      }
      this.tag('<div class="rtwiki-include rtwiki-include--missing">')
      this.raw(this.encode(UI_TEXT.includeMissing))
      this.raw(' ')
      this.raw(this.encode(`[[${id}]]`))
      this.tag('</div>')
      return undefined
    }

    // Already DOMPurify-sanitised by the recursive render; the outer pass
    // re-sanitises the composed document.
    const rendered = renderTarget(source, [...ancestors, id], depth + 1)
    this.tag('<div class="rtwiki-include">')
    this.raw(rendered)
    this.tag('</div>')
    return undefined
  }
}
