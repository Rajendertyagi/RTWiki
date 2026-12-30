/**
 * Internal page links ("wiki links").
 *
 * Representation decision: an ordinary BlockNote link mark whose href is
 * `rtwiki://page/<pageId>`. The href is a plain string attribute, so the
 * installed editor preserves it verbatim through every save/load round-trip,
 * through paste, and through external HTML export. The stored identity is the page ID, so
 * renaming a page never breaks a link, and a deleted target is detectable by
 * simple ID lookup — a recreated page with the same title can never silently
 * reconnect an old link because IDs are UUIDs minted at creation.
 */

/**
 * App-owned relative URL form. A hash-style relative URL is chosen over a
 * custom scheme because the installed editor (TipTap-based) strips unknown
 * protocols when rendering link marks, while relative URLs pass validation
 * untouched. All link clicks are intercepted before any navigation.
 */
export const RTWIKI_LINK_PREFIX = '#/page/' as const

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/**
 * The canonical predicate for internal-link ids, used by the Markdown
 * `[[page-id]]` construct (F2) — the one place a new id is *minted into*
 * source text and later trusted enough to concatenate into an href.
 *
 * `parseInternalLinkHref` below deliberately stays loose (any id of 8+
 * characters): stored rich-editor links depend on that tolerance, and
 * tightening it would break links that already exist. This predicate is
 * therefore additive — it gates new Markdown wiki links only, and changes
 * nothing about how stored hrefs are read back.
 */
export function isUuid(value: unknown): value is string {
  return typeof value === 'string' && UUID_PATTERN.test(value)
}

/** Extracts the target page ID from an internal link href, or null. */
export function parseInternalLinkHref(href: string): string | null {
  if (!href.startsWith(RTWIKI_LINK_PREFIX)) return null
  const id = href.slice(RTWIKI_LINK_PREFIX.length)
  // Loose UUID-shape guard: enough to reject prose that merely starts with
  // the scheme, not enough to reject any future ID format.
  return id.length >= 8 ? id : null
}

export function buildInternalLinkHref(pageId: string): string {
  return `${RTWIKI_LINK_PREFIX}${pageId}`
}
