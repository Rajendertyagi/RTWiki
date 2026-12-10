import { UNSUPPORTED_BLOCK_MARKER } from '@rtwiki/shared/constants'

/**
 * Pure plain-text reductions for page content, shared by the page-type registry
 * (which owns the type → extractor mapping) and the dashboard/status-bar preview
 * helper. Keeping the algorithms here, with no page-type dispatch of their own,
 * is what lets the registry be the single place that decides which extractor a
 * type uses without creating a module cycle.
 */

interface BlockLike {
  type?: string
  text?: string
  /** Block props, e.g. an image's `caption`. */
  props?: { caption?: unknown }
  content?: unknown
  children?: unknown
}

/**
 * Prop names that are authored prose and so belong in the plain-text reduction.
 * A caption is the author's own description of a picture; anything else in
 * `props` is a URL or a style value and must stay out.
 */
const PROSE_PROP_NAMES = ['caption'] as const

/**
 * Block types whose `content` is machine source rather than readable prose.
 * LaTeX, Mermaid and mind-map source are not something a reader sees. The
 * server-side search extractor withholds the same types for the same reason.
 */
const SOURCE_ONLY_BLOCK_TYPES = new Set(['mathBlock', 'diagram', 'mindMap', 'hologramBlock'])

/** True when a block's `content` is a preserved unknown block, not prose. */
function isPreservationPayload(content: unknown): boolean {
  if (typeof content === 'string') return content.startsWith(UNSUPPORTED_BLOCK_MARKER)
  if (!Array.isArray(content)) return false
  const joined: string[] = []
  appendInlineText(content, joined, 0)
  return joined.join(' ').startsWith(UNSUPPORTED_BLOCK_MARKER)
}

/**
 * Depth cap for the walk, matching the server-side `SEARCH_MAX_BLOCK_DEPTH`.
 * A page body arrives over the network and rich content is not validated
 * server-side, so nesting is untrusted input. Degrading to partial text is the
 * point; throwing while drawing a card is not.
 */
export const PREVIEW_MAX_BLOCK_DEPTH = 64 as const

function beyondDepthCap(depth: number): boolean {
  return depth > PREVIEW_MAX_BLOCK_DEPTH
}

/**
 * Appends a table's own text, which lives in `content.rows[].cells[]` rather
 * than in a `children` array. Three cell shapes are read because BlockNote 0.54
 * produces the first and also accepts the other two on insert.
 */
function appendTableText(content: unknown, out: string[], depth: number): void {
  const rows = (content as { rows?: unknown } | undefined)?.rows
  if (!Array.isArray(rows)) return
  for (const row of rows) {
    const cells = (row as { cells?: unknown } | undefined)?.cells
    if (!Array.isArray(cells)) continue
    for (const cell of cells) {
      if (typeof cell === 'string') {
        if (cell.length > 0) out.push(cell)
      } else if (Array.isArray(cell)) {
        appendInlineText(cell, out, depth + 1)
      } else if (cell && typeof cell === 'object') {
        const inner = (cell as { content?: unknown }).content
        if (Array.isArray(inner)) appendInlineText(inner, out, depth + 1)
        else if (typeof inner === 'string' && inner.length > 0) out.push(inner)
      }
    }
  }
}

/** Appends readable text from an inline-content array. Only `text` is read. */
function appendInlineText(items: unknown, out: string[], depth: number): void {
  if (beyondDepthCap(depth)) return
  if (!Array.isArray(items)) return
  for (const item of items as unknown[]) {
    if (typeof item === 'string') {
      if (item.length > 0) out.push(item)
      continue
    }
    if (!item || typeof item !== 'object') continue
    const node: { text?: unknown; content?: unknown } = item
    if (typeof node.text === 'string' && node.text.length > 0) out.push(node.text)
    if (Array.isArray(node.content)) appendInlineText(node.content, out, depth + 1)
  }
}

/**
 * Reduces one BlockNote document to readable plain text. The traversal mirrors
 * the server-side search extractor so a card and a search hit cannot disagree.
 */
function textFromBlocks(blocks: unknown[], out: string[], depth: number): void {
  if (beyondDepthCap(depth)) return
  for (const block of blocks) {
    if (!block || typeof block !== 'object') continue
    const node = block as BlockLike

    // The preservation marker is checked FIRST and returns outright: a
    // codeBlock carrying it is containUnknownBlocks() output, not prose.
    if (isPreservationPayload(node.content)) continue

    if (typeof node.text === 'string' && node.text.length > 0) {
      out.push(node.text)
    }
    if (node.props) {
      for (const name of PROSE_PROP_NAMES) {
        const value = node.props[name]
        if (typeof value === 'string' && value.length > 0) out.push(value)
      }
    }
    if (!(typeof node.type === 'string' && SOURCE_ONLY_BLOCK_TYPES.has(node.type))) {
      if (Array.isArray(node.content)) {
        appendInlineText(node.content, out, depth)
      } else if (typeof node.content === 'string') {
        if (node.content.length > 0) out.push(node.content)
      } else if (node.content && typeof node.content === 'object') {
        appendTableText(node.content, out, depth + 1)
      }
    }
    if (Array.isArray(node.children)) {
      textFromBlocks(node.children, out, depth + 1)
    }
  }
}

/**
 * Reduces authored HTML to plain text. Two stripping passes bracket the entity
 * decode so authored text such as "&lt;svg&gt;" cannot decode into a visible
 * tag after stripping.
 */
function stripTags(html: string): string {
  const tagPattern = /<[/!a-zA-Z][^>]*>?/g
  return html
    .replace(/<script[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style[\s\S]*?<\/style>/gi, ' ')
    .replace(tagPattern, ' ')
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(tagPattern, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

/** Reduces authored Markdown to safe, readable plain text (no HTML round-trip). */
function markdownToPlainText(md: string): string {
  return md
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/^\s*>\s?/gm, '')
    .replace(/^\s*[-*+]\s+/gm, '')
    .replace(/^\s*\d+\.\s+/gm, '')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, '')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/[*_~]{1,3}([^*_~]+)[*_~]{1,3}/g, '$1')
    .replace(/^\s*([-*_]){3,}\s*$/gm, ' ')
    .replace(/[#*_~`>]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

/** Normalises a reduction the same way every page-type extractor does. */
function normalise(text: string): string {
  return text.replace(/\s+/g, ' ').trim()
}

/** Parses a stored JSON object, returning null for malformed/legacy content. */
function parseObject(content: string): Record<string, unknown> | null {
  if (!content) return null
  try {
    const parsed: unknown = JSON.parse(content)
    return parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null
  } catch {
    return null
  }
}

/**
 * Reduces a parsed BlockNote block array to plain text. Exported so the Rich
 * Note's live word count uses the same reduction as the card and status bar.
 */
export function richBlocksPlainText(blocks: unknown): string {
  if (!Array.isArray(blocks)) return ''
  const chunks: string[] = []
  textFromBlocks(blocks, chunks, 0)
  return normalise(chunks.join(' '))
}

/** Rich Note extractor: canonical BlockNote JSON → readable prose. */
export function richPlainText(content: string): string {
  if (!content) return ''
  try {
    const parsed: unknown = JSON.parse(content)
    return Array.isArray(parsed) ? richBlocksPlainText(parsed) : ''
  } catch {
    return ''
  }
}

/** HTML page extractor: canonical HTML-content JSON → readable prose. */
export function htmlPlainText(content: string): string {
  const parsed = parseObject(content)
  const html = parsed?.html
  return parsed?.version === 3 && typeof html === 'string' ? normalise(stripTags(html)) : ''
}

/** Markdown page extractor: canonical page JSON → readable prose. */
export function markdownPlainText(content: string): string {
  const parsed = parseObject(content)
  const md = parsed?.markdown
  return typeof md === 'string' ? normalise(markdownToPlainText(md)) : ''
}

/** Code Note extractor: the source is authored text, so it is readable as-is. */
export function codePlainText(content: string): string {
  const parsed = parseObject(content)
  const source = parsed?.source
  return typeof source === 'string' ? normalise(source) : ''
}

/** File Note extractor: the display name and detected format describe the file. */
export function filePlainText(content: string): string {
  const parsed = parseObject(content)
  const parts: string[] = []
  const displayName = parsed?.displayName
  const detectedFormat = parsed?.detectedFormat
  if (typeof displayName === 'string' && displayName.length > 0) parts.push(displayName)
  if (typeof detectedFormat === 'string' && detectedFormat.length > 0) parts.push(detectedFormat)
  return normalise(parts.join(' '))
}

/** Render Note extractor: the authored JSX source is the readable identity. */
export function renderPlainText(content: string): string {
  const parsed = parseObject(content)
  const source = parsed?.source
  return typeof source === 'string' ? normalise(source) : ''
}

/** Diagram pages surface no source text; the readable type label is the summary. */
export function emptyPlainText(_content: string): string {
  return ''
}
