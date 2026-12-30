import type { NoteColor, NoteIcon, PageDocument, PageType } from './generated/index.js'

export type {
  BatchCreatePagesInput,
  BatchDeletePagesInput,
  BatchMovePageInput,
  BatchMovePagesInput,
  BatchRestorePagesInput,
  ConvertPageInput,
  CreatePageInput,
  MovePageResult,
  NoteColor,
  NoteIcon,
  PageDocument,
  PageListResult,
  PageMoveInput,
  PageSummary,
  PageType,
  SiblingRef,
  UpdatePageInput
} from './generated/index.js'

/** Backwards-compatible alias for full page document DTOs. */
export type Page = PageDocument

/**
 * Client-side convenience wrapper for `POST /api/pages`. Wire DTOs live in
 * `./generated/index.js` (owned by Rust via `ts-rs`).
 */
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
  /**
   * Optional user-template page to create from. When present the server copies
   * that page's stored content, type, icon and colour verbatim (the template
   * wins over any client-sent type/content/identity) and ignores `content`.
   * An unknown, trashed or non-template id is refused with 400.
   */
  templateId?: string
  /** Marks the new page as a user-defined template. Defaults to false. */
  isTemplate?: boolean
  /** Marks the new page as a snippet. Defaults to false. */
  isSnippet?: boolean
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
  /** Template marking; omitted leaves it untouched. Captured in revisions like icon/colour. */
  isTemplate?: boolean
  /** Snippet marking; omitted leaves it untouched. Captured in revisions like icon/colour. */
  isSnippet?: boolean
  // pageType deliberately absent: type changes go through the dedicated,
  // version-checked conversion endpoint, never through this update contract.
}
