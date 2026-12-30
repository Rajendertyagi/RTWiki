import type { Page } from '@rtwiki/shared/contracts/pages'
import { PAGE_TYPE_REGISTRY } from '../features/pages/page-type-registry.js'

/**
 * Readable plain-text previews for dashboard cards and the status bar.
 *
 * The per-type reduction algorithms live in `page-plain-text.ts` and the
 * type → extractor mapping is owned by the page-type registry. This module is
 * the page-aware entry point: it hands the stored content to the registry's
 * extractor and applies the card's character cap. Keeping one entry point means
 * a card, a word count and a search hit cannot drift into three reductions.
 */

export {
  PREVIEW_MAX_BLOCK_DEPTH,
  richBlocksPlainText
} from '../features/pages/page-plain-text.js'

/**
 * Full plain-text reduction of a page's authored content (no truncation).
 * Shared by the dashboard preview and the status bar's word/character counts.
 */
export function pagePlainText(page: Page): string {
  return PAGE_TYPE_REGISTRY[page.pageType].extractPlainText(page.content ?? '')
}

/**
 * Truncates `text` to at most `maxUnits` UTF-16 code units without splitting
 * a surrogate pair. Matches Rust `truncate_utf16_boundary` so frontend and
 * backend produce identical valid Unicode prefixes.
 */
function truncateUtf16Boundary(text: string, maxUnits: number): string {
  if (maxUnits <= 0) return ''
  if (text.length <= maxUnits) return text
  const prev = text.charCodeAt(maxUnits - 1)
  const next = text.charCodeAt(maxUnits)
  if (prev >= 0xd800 && prev <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
    return text.slice(0, maxUnits - 1)
  }
  return text.slice(0, maxUnits)
}

export function pagePreviewText(page: Page, maxChars = 120): string {
  return truncateUtf16Boundary(pagePlainText(page), maxChars)
}
