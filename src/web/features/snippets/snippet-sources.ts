import { parseCodeContent } from '@rtwiki/shared/schemas/code-content'
import { parseMarkdownPageContent } from '@rtwiki/shared/schemas/markdown-content'
import { UI_TEXT } from '../../config/index.js'
import type { BlockNoteDocument } from '../rich-editor/document.js'
import type { LinkablePage } from '../rich-editor/wiki-link.js'

/**
 * Snippets shared by the Markdown completion (T2), the Code editor
 * completion (T3) and the Rich editor's `/snippet` menu (T3): one definition
 * of "which pages are snippets, and what does inserting one produce", so the
 * editors cannot drift apart.
 *
 * A snippet is an ordinary page carrying the `isSnippet` flag (T1). Only
 * living pages count — a trashed snippet is invisible, exactly like a trashed
 * page is absent from linkable pages. The inserted text is a **copy** of the
 * snippet page's source at insertion time; there is no live link back, so
 * editing the snippet later never rewrites documents that used it.
 *
 * ## Stored shapes (measured, not assumed)
 *
 * - Markdown pages store the envelope `{version: 1, markdown}`; the snippet
 *   text is the envelope's `markdown` field, via `parseMarkdownPageContent`.
 *   A page whose stored content does not parse is excluded rather than
 *   inserted verbatim, because the raw envelope JSON is never what the author
 *   wrote as Markdown.
 * - Code pages store the envelope `{version: 1, language, source}` (see
 *   `src/shared/schemas/code-content.ts`); the snippet text is `source`, via
 *   `parseCodeContent`. Unparseable code content is likewise excluded.
 *
 * A snippet whose extracted text is empty (zero-length `markdown`/`source`)
 * is skipped: offering it would insert nothing and read as a broken option.
 * Whitespace-only text is kept — it is what the author stored.
 *
 * ## Description detail (Markdown only)
 *
 * A top-level `description:` line inside the snippet's YAML frontmatter
 * becomes the completion's `detail`. The scan is a synchronous regex over
 * the raw frontmatter block — deliberately not a YAML parse: completion runs
 * on every keystroke and must stay cheap, and a malformed frontmatter should
 * simply yield no detail rather than throw. Surrounding single or double
 * quotes are stripped. No frontmatter, no `description:` line, or an empty
 * value all yield no detail. Code snippets have no frontmatter convention,
 * so they never carry a detail.
 */

/** One insertable text snippet: the page it came from and the text it inserts. */
export interface SnippetTextOption {
  id: string
  title: string
  detail?: string
  text: string
}

/** One insertable rich snippet: the page it came from and the blocks it inserts. */
export interface SnippetBlocksOption {
  id: string
  title: string
  blocks: BlockNoteDocument
}

/**
 * The `description` value from a Markdown source's frontmatter block, if any.
 *
 * Only a block at the very start of the document counts (the same position
 * the renderer consumes frontmatter from), and only a column-0 `description`
 * key — a nested or body `description:` line is document content, not
 * metadata. Both YAML (`---`, `description: value`) and TOML (`+++`,
 * `description = value`) fences are recognised, matching the renderer's
 * frontmatter support.
 */
function frontmatterDescription(markdown: string): string | undefined {
  const lines = markdown.split(/\r?\n/)
  const fence = lines[0]?.trim()
  if (fence !== '---' && fence !== '+++') return undefined
  const closingIndex = lines.findIndex((line, index) => index > 0 && line.trim() === fence)
  if (closingIndex === -1) return undefined
  const block = lines.slice(1, closingIndex).join('\n')
  const match = block.match(/^description\s*[:=]\s*(.+?)\s*$/m)
  if (!match) return undefined
  let value = match[1].trim()
  if (
    value.length >= 2 &&
    ((value.startsWith('"') && value.endsWith('"')) ||
      (value.startsWith("'") && value.endsWith("'")))
  ) {
    value = value.slice(1, -1)
  }
  return value === '' ? undefined : value
}

/**
 * The living snippet pages of one text type, as insertable options.
 *
 * `pageType` is the editor's own type: `'markdown'` snippets serve the
 * Markdown editor, `'code'` snippets serve the Code editor (T3). Pages of
 * any other type, unflagged pages, trashed pages, pages with no stored
 * content, pages whose content does not parse, and pages whose extracted
 * text is empty are all excluded.
 */
export function listTextSnippets(
  pages: readonly LinkablePage[],
  pageType: 'markdown' | 'code'
): SnippetTextOption[] {
  const options: SnippetTextOption[] = []
  for (const page of pages) {
    if (!page.isSnippet || page.pageType !== pageType || page.deletedAt) continue
    if (page.content === undefined) continue

    let text: string
    let detail: string | undefined
    if (pageType === 'markdown') {
      const parsed = parseMarkdownPageContent(page.content)
      if (!parsed.ok) continue
      text = parsed.value.markdown
      detail = frontmatterDescription(text)
    } else {
      const parsed = parseCodeContent(page.content)
      if (!parsed.ok) continue
      text = parsed.content.source
    }
    if (text.length === 0) continue

    options.push({
      id: page.id,
      title: page.title || UI_TEXT.untitledPage,
      detail,
      text
    })
  }
  return options
}

/**
 * The living rich snippet pages, as insertable block options (T3).
 *
 * Rich pages store canonical BlockNote JSON directly (no envelope), so the
 * snippet's blocks are the parsed stored content. The parse guard is the
 * whole contract: invalid JSON, a non-array document, and an empty array
 * are all excluded — offering any of them would insert nothing (or throw in
 * the editor), which reads as a broken option. Unflagged pages, pages of
 * any other type, trashed pages, and pages with no stored content are
 * excluded exactly as in {@link listTextSnippets}.
 */
export function listRichSnippets(pages: readonly LinkablePage[]): SnippetBlocksOption[] {
  const options: SnippetBlocksOption[] = []
  for (const page of pages) {
    if (!page.isSnippet || page.pageType !== 'rich' || page.deletedAt) continue
    if (page.content === undefined) continue

    let parsed: unknown
    try {
      parsed = JSON.parse(page.content)
    } catch {
      continue
    }
    if (!Array.isArray(parsed) || parsed.length === 0) continue

    options.push({
      id: page.id,
      title: page.title || UI_TEXT.untitledPage,
      blocks: parsed as BlockNoteDocument
    })
  }
  return options
}
