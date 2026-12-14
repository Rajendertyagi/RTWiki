import { MAX_TEXT_SOURCE_CHARS } from '@rtwiki/shared/constants'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import { MAX_RICH_BLOCK_DEPTH, validateRichDocument } from '@rtwiki/shared/schemas/rich-content'
import {
  MAX_VISUAL_PAGE_BLOCKS,
  parseVisualPageContent,
  serializeVisualPageBlocks,
  VISUAL_PAGE_DIAGRAM_LANGUAGES,
  type VisualPageDiagramLanguage
} from '@rtwiki/shared/schemas/visual-page-content'

/**
 * Diagram source extraction for external AI reads (ADR-057).
 *
 * Reads Mermaid/PlantUML/Graphviz source out of stored page content without
 * rendering or executing anything: rich `diagram`/`mindMap` blocks are walked
 * recursively, and dedicated Diagram pages are parsed through the versioned
 * visual-page schema. Entries are addressed by traversal `index` — stored
 * block ids are optional and may repeat, so they are informational only.
 *
 * This module must never import `@blocknote/core`: its entry point pulls
 * Tiptap/ProseMirror/DOM code into the server (see `rich-content.ts`). The
 * plain-text join below is a local join in the spirit of BlockNote's
 * `plainContentToString` (see its comment for the link-node caveat).
 */

/** One diagram source on a page, addressed by traversal `index`. */
export interface DiagramEntry {
  index: number
  /** Stored block id when the block carries one; absent otherwise. */
  blockId?: string
  language: VisualPageDiagramLanguage
  source: string
  /** True when `source` was cut to {@link MAX_TEXT_SOURCE_CHARS}. */
  truncated: boolean
}

export type DiagramExtractionResult =
  | { ok: true; diagrams: DiagramEntry[] }
  | { ok: false; error: string }

/** Block types carrying diagram source. `mindMap` is a read-only alias. */
const DIAGRAM_BLOCK_TYPES: ReadonlySet<string> = new Set(['diagram', 'mindMap'])

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/**
 * Joins inline content to plain text with no separator. Text nodes are taken
 * verbatim and a bare string is already plain content. BlockNote 0.57's
 * `PlainContent` has no link node, so recursing into a node's nested
 * `content` is a defensive extension for stored shapes that carry one, not a
 * mirror of the library. Depth is capped so hostile stored JSON cannot
 * exhaust the stack through nested inline arrays.
 */
function plainContentToString(content: unknown, depth = 0): string {
  if (typeof content === 'string') return content
  if (!Array.isArray(content) || depth > MAX_RICH_BLOCK_DEPTH) return ''
  let out = ''
  for (const node of content) {
    if (typeof node === 'string') {
      out += node
      continue
    }
    if (!isRecord(node)) continue
    if (typeof node.text === 'string') out += node.text
    if (Array.isArray(node.content)) out += plainContentToString(node.content, depth + 1)
  }
  return out
}

/** Normalises a stored language value against the shared union. */
function normalizeLanguage(value: unknown): VisualPageDiagramLanguage {
  return typeof value === 'string' &&
    (VISUAL_PAGE_DIAGRAM_LANGUAGES as readonly string[]).includes(value)
    ? (value as VisualPageDiagramLanguage)
    : 'mermaid'
}

function toEntry(entry: {
  index: number
  blockId?: string
  language: VisualPageDiagramLanguage
  source: string
}): DiagramEntry {
  const truncated = entry.source.length > MAX_TEXT_SOURCE_CHARS
  return {
    index: entry.index,
    ...(entry.blockId !== undefined ? { blockId: entry.blockId } : {}),
    language: entry.language,
    source: truncated ? entry.source.slice(0, MAX_TEXT_SOURCE_CHARS) : entry.source,
    truncated
  }
}

/**
 * Depth-first walk over rich blocks through `children`. A top-level block is
 * depth 1 (the `rich-content.ts` convention); nothing deeper than
 * {@link MAX_RICH_BLOCK_DEPTH} is read, and the walk stops once
 * {@link MAX_VISUAL_PAGE_BLOCKS} entries are collected. Table cells are not
 * walked: they hold inline content, not blocks.
 */
function walkRichBlocks(blocks: readonly unknown[], depth: number, out: DiagramEntry[]): void {
  if (depth > MAX_RICH_BLOCK_DEPTH) return
  for (const block of blocks) {
    if (out.length >= MAX_VISUAL_PAGE_BLOCKS) return
    if (!isRecord(block)) continue
    if (typeof block.type === 'string' && DIAGRAM_BLOCK_TYPES.has(block.type)) {
      const props = isRecord(block.props) ? block.props : undefined
      out.push(
        toEntry({
          index: out.length,
          blockId: typeof block.id === 'string' ? block.id : undefined,
          language: normalizeLanguage(props?.language),
          source: plainContentToString(block.content)
        })
      )
    }
    if (Array.isArray(block.children)) walkRichBlocks(block.children, depth + 1, out)
  }
}

/**
 * Extracts diagram sources from stored page content.
 *
 * Rich pages are parsed as the canonical BlockNote JSON array only — not the
 * `{ blocks }` tolerance search extraction applies — and an empty rich page
 * (`content === ''`) reads as no diagrams. Non-empty malformed rich content
 * and malformed diagram-page content are errors (the route answers 422)
 * rather than an empty list, so corruption is visible instead of silent.
 * Every other page type carries no diagrams.
 */
export function extractDiagrams(pageType: PageType, content: string): DiagramExtractionResult {
  if (pageType === 'diagram') {
    const parsed = parseVisualPageContent(content)
    if (!parsed.ok) return { ok: false, error: parsed.error }
    return {
      ok: true,
      diagrams: parsed.value.blocks
        .slice(0, MAX_VISUAL_PAGE_BLOCKS)
        .map((block, index) =>
          toEntry({ index, blockId: block.id, language: block.language, source: block.source })
        )
    }
  }
  if (pageType !== 'rich') return { ok: true, diagrams: [] }
  if (content === '') return { ok: true, diagrams: [] }
  let data: unknown
  try {
    data = JSON.parse(content)
  } catch {
    return { ok: false, error: 'Stored rich content is not valid JSON.' }
  }
  if (!Array.isArray(data)) {
    return { ok: false, error: 'Stored rich content is not a block array.' }
  }
  const diagrams: DiagramEntry[] = []
  walkRichBlocks(data, 1, diagrams)
  return { ok: true, diagrams }
}

export type DiagramIndexParseResult = { ok: true; index: number } | { ok: false }

/**
 * Parses a `:index` path parameter as a plain decimal non-negative integer.
 *
 * `Number(raw)` alone is too permissive for an address: it accepts hex
 * (`0x10`), exponent (`1e1`) and whitespace (`'  '` → 0) forms that no list
 * endpoint ever emits. Only an all-digits string is a valid address; a digit
 * string beyond the safe-integer range is still a valid integer format, so
 * it is addressed as out of range (the list is capped at 50) rather than as
 * malformed.
 */
export function parseDiagramIndex(raw: string): DiagramIndexParseResult {
  if (!/^[0-9]+$/.test(raw)) return { ok: false }
  const value = Number(raw)
  if (!Number.isSafeInteger(value)) return { ok: true, index: Number.MAX_SAFE_INTEGER }
  return { ok: true, index: value }
}

export type UpdateDiagramResult =
  | { ok: true; content: string }
  | { ok: false; error: string; reason: 'malformed' | 'not_found' }

interface RichUpdateState {
  /** Diagram blocks seen so far, in extraction traversal order. */
  count: number
  found: boolean
}

/**
 * Depth-first search for the diagram block at `targetIndex`, mirroring
 * {@link walkRichBlocks} exactly (same order, depth cap and 50-entry cap) so
 * an index from the read list addresses the same block here. The found block
 * is mutated in place: a bare-string content stays a string, a
 * `PlainContent[]` becomes a single text node, and `props.language` is set
 * only when a language is provided, preserving every other prop.
 */
function findAndUpdateRichBlock(
  blocks: readonly unknown[],
  depth: number,
  targetIndex: number,
  source: string,
  language: VisualPageDiagramLanguage | undefined,
  state: RichUpdateState
): void {
  if (depth > MAX_RICH_BLOCK_DEPTH || state.found) return
  for (const block of blocks) {
    if (state.found) return
    if (state.count >= MAX_VISUAL_PAGE_BLOCKS) return
    if (!isRecord(block)) continue
    if (typeof block.type === 'string' && DIAGRAM_BLOCK_TYPES.has(block.type)) {
      if (state.count === targetIndex) {
        block.content = Array.isArray(block.content)
          ? [{ type: 'text', text: source, styles: {} }]
          : source
        if (language !== undefined) {
          block.props = isRecord(block.props) ? { ...block.props, language } : { language }
        }
        state.found = true
        return
      }
      state.count += 1
    }
    if (Array.isArray(block.children)) {
      findAndUpdateRichBlock(block.children, depth + 1, targetIndex, source, language, state)
    }
  }
}

/**
 * Rewrites one diagram source in stored page content (ADR-057 Phase 4).
 *
 * Pure content surgery: nothing is rendered or executed, and persistence
 * (CAS, revision capture, search reindex) stays with the normal page-update
 * service path in the caller. Rich pages are walked with the same traversal
 * and caps as extraction; diagram pages go through the versioned schema, so
 * a v1 page serialises back as v2. Malformed stored content is reported
 * distinctly from an out-of-range index so the route can answer 422 vs 404.
 */
export function updateDiagramSource(
  pageType: PageType,
  content: string,
  index: number,
  source: string,
  language?: VisualPageDiagramLanguage
): UpdateDiagramResult {
  if (pageType === 'diagram') {
    const parsed = parseVisualPageContent(content)
    if (!parsed.ok) return { ok: false, error: parsed.error, reason: 'malformed' }
    const blocks = parsed.value.blocks
    if (index < 0 || index >= blocks.length) {
      return { ok: false, error: 'Diagram not found', reason: 'not_found' }
    }
    const updated = blocks.map((block, blockIndex) =>
      blockIndex === index
        ? { ...block, source, ...(language !== undefined ? { language } : {}) }
        : block
    )
    const serialized = serializeVisualPageBlocks(parsed.value.type, updated)
    const reparsed = parseVisualPageContent(serialized)
    if (!reparsed.ok) return { ok: false, error: reparsed.error, reason: 'malformed' }
    return { ok: true, content: serialized }
  }
  if (pageType !== 'rich') {
    return { ok: false, error: 'Diagram not found', reason: 'not_found' }
  }
  if (content === '') {
    return { ok: false, error: 'Diagram not found', reason: 'not_found' }
  }
  let data: unknown
  try {
    data = JSON.parse(content)
  } catch {
    return { ok: false, error: 'Stored rich content is not valid JSON.', reason: 'malformed' }
  }
  if (!Array.isArray(data)) {
    return { ok: false, error: 'Stored rich content is not a block array.', reason: 'malformed' }
  }
  const validation = validateRichDocument(data)
  if (!validation.ok) return { ok: false, error: validation.error, reason: 'malformed' }
  const state: RichUpdateState = { count: 0, found: false }
  findAndUpdateRichBlock(data, 1, index, source, language, state)
  if (!state.found) {
    return { ok: false, error: 'Diagram not found', reason: 'not_found' }
  }
  return { ok: true, content: JSON.stringify(data) }
}
