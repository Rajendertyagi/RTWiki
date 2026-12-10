import type { NoteColor, NoteIcon } from '../schemas/note-identity.js'

/**
 * The page types RTWiki writes.
 *
 * `mindmap` was retired. It was a second Mermaid page identical to `diagram` bar
 * one ternary and two starter strings, and Mermaid's `mindmap` is an ordinary
 * diagram type offered from the shared template list. Existing rows are
 * rewritten to `diagram` by migration `010_mindmap_pages_to_diagram`; a stored
 * page's own inner `type` marker is normalised on read, so no other rewrite is
 * needed. See docs/adr/ADR-019-one-mermaid-page-and-block.md.
 */
export type PageType = 'rich' | 'html' | 'diagram' | 'markdown' | 'code' | 'file' | 'render'

export interface Page {
  id: string
  title: string
  content: string
  pageType: PageType
  /** Parent page id; `null` for root pages. */
  parentId: string | null
  /** Zero-based position among living siblings. */
  position: number
  createdAt: string
  updatedAt: string
  deletedAt: string | null
  version: number
  /** Per-page identity icon; `null` means "use the page-type default". */
  icon: NoteIcon | null
  /** Per-page identity colour (a Mantine token); `null` means "use the page-type default". */
  color: NoteColor | null
}

export interface CreatePageRequest {
  title: string
  pageType?: PageType
  content?: string
  /** Optional parent; omitted/NULL creates a root page. */
  parentId?: string | null
  /** Optional per-page icon; omitted/NULL leaves it unset. */
  icon?: NoteIcon | null
  /** Optional per-page colour; omitted/NULL leaves it unset. */
  color?: NoteColor | null
}

export interface UpdatePageRequest {
  title?: string
  content?: string
  /**
   * The page version the caller last read. Optional only because the client API
   * (`web/services/pages-api.ts`) tracks it per page and fills it in; when it is
   * given it always wins. The SERVER requires it: the write is applied only if
   * this is still the stored version, otherwise 409.
   */
  version?: number
  /** Per-page icon; `null` clears it back to the page-type default. */
  icon?: NoteIcon | null
  /** Per-page colour; `null` clears it back to the page-type default. */
  color?: NoteColor | null
  // pageType deliberately absent: type changes go through the dedicated,
  // version-checked conversion endpoint, never through this update contract.
}
