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
 * A fragment (`#slug`) is accepted by the same shapes and scopes the
 * include: only the section starting at the ATX heading carrying
 * `{#<slug>}` is embedded (see {@link sliceMarkdownSection}). Without a
 * fragment the whole target page is included, as before.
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

/** Outcome of looking up an include target when using async document queries. */
export type MarkdownIncludeLookupResult =
  | { status: 'ready'; content: string }
  | { status: 'loading' }
  | { status: 'error' }
  | { status: 'unsupported'; title: string }
  | { status: 'missing' }

/** Dependencies for {@link createIncludeHandler}. */
export interface IncludeHandlerDeps {
  /**
   * The target page's Markdown **source**, or `undefined` when the id is
   * not an includable Markdown page (unknown, deleted, or another type).
   * The title resolver distinguishes the last case from the first two.
   */
  resolvePageContent: (id: string) => string | undefined
  /**
   * Optional richer lookup distinguishing loading, transport/server error,
   * unsupported page type, missing/deleted, and ready Markdown source.
   */
  resolveInclude?: (id: string) => MarkdownIncludeLookupResult
  /**
   * Optional observer called whenever a valid target UUID passes depth/cycle
   * checks, allowing the host to fetch referenced documents via TanStack Query
   * without introducing a second Markdown parser.
   */
  onTargetReferenced?: (id: string) => void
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
 * The fragment charset: letters, digits, underscore and hyphen, one or
 * more. This is the same charset a heading id accepts
 * (`heading-id-inline-rule.ts`) and a wiki-link fragment validates
 * (`wiki-link-inline-rule.ts`), so every fragment extracted here can name
 * a rendered heading id — and anything outside it is rejected outright
 * rather than passed to the section slicer.
 */
const FRAGMENT_PATTERN = /^[A-Za-z0-9_-]+$/

/** An include target recovered from a directive body: a page id, plus the optional heading fragment. */
export interface IncludeTarget {
  id: string
  fragment?: string
}

/**
 * Splits a `<uuid>[#fragment]` tail into its parts, validating both: the
 * id with {@link isUuid} and, when a `#` is present, the fragment against
 * {@link FRAGMENT_PATTERN}. An empty or out-of-charset fragment (including
 * a second `#`) rejects the whole target.
 */
function parseIncludeTail(tail: string): IncludeTarget | null {
  const hashIndex = tail.indexOf('#')
  if (hashIndex === -1) {
    return isUuid(tail) ? { id: tail } : null
  }
  const id = tail.slice(0, hashIndex)
  const fragment = tail.slice(hashIndex + 1)
  if (!isUuid(id) || !FRAGMENT_PATTERN.test(fragment)) return null
  return { id, fragment }
}

/**
 * Extracts the include target from a directive's compiled content, or
 * `null` when the body is not exactly one wiki link.
 *
 * Pure and exported for tests. The content is trimmed first (the compiler
 * leaves a trailing newline after the closing `</p>`), then matched in
 * full against the two measured shapes above — a partial match is a
 * rejection, so extra text or a second link can never slip through. The
 * id is the href after `#/page/` up to an optional `#fragment`, or the
 * literal inside `[[…]]` up to an optional `#fragment`; it is returned
 * only when {@link isUuid} accepts it and any fragment matches the
 * heading-id charset.
 */
export function extractIncludeTarget(contentHtml: string): IncludeTarget | null {
  const trimmed = contentHtml.trim()
  if (trimmed === '') return null

  const resolved = RESOLVED_INCLUDE_PATTERN.exec(trimmed)
  if (resolved !== null) {
    return parseIncludeTail(resolved[1] ?? '')
  }

  const broken = BROKEN_INCLUDE_PATTERN.exec(trimmed)
  if (broken !== null) {
    return parseIncludeTail(broken[1] ?? '')
  }

  return null
}

/**
 * The include target id only, for callers that do not scope by fragment.
 * A thin wrapper over {@link extractIncludeTarget}; a body whose fragment
 * is out of charset is rejected here exactly as there.
 */
export function extractIncludeTargetId(contentHtml: string): string | null {
  return extractIncludeTarget(contentHtml)?.id ?? null
}

/**
 * A fence run at line start: up to three spaces or tabs, then at least
 * three backticks or tildes. Deliberately simple — see
 * {@link sliceMarkdownSection}.
 */
const FENCE_PATTERN = /^[ \t]{0,3}(`{3,}|~{3,})/

/**
 * A closing fence run: the same line-start shape, but followed only by
 * optional spaces/tabs to end of line. A closing fence carries no info
 * string (CommonMark), so a line like ```` ```js ```` inside a fence is
 * content, not a closer — only the run length and character still have
 * to match the opener (checked by the caller).
 */
const FENCE_CLOSE_PATTERN = /^[ \t]{0,3}(`{3,}|~{3,})[ \t]*$/

/**
 * Any ATX heading line: one to six `#`, then either end of line or
 * whitespace and content. Seven or more `#` cannot match (the character
 * after the run is another `#`, neither whitespace nor end of line).
 */
const ATX_HEADING_PATTERN = /^(#{1,6})(?:[ \t]+.*)?$/

/** Escapes a literal string for interpolation into a regular expression. */
function escapeRegExp(literal: string): string {
  return literal.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/**
 * Slices one heading-scoped section out of a Markdown source: from the
 * first ATX heading line carrying `{#<slug>}` at its end, up to (not
 * including) the next ATX heading of the same or a higher level, or to
 * end of input. Returns `null` when no heading carries the slug.
 *
 * Pure and exported for tests. The heading-id syntax is the renderer's
 * own (`## Title {#my-id}` → `<hN id="my-id">`): ATX headings only, the
 * `{#slug}` marker at the end of the heading line. The slug is matched
 * literally (regex-escaped), so a slug containing `.` or `+` names only
 * that exact marker.
 *
 * Fence awareness is deliberately simple and line-based: a line starting
 * (after up to three spaces/tabs) with a run of at least three backticks
 * or tildes opens a fence (an info string after the run is allowed on
 * the opener), and a later line closes it only when it is a run of the
 * same character at least as long followed by nothing but optional
 * spaces/tabs to end of line — a closing fence carries no info string,
 * so an interior ```` ```js ```` line is content, not a closer. Lines
 * inside a fence are never headings — neither the target nor a section
 * boundary — so a heading-like line inside a fenced block neither starts
 * a section nor ends one, and the fence itself is kept whole inside the
 * slice. An unclosed fence swallows to EOF conservatively: boundary
 * headings inside an unclosed fence do not stop the section. Indented
 * code blocks, blockquote/list nesting and setext headings are not
 * modelled: heading ids only exist on ATX headings (M6c), and a section
 * slice is a source range, not a parse.
 *
 * Line endings: the source is split on `\n` and a trailing `\r` is
 * stripped per line for matching; the slice is joined with `\n`. The
 * recursive render normalises line endings anyway, so CRLF sources slice
 * identically to LF ones.
 */
export function sliceMarkdownSection(source: string, slug: string): string | null {
  const lines = source.split('\n').map((line) => (line.endsWith('\r') ? line.slice(0, -1) : line))
  const targetPattern = new RegExp(`^(#{1,6})[ \\t]+.*\\{#${escapeRegExp(slug)}\\}[ \\t]*$`)

  let fenceChar: string | null = null
  let fenceLength = 0
  let startIndex = -1
  let startLevel = 0
  let endIndex = lines.length

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index] ?? ''
    const fenceMatch = FENCE_PATTERN.exec(line)

    if (fenceChar !== null) {
      // Only a bare fence run closes: same character, at least as long as
      // the opener, and nothing after it but spaces/tabs. A run carrying
      // an info string (```js) is interior content, not a closer.
      const run = FENCE_CLOSE_PATTERN.exec(line)?.[1] ?? ''
      if (run[0] === fenceChar && run.length >= fenceLength) {
        fenceChar = null
        fenceLength = 0
      }
      continue
    }

    if (fenceMatch !== null) {
      const run = fenceMatch[1] ?? ''
      fenceChar = run[0] ?? '`'
      fenceLength = run.length
      continue
    }

    if (startIndex === -1) {
      const target = targetPattern.exec(line)
      if (target !== null) {
        startIndex = index
        startLevel = (target[1] ?? '').length
      }
      continue
    }

    const heading = ATX_HEADING_PATTERN.exec(line)
    if (heading !== null && (heading[1] ?? '').length <= startLevel) {
      endIndex = index
      break
    }
  }

  if (startIndex === -1) return null
  return lines.slice(startIndex, endIndex).join('\n')
}

/**
 * Builds the `include` directive handler for one render level.
 *
 * Returning `false` hands the directive to the `'*'` fallback in
 * `markdown-render.ts`, which renders it visibly — that is the outcome for
 * every non-container kind and every body that is not exactly one wiki
 * link, so malformed includes preserve their content instead of vanishing.
 * Every other outcome emits a visible box: the embedded content, or one of
 * the five placeholders (too-deep, cycle, unsupported, missing,
 * section-missing), checked in Rich Include's order — section-missing is
 * only reachable after a successful lookup, when a fragment names no
 * heading in the target.
 */
export function createIncludeHandler(
  deps: IncludeHandlerDeps
): (this: EmitContextLike, directive: Directive) => boolean | undefined {
  const {
    resolvePageContent,
    resolveInclude,
    onTargetReferenced,
    resolvePageTitle,
    ancestors,
    depth,
    renderTarget
  } = deps

  return function includeHandler(this: EmitContextLike, directive: Directive): boolean | undefined {
    if (directive.type !== 'containerDirective') return false

    const target = extractIncludeTarget(directive.content ?? '')
    if (target === null) return false
    const { id, fragment } = target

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

    onTargetReferenced?.(id)

    let source: string | undefined
    if (resolveInclude) {
      const lookup = resolveInclude(id)
      if (lookup.status === 'loading') {
        this.tag('<div class="rtwiki-include rtwiki-include--loading">')
        this.raw(this.encode(UI_TEXT.includeLoading))
        this.raw(' ')
        this.raw(this.encode(`[[${id}]]`))
        this.tag('</div>')
        return undefined
      }
      if (lookup.status === 'error') {
        this.tag('<div class="rtwiki-include rtwiki-include--error">')
        this.raw(this.encode(UI_TEXT.includeError))
        this.raw(' ')
        this.raw(this.encode(`[[${id}]]`))
        this.tag('</div>')
        return undefined
      }
      if (lookup.status === 'unsupported') {
        this.tag('<div class="rtwiki-include rtwiki-include--unsupported">')
        this.raw(this.encode(UI_TEXT.includeUnsupported))
        this.raw(' ')
        this.tag(`<a href="${buildInternalLinkHref(id)}">`)
        this.raw(this.encode(lookup.title))
        this.tag('</a>')
        this.tag('</div>')
        return undefined
      }
      if (lookup.status === 'missing') {
        this.tag('<div class="rtwiki-include rtwiki-include--missing">')
        this.raw(this.encode(UI_TEXT.includeMissing))
        this.raw(' ')
        this.raw(this.encode(`[[${id}]]`))
        this.tag('</div>')
        return undefined
      }
      source = lookup.content
    } else {
      source = resolvePageContent(id)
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
    }

    // Heading-scoped include: a fragment embeds only the section starting
    // at the heading carrying `{#<fragment>}`. Slicing happens after the
    // lookup (and after the depth/cycle guards above), so a missing page
    // still reports as missing and a cycle as a cycle; a page that exists
    // but has no such heading reports as section-missing instead of
    // silently embedding the whole page.
    let embedSource = source
    if (fragment !== undefined) {
      const sliced = sliceMarkdownSection(source, fragment)
      if (sliced === null) {
        this.tag('<div class="rtwiki-include rtwiki-include--section-missing">')
        this.raw(this.encode(UI_TEXT.includeSectionMissing))
        this.raw(' ')
        this.raw(this.encode(`[[${id}#${fragment}]]`))
        this.tag('</div>')
        return undefined
      }
      embedSource = sliced
    }

    // Already DOMPurify-sanitised by the recursive render; the outer pass
    // re-sanitises the composed document.
    const rendered = renderTarget(embedSource, [...ancestors, id], depth + 1)
    this.tag('<div class="rtwiki-include">')
    this.raw(rendered)
    this.tag('</div>')
    return undefined
  }
}
