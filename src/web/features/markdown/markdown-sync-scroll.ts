/**
 * Best-effort one-way sync-scroll anchors for the Markdown split Edit view
 * (plan F4, invariant 5).
 *
 * The renderer emits no source offsets or block ids, so a preview block is
 * anchored to the source by its text: the normalized first ~40 code points
 * of the block are searched forward through the source from the last hit.
 * This is deliberately best-effort (Trilium's sync-scroll is one-way and
 * best-effort by its own docs). When fewer than half of the text-bearing
 * blocks anchor, the caller disables both the cursor marker and automatic
 * scrolling rather than showing a wrong marker on a half-anchored document.
 *
 * ## Repeated identical snippets — the documented limitation
 *
 * Forward search assigns occurrences in order: the first preview block with
 * a given anchor takes the first occurrence at or after the last hit, the
 * next identical block takes the next occurrence, and so on. That is correct
 * when preview order matches source order (the normal case), but it cannot
 * distinguish identical snippets from text alone. If the same snippet also
 * appears earlier inside a different construct (a code fence, a heading, a
 * quoted block), the anchor may land on that earlier occurrence and every
 * later identical block is then anchored relative to it. A miss does not
 * advance the search position, so one unanchored block cannot poison the
 * anchors after it — but repeated identical text remains inherently
 * ambiguous without renderer-emitted offsets, which v1 deliberately does
 * not add (plan F4 source-position decision).
 */

/** Maximum anchor length, in Unicode code points (plan invariant 5). */
export const ANCHOR_MAX_CODE_POINTS = 40

/**
 * Minimum fraction of text-bearing blocks that must anchor before the
 * marker and auto-scroll are enabled. Below this the caller disables both.
 */
export const MIN_ANCHORAGE_RATIO = 0.5

/**
 * The custom property the workspace writes on the active preview block.
 *
 * Written with `element.style.setProperty` (custom-property-only, allowed
 * by the inline-style gate) and consumed by the marker rule in
 * `markdown-content.css`, which stays token/calc-based for the S1 gate.
 * The value is a unitless flag (`1` when marked, absent otherwise); the
 * stylesheet multiplies it by a spacing token, so no length is authored
 * here.
 */
export const MARKER_PROPERTY = '--rtwiki-md-cursor-marker'

/** One top-level preview block, as the workspace reads it from the DOM. */
export interface PreviewBlockInput {
  element: Element
  text: string
}

/** A preview block anchored to a source offset. */
export interface Anchor {
  element: Element
  /** The block's text as read from the preview element. */
  text: string
  /** The normalized anchor text that was found in the source. */
  anchor: string
  /** UTF-16 offset in the source where the anchor was found. */
  sourceOffset: number
}

const ZERO_WIDTH_RE = /[\u200B-\u200D\uFEFF]/g

/**
 * Normalizes block text into an anchor (plan invariant 5): strip zero-width
 * characters (U+200B–U+200D, U+FEFF), trim, collapse internal whitespace
 * runs to one space, then take the first 40 Unicode code points via
 * `Array.from` — not UTF-16 slicing, which would split astral characters
 * (surrogate pairs) at the boundary.
 *
 * Zero-width characters are stripped first so a zero-width character sitting
 * between two spaces cannot leave a double space behind after collapsing.
 */
export function normalizeAnchor(text: string): string {
  const withoutZeroWidth = text.replace(ZERO_WIDTH_RE, '')
  const collapsed = withoutZeroWidth.trim().replace(/\s+/g, ' ')
  return Array.from(collapsed).slice(0, ANCHOR_MAX_CODE_POINTS).join('')
}

/**
 * Anchors preview blocks to source offsets by forward text search.
 *
 * For each block with a non-empty normalized anchor, the source is searched
 * from the last hit position. A hit anchors the block and advances the
 * search position past the hit; a miss leaves the block unanchored and does
 * **not** advance the search position, so a later block can still anchor to
 * text the missed block failed to match. Blocks with no text are skipped
 * entirely. See the module header for the repeated-snippet limitation.
 */
export function buildAnchors(blocks: Array<PreviewBlockInput>, source: string): Anchor[] {
  const anchors: Anchor[] = []
  let searchFrom = 0
  for (const block of blocks) {
    const anchor = normalizeAnchor(block.text)
    if (!anchor) continue
    const hit = source.indexOf(anchor, searchFrom)
    if (hit === -1) continue
    anchors.push({ element: block.element, text: block.text, anchor, sourceOffset: hit })
    searchFrom = hit + anchor.length
  }
  return anchors
}

/**
 * The fraction of text-bearing blocks that anchored.
 *
 * Blocks with no text (images, Mermaid placeholders, empty wrappers) are
 * excluded from both the numerator and the denominator: they carry no
 * anchorable text, so counting them would punish a document for blocks
 * that could never anchor. With zero text-bearing blocks nothing is
 * measured and the ratio is `0`, which is below {@link MIN_ANCHORAGE_RATIO}
 * and therefore disables sync — a document with nothing to anchor has
 * nothing to sync.
 */
export function anchorageRatio(blocks: Array<PreviewBlockInput>, anchors: Anchor[]): number {
  const textBearing = blocks.filter((block) => normalizeAnchor(block.text) !== '').length
  if (textBearing === 0) return 0
  return anchors.length / textBearing
}

/**
 * The anchor governing a source offset: the last anchor at or before it.
 *
 * Anchors from {@link buildAnchors} are in ascending source order, so this
 * is a single forward scan. A cursor before the first anchor has no
 * governing block (`null`); a cursor in an unanchored gap between blocks
 * resolves to the preceding anchored block, which is the best a text
 * anchor can do.
 */
export function findAnchorForOffset(anchors: Anchor[], offset: number): Anchor | null {
  let found: Anchor | null = null
  for (const anchor of anchors) {
    if (anchor.sourceOffset > offset) break
    found = anchor
  }
  return found
}
