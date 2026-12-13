/**
 * YAML/TOML frontmatter at the very start of a Markdown document: the one
 * splitter both the properties panel and the tests read, plus the lazy
 * parser behind it (plan M7c1 / F3, invariants 4 and 5).
 *
 * ## The splitter mirrors the renderer, and the agreement is tested
 *
 * The renderer consumes a document-start block through
 * `micromark-extension-frontmatter` (`frontmatter(['yaml', 'toml'])` in
 * `markdown-render.ts`). {@link splitMarkdownFrontmatter} reproduces that
 * package's rules exactly, as measured against the pinned renderer — not
 * assumed from its source alone:
 *
 * - the opening fence must be the first thing on line 1, column 1 (no
 *   indent, no preceding blank line), with one measured exception: a
 *   leading U+FEFF byte-order mark is skipped by the renderer and is
 *   therefore skipped here too;
 * - the fence is `---` (YAML) or `+++` (TOML), followed only by spaces or
 *   tabs and then a line ending (`\n`, `\r\n` or a lone `\r` — all three
 *   measured as consumed); a fence at EOF with no line ending is not
 *   frontmatter;
 * - the closing fence must match the opening fence, again followed only
 *   by spaces/tabs and then a line ending or EOF (a closing fence at EOF
 *   with no trailing newline is consumed — measured);
 * - no closing fence means no frontmatter at all: the block rewinds and
 *   renders as ordinary Markdown.
 *
 * `tests/markdown-frontmatter.test.ts` pins the agreement: for a corpus of
 * sources, the splitter finds a fence exactly when the renderer consumes
 * the block (frontmatter text absent from the rendered output).
 *
 * ## Parsing is lazy, capped and failure-silent
 *
 * {@link parseMarkdownFrontmatter} dynamic-imports `yaml` (eemeli/yaml,
 * ISC) or `smol-toml` (BSD-3-Clause) — both pinned exact in `package.json`
 * with no runtime dependencies — and only after the splitter has found a
 * fence whose raw block is within {@link MAX_FRONTMATTER_BYTES}. A parse
 * failure, an oversized block, or a root that is not a plain object
 * (null/array/scalar/Date) resolves `null`: no panel, no throw into the
 * editor. The renderer still consumes the block either way; only the
 * panel is absent. Nothing here mutates the source or writes page fields
 * (C1 is display-only; editable write-back is the later C2 phase).
 */

export type FrontmatterFence = 'yaml' | 'toml'

export interface SplitFrontmatter {
  fence: FrontmatterFence
  /** Block content between the fence lines, excluding both fence lines. */
  raw: string
  /** Index in the source just past the closing fence line's line ending. */
  bodyStart: number
}

/**
 * The largest frontmatter block the panel will parse, measured in bytes on
 * the raw block content. Enforced before any parser is imported, so a
 * hostile or accidental multi-megabyte block costs a string scan, not a
 * parse.
 */
export const MAX_FRONTMATTER_BYTES = 16 * 1024

const YAML_FENCE = '---'
const TOML_FENCE = '+++'

/** Byte length of a string as UTF-8 — the unit the cap is measured in. */
export function frontmatterByteLength(raw: string): number {
  return new TextEncoder().encode(raw).length
}

function isSpaceOrTab(char: string | undefined): boolean {
  return char === ' ' || char === '\t'
}

/**
 * Length of the line ending at `index` (`\n`, `\r\n` or `\r`), or 0 when
 * there is none there. Mirrors the renderer's measured line endings.
 */
function lineEndingLengthAt(source: string, index: number): number {
  const char = source[index]
  if (char === '\n') return 1
  if (char === '\r') return source[index + 1] === '\n' ? 2 : 1
  return 0
}

/**
 * Whether the line `source.slice(start, end)` is a closing fence for
 * `fence`: the fence itself, then only spaces/tabs to the line ending.
 */
function isClosingFenceLine(source: string, start: number, end: number, fence: string): boolean {
  if (!source.startsWith(fence, start)) return false
  for (let index = start + fence.length; index < end; index++) {
    if (!isSpaceOrTab(source[index])) return false
  }
  return true
}

/**
 * Splits a leading YAML/TOML frontmatter block from Markdown source, or
 * returns `null` when the document does not start with one. Pure and
 * synchronous; see the module header for the exact rules mirrored.
 */
export function splitMarkdownFrontmatter(source: string): SplitFrontmatter | null {
  let index = 0
  // Measured: the renderer skips a leading byte-order mark and still
  // consumes the block, so the splitter skips it too. A BOM anywhere else
  // is ordinary content and defeats the fence like any other character.
  if (source.charCodeAt(0) === 0xfeff) index = 1

  let fence: FrontmatterFence
  let fenceText: string
  if (source.startsWith(YAML_FENCE, index)) {
    fence = 'yaml'
    fenceText = YAML_FENCE
  } else if (source.startsWith(TOML_FENCE, index)) {
    fence = 'toml'
    fenceText = TOML_FENCE
  } else {
    return null
  }

  // After the opening fence: spaces/tabs only, then a line ending. EOF
  // here is not frontmatter (the renderer requires the line ending), and
  // any other character — a fourth fence character included — rewinds.
  let cursor = index + fenceText.length
  while (isSpaceOrTab(source[cursor])) cursor++
  const openingEnding = lineEndingLengthAt(source, cursor)
  if (openingEnding === 0) return null
  const contentStart = cursor + openingEnding

  // Scan line by line for the matching closing fence. A line that is not
  // a closing fence is content, whatever it contains.
  let lineStart = contentStart
  for (;;) {
    let lineEnd = lineStart
    while (lineEnd < source.length && lineEndingLengthAt(source, lineEnd) === 0) lineEnd++
    if (isClosingFenceLine(source, lineStart, lineEnd, fenceText)) {
      return {
        fence,
        raw: source.slice(contentStart, lineStart),
        bodyStart: lineEnd + lineEndingLengthAt(source, lineEnd)
      }
    }
    if (lineEnd >= source.length) return null
    lineStart = lineEnd + lineEndingLengthAt(source, lineEnd)
  }
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const prototype: unknown = Object.getPrototypeOf(value)
  return prototype === Object.prototype || prototype === null
}

/**
 * Parses the frontmatter block at the start of `source`, resolving `null`
 * when there is no fence, the block exceeds {@link MAX_FRONTMATTER_BYTES},
 * parsing throws, or the parsed root is not a plain object. Never throws
 * and never imports a parser for a document without a fence.
 */
export async function parseMarkdownFrontmatter(
  source: string
): Promise<{ fence: FrontmatterFence; data: Record<string, unknown> } | null> {
  const split = splitMarkdownFrontmatter(source)
  if (!split) return null
  if (frontmatterByteLength(split.raw) > MAX_FRONTMATTER_BYTES) return null
  try {
    let value: unknown
    if (split.fence === 'yaml') {
      const { parse } = await import('yaml')
      value = parse(split.raw)
    } else {
      const { parse } = await import('smol-toml')
      value = parse(split.raw)
    }
    if (!isPlainObject(value)) return null
    return { fence: split.fence, data: value }
  } catch {
    return null
  }
}
