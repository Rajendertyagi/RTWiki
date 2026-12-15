import type { Database } from 'bun:sqlite'
import { MAX_PAGE_REVISIONS_PER_PAGE, RECOVERY_RETENTION_DAYS } from '@rtwiki/shared/constants'
import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import {
  CODE_CONTENT_VERSION_LATEST,
  createEmptyCodeContent,
  parseCodeContent,
  serializeCodeContent
} from '@rtwiki/shared/schemas/code-content'
import { attachmentIdFromUrl, parseFileContent } from '@rtwiki/shared/schemas/file-content'
import {
  createEmptyHtmlContent,
  parseHtmlContent,
  serializeHtmlContent
} from '@rtwiki/shared/schemas/html-content'
import {
  createStarterMarkdownContent,
  parseMarkdownPageContent,
  serializeMarkdownContent
} from '@rtwiki/shared/schemas/markdown-content'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { extractPageLinks, findLinkContext } from '@rtwiki/shared/schemas/page-links'
import type {
  ConvertPageInput,
  CreatePageInput,
  UpdatePageInput
} from '@rtwiki/shared/schemas/pages'
import {
  type OperationKind,
  OperationKindSchema,
  type RecoveryActor,
  RecoveryActorSchema,
  type RevisionCaptureKind,
  RevisionCaptureKindSchema
} from '@rtwiki/shared/schemas/recovery'
import {
  createEmptyRenderContent,
  parseRenderContent,
  serializeRenderContent
} from '@rtwiki/shared/schemas/render-content'
import { parseRichContent } from '@rtwiki/shared/schemas/rich-content'
import {
  createStarterVisualContent,
  parseVisualPageContent,
  VISUAL_PAGE_TYPES,
  type VisualPageType
} from '@rtwiki/shared/schemas/visual-page-content'
import {
  attachmentTextForContent,
  pageIdsReferencingAttachment
} from '../attachments/attachment-references.js'
import { getAttachment } from '../attachments/attachment-repository.js'
import * as repo from '../repositories/page-repository.js'
import { HierarchyError } from '../repositories/page-repository.js'
import { composeSearchableContent, extractSearchableContent } from './search-extraction.js'

/**
 * Raised when submitted content violates the canonical format for its page
 * type. Routes translate this into the existing structured 400 response;
 * it must never surface as a 500.
 */
export class PageValidationError extends Error {}

/**
 * Raised when an undo targets a revision that no longer exists or has aged out
 * of the retention window. The route maps it to 410 `recovery_data_expired`;
 * no mutation has happened when it is thrown.
 */
export class RecoveryDataExpiredError extends Error {
  constructor(message = 'This change is too old to undo.') {
    super(message)
    this.name = 'RecoveryDataExpiredError'
  }
}

// Hierarchy violations originate in the repository transaction; re-exported
// here so routes map `status` onto HTTP without importing the repository.
export { HierarchyError } from '../repositories/page-repository.js'

const MS_PER_DAY = 24 * 60 * 60 * 1000

function resolveActor(actor: RecoveryActor | undefined): RecoveryActor {
  const value = actor ?? 'local-client'
  const parsed = RecoveryActorSchema.safeParse(value)
  if (!parsed.success) throw new PageValidationError('Invalid recovery actor')
  return parsed.data
}

function isExpired(capturedAt: string): boolean {
  return Date.parse(capturedAt) < Date.now() - RECOVERY_RETENTION_DAYS * MS_PER_DAY
}

/**
 * Captures a pre-mutation snapshot inside the caller's transaction. The
 * searchable text is always recomputed through the one shared extractor, never
 * copied from raw page JSON.
 */
export function captureRevisionCore(
  db: Database,
  page: Page,
  searchContent: string,
  captureKind: RevisionCaptureKind,
  actor: RecoveryActor,
  extra: { childrenSnapshot?: string | null; linksSnapshot?: string | null } = {}
): string {
  const parsedKind = RevisionCaptureKindSchema.safeParse(captureKind)
  if (!parsedKind.success) throw new PageValidationError('Invalid revision capture kind')
  const id = crypto.randomUUID()
  repo.insertRevisionCore(db, {
    id,
    pageId: page.id,
    version: page.version,
    title: page.title,
    content: page.content,
    pageType: page.pageType,
    parentId: page.parentId,
    position: page.position,
    searchContent,
    childrenSnapshot: extra.childrenSnapshot ?? null,
    linksSnapshot: extra.linksSnapshot ?? null,
    captureKind: parsedKind.data,
    actor,
    capturedAt: new Date().toISOString(),
    createdAt: page.createdAt,
    icon: page.icon,
    color: page.color,
    isTemplate: page.isTemplate,
    isSnippet: page.isSnippet
  })
  return id
}

/**
 * Records one committed recovery operation. The chain rule is enforced here:
 * the newest still-open operation for the page gets this operation's
 * `before_revision_id` as its `after_revision_id`, so one revision can be
 * referenced by two operations and the retention prune must check both.
 */
export function logOperationCore(
  db: Database,
  kind: OperationKind,
  targetPageId: string | null,
  beforeRevisionId: string | null,
  actor: RecoveryActor
): string {
  const parsedKind = OperationKindSchema.safeParse(kind)
  if (!parsedKind.success) throw new PageValidationError('Invalid operation kind')
  if (beforeRevisionId !== null && targetPageId !== null) {
    db.run(
      `UPDATE operation_log SET after_revision_id = ?
       WHERE id = (
         SELECT id FROM operation_log
         WHERE target_page_id = ? AND after_revision_id IS NULL
         ORDER BY created_at DESC, rowid DESC LIMIT 1
       )`,
      [beforeRevisionId, targetPageId]
    )
  }
  const id = crypto.randomUUID()
  repo.insertOperationCore(db, {
    id,
    operationKind: parsedKind.data,
    targetPageId,
    targetAttachmentId: null,
    beforeRevisionId,
    afterRevisionId: null,
    actor,
    status: 'committed',
    createdAt: new Date().toISOString()
  })
  return id
}

/**
 * Resolves the stored content string for a newly created HTML page.
 *
 * Lenient creation (owner decision, Phase 4A): an omitted or empty content
 * string becomes the canonical empty document so the UI can create HTML
 * pages seamlessly. Any other value must already be canonical JSON — it is
 * validated but stored verbatim, never re-serialized or "fixed".
 *
 * Rich pages: an empty string is still stored verbatim (the editor supplies
 * the canonical empty document on load), but any non-empty value must be a
 * structurally valid BlockNote document. Validation is structural only —
 * unknown block types are accepted so documents from a newer RTWiki survive.
 *
 * Dedicated Diagram / Mind Map pages: empty content becomes the starter
 * document; any other value must be canonical visual-page JSON.
 */
function resolveCreatedContent(pageType: PageType, content: string): string {
  if (pageType === 'html') {
    if (content === '') {
      return serializeHtmlContent(createEmptyHtmlContent())
    }
    const parsed = parseHtmlContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return content
  }
  if (pageType === 'diagram') {
    if (content === '') {
      return createStarterVisualContent()
    }
    const parsed = parseVisualPageContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return content
  }
  if (pageType === 'markdown') {
    if (content === '') {
      return createStarterMarkdownContent()
    }
    const parsed = parseMarkdownPageContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return content
  }
  if (pageType === 'rich') {
    if (content === '') {
      return content
    }
    const parsed = parseRichContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return content
  }
  if (pageType === 'file') {
    // Empty means "not uploaded yet" — the workspace shows its upload prompt.
    // Any non-empty value must be the canonical, versioned reference so a
    // malformed document can never masquerade as a File Note.
    if (content === '') return content
    const parsed = parseFileContent(content)
    if (!parsed.ok) throw new PageValidationError(parsed.error)
    return content
  }
  if (pageType === 'code') {
    // Empty means "give me a starter document" on create, mirroring html/markdown.
    // The create dialog sends no body; without this, Code Note creation would fail.
    if (content === '') {
      return serializeCodeContent(createEmptyCodeContent())
    }
    const parsed = parseCodeContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return content
  }
  if (pageType === 'render') {
    // Empty means "give me a starter document" on create, mirroring html/markdown/code.
    if (content === '') {
      return serializeRenderContent(createEmptyRenderContent())
    }
    const parsed = parseRenderContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return content
  }
  return content
}

/**
 * Validates replacement content against the page's own (immutable) type.
 *
 * **This is the write path that matters, and create was not enough.** `updatePage`
 * previously re-validated HTML and the visual types but had no Markdown branch, so the
 * 100,000-character ceiling could be stepped over by autosave: a note could be written
 * past the limit its own editor then refuses to read back
 * (`markdown-workspace.tsx` -> `parseMarkdownPageContent` -> starter-content fallback),
 * and `search_index` would hold a body that create would have rejected outright.
 *
 * Empty content is **not** special-cased here. On create, `''` means "give me a starter
 * document"; on update it means "the caller sent nothing useful", and quietly replacing a
 * user's note with a template because a write arrived empty is data loss dressed as a
 * default. An empty update is therefore rejected — including for Rich Notes,
 * whose non-empty content must be a structurally valid BlockNote document.
 */
function validateReplacementContent(pageType: PageType, content: string): void {
  if (pageType === 'html') {
    const parsed = parseHtmlContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return
  }
  if (isVisualPageType(pageType)) {
    const parsed = parseVisualPageContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return
  }
  if (pageType === 'markdown') {
    const parsed = parseMarkdownPageContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return
  }
  if (pageType === 'rich') {
    // Empty is not a starter document on update: silently replacing a note
    // with a template because a write arrived empty is data loss.
    if (content === '') {
      throw new PageValidationError('Rich Note content cannot be empty.')
    }
    const parsed = parseRichContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
  }
  if (pageType === 'file') {
    // The revision path writes a canonical reference, never raw bytes. An empty
    // update is still refused by the caller's no-op check; here a non-empty
    // value must parse as the versioned File Note document.
    const parsed = parseFileContent(content)
    if (!parsed.ok) throw new PageValidationError(parsed.error)
    return
  }
  if (pageType === 'code') {
    const parsed = parseCodeContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return
  }
  if (pageType === 'render') {
    const parsed = parseRenderContent(content)
    if (!parsed.ok) {
      throw new PageValidationError(parsed.error)
    }
    return
  }
}

/** True when the page type owns a dedicated Mermaid workspace. */
export function isVisualPageType(pageType: PageType): pageType is VisualPageType {
  return (VISUAL_PAGE_TYPES as readonly string[]).includes(pageType)
}

/**
 * A page's complete searchable representation: its own text plus the extracted text of
 * every document it references.
 *
 * **The one place a search row is computed.** Every create, update, duplicate and
 * reindex goes through here, which is what makes the lifecycle correct by construction
 * rather than by remembering to re-index at each call site: adding a document block to a
 * note is a content change, so the note is saved, so it is re-indexed, so the document's
 * text becomes findable. The one mutation that does *not* change a page — deleting the
 * attachment itself — is handled explicitly in the attachment route, which recomputes the
 * pages that referenced it.
 */
export function searchContentForPage(
  db: Database,
  pageType: PageType,
  storedContent: string
): string {
  const own = extractSearchableContent(pageType, storedContent)
  return composeSearchableContent(own, attachmentTextForContent(db, storedContent))
}

/**
 * Recomputes the search rows of pages whose text may have changed because an attachment
 * was removed from underneath them.
 *
 * Called after an attachment row is deleted. Without it, the deleted document's words stay
 * findable and lead the user to a page that no longer shows the document — searchable
 * content that does not exist, which is the exact failure the retention sweep is meant to
 * prevent elsewhere.
 */
export function reindexPagesReferencingAttachment(db: Database, attachmentId: string): number {
  const pageIds = pageIdsReferencingAttachment(db, attachmentId)
  for (const pageId of pageIds) {
    const page = repo.getPage(db, pageId)
    if (page === null) continue
    repo.reindexPageSearch(db, pageId, searchContentForPage(db, page.pageType, page.content))
  }
  return pageIds.length
}

/**
 * Creates a page without owning a transaction. The caller must already hold a
 * write lock (`BEGIN IMMEDIATE`); the ingest core uses this so the page, its
 * attachment and its provenance commit as one unit. `id` is supplied by the
 * caller so provenance can be written against it in the same transaction.
 */
export function createPageCore(db: Database, id: string, input: CreatePageInput): Page {
  // Create-from-template (ADR-037): the template wins over every client-sent
  // field. Its stored content is copied verbatim — never re-resolved through
  // starter-content rules — along with its type, icon and colour. An unknown,
  // trashed or non-template id fails loudly here, before any row is written,
  // so a refused create can never leave a silent blank page behind.
  let pageType = input.pageType
  let content: string
  let icon = input.icon
  let color = input.color
  if (input.templateId !== undefined) {
    const template = repo.getPage(db, input.templateId)
    if (template === null || !template.isTemplate) {
      throw new PageValidationError('The selected template is not available.')
    }
    pageType = template.pageType
    content = template.content
    icon = template.icon
    color = template.color
  } else {
    content = resolveCreatedContent(input.pageType, input.content)
  }

  // A Render Note is one page: its JSX lives in `content.source`. R-B removed
  // the companion Code Note, so creating one never writes a second tree row.

  const searchContent = searchContentForPage(db, pageType, content)

  if (input.parentId != null) {
    const parent = repo.getPage(db, input.parentId)
    if (!parent) {
      throw new HierarchyError('Parent page not found', 404)
    }
  }
  const position = repo.nextChildPosition(db, input.parentId ?? null)
  const page = repo.createPage(
    db,
    id,
    input.title,
    pageType,
    content,
    searchContent,
    {
      parentId: input.parentId ?? null,
      position
    },
    { icon, color, isTemplate: input.isTemplate, isSnippet: input.isSnippet }
  )
  // Maintain the internal-link index for the new page (rich pages only). The
  // core variant avoids a nested BEGIN IMMEDIATE when the caller owns the lock.
  if (pageType === 'rich') {
    repo.replaceOutgoingLinksCore(db, id, extractPageLinks(content))
  }
  return page
}

/** Transactional wrapper preserving the existing behaviour for all callers. */
export function createPage(db: Database, input: CreatePageInput): Page {
  const id = crypto.randomUUID()
  db.run('BEGIN IMMEDIATE')
  try {
    const page = createPageCore(db, id, input)
    db.run('COMMIT')
    return page
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

/**
 * Creates several related pages in ONE write transaction. Every item goes
 * through `createPageCore`, so content validation, search indexing and the
 * internal-link index are identical to the single-page path — this is not a
 * second ingest path or a new content format. A failure in any item rolls the
 * whole batch back, so a caller never sees a partially created set.
 */
export function createPagesBatch(db: Database, inputs: CreatePageInput[]): Page[] {
  db.run('BEGIN IMMEDIATE')
  try {
    const pages = inputs.map((input) => createPageCore(db, crypto.randomUUID(), input))
    db.run('COMMIT')
    return pages
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

/**
 * Transactional hierarchy move. All validation reads happen after the write
 * lock is acquired (BEGIN IMMEDIATE), so concurrent moves serialize and the
 * ancestor walk can never race a competing structural change.
 */
export function movePage(
  db: Database,
  pageId: string,
  newParentId: string | null,
  newPosition: number
): import('../repositories/page-repository.js').MovePageResult {
  return repo.movePage(db, pageId, newParentId, newPosition)
}

/**
 * Moves several pages in ONE write transaction (sidebar-tree Phase 9),
 * reusing the exact per-page core the single move uses (`movePageCore`:
 * same hierarchy/cycle validation, same sibling reindexing), so a batch can
 * never diverge from the single-page behaviour. The single-move path writes
 * no operation-log row (there is no move kind in the closed `OperationKind`
 * set), so neither does this one.
 *
 * Normalization happens before anything moves, because moving an ancestor
 * carries its whole subtree with it: duplicate ids keep their first move,
 * and any move whose page is a descendant of another moved page is dropped
 * (the ancestor move wins — the descendant rides along inside the subtree).
 * The ancestor walk reads the living parent chain as it stands before the
 * batch, against the requested id set — unlike `softDeletePages`, which
 * deliberately does not dedupe ancestors.
 * Survivors are applied in input order; each core validates against the
 * state left by the previous moves, so a combination that would create a
 * cycle (e.g. A under B while B moves under A) throws and the single
 * `BEGIN IMMEDIATE` rolls the whole batch back — all-or-nothing. An unknown
 * page or parent throws the same `HierarchyError` (404) the single move
 * raises; a cycle throws 400.
 *
 * Returns the ids actually moved, in input order.
 */
export function movePages(
  db: Database,
  moves: ReadonlyArray<{ id: string; newParentId: string | null; newPosition: number }>
): string[] {
  db.run('BEGIN IMMEDIATE')
  try {
    // Dedupe by page id, preserving first-seen input order.
    const requested: Array<{ id: string; newParentId: string | null; newPosition: number }> = []
    const seen = new Set<string>()
    for (const move of moves) {
      if (seen.has(move.id)) continue
      seen.add(move.id)
      requested.push(move)
    }
    const requestedIds = new Set(requested.map((move) => move.id))

    const survivors: Array<{ id: string; newParentId: string | null; newPosition: number }> = []
    for (const move of requested) {
      // Same rule as the single move: an unknown (or trashed) page is a 404,
      // never a silent skip — the caller asked for this page to move.
      if (repo.getPage(db, move.id) === null) {
        throw new HierarchyError('Page not found', 404)
      }
      // Drop any move whose living ancestor chain reaches another requested
      // page. Membership is checked against the original requested set, so a
      // grandchild is dropped even when its intermediate parent is also
      // dropped. The visited set bounds the walk if the stored hierarchy
      // were ever cyclic.
      let dropped = false
      const visited = new Set<string>([move.id])
      let parentId = repo.getParentId(db, move.id)
      while (parentId !== null && parentId !== undefined) {
        if (requestedIds.has(parentId)) {
          dropped = true
          break
        }
        if (visited.has(parentId)) break
        visited.add(parentId)
        parentId = repo.getParentId(db, parentId)
      }
      if (!dropped) survivors.push(move)
    }

    const movedIds: string[] = []
    for (const move of survivors) {
      repo.movePageCore(db, move.id, move.newParentId, move.newPosition)
      movedIds.push(move.id)
    }

    db.run('COMMIT')
    return movedIds
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

export function getPage(db: Database, id: string): Page | null {
  return repo.getPage(db, id)
}

export function getPageOrThrow(db: Database, id: string): Page {
  return repo.getPageOrThrow(db, id)
}

/**
 * Updates title and/or content. Validation is strict on update: HTML-page
 * content must be canonical JSON exactly as submitted. Type conversion is
 * impossible here by construction — `UpdatePageInput` no longer carries a
 * page type (Phase 4A owner decision).
 *
 * Stored legacy/malformed content is never touched by this path: validation
 * applies to writes only, so reads keep returning stored bytes verbatim.
 */
export function updatePage(
  db: Database,
  id: string,
  input: UpdatePageInput,
  actor?: RecoveryActor
): Page | null {
  const resolvedActor = resolveActor(actor)
  // The read, validation, revision capture, CAS write, search update, link
  // replacement and operation row all share one write lock. A stale version
  // rolls the whole unit back, so no revision or log row survives a 409.
  db.run('BEGIN IMMEDIATE')
  try {
    const existing = repo.getPage(db, id)
    if (!existing) {
      db.run('COMMIT')
      return null
    }
    // A no-field write is a no-op in the repository; it is not an operation
    // and must not produce a revision or a log row. Icon/colour and the
    // template/snippet flags count as fields here: setting or clearing any of
    // them is a real, revision-captured change.
    if (
      input.title === undefined &&
      input.content === undefined &&
      input.icon === undefined &&
      input.color === undefined &&
      input.isTemplate === undefined &&
      input.isSnippet === undefined
    ) {
      db.run('COMMIT')
      return existing
    }

    // Search text is recomputed on every write so the index always reflects
    // the current stored content for the page's (immutable) type.
    let searchContent: string
    if (input.content !== undefined) {
      // One validator for every type, on the authoritative write path. This is what
      // closes the autosave bypass of the Markdown character limit; see the note on
      // `validateReplacementContent`.
      validateReplacementContent(existing.pageType, input.content)
      searchContent = searchContentForPage(db, existing.pageType, input.content)
    } else {
      searchContent = searchContentForPage(db, existing.pageType, existing.content)
    }

    const beforeRevisionId = captureRevisionCore(
      db,
      existing,
      searchContentForPage(db, existing.pageType, existing.content),
      'before_update',
      resolvedActor
    )
    const updated = repo.updatePageCore(db, id, { ...input, searchContent })
    // Maintain the internal-link index on every content write. Non-rich page
    // types cannot carry wiki links, so their outgoing set is cleared.
    if (updated !== null && input.content !== undefined) {
      repo.replaceOutgoingLinksCore(
        db,
        id,
        existing.pageType === 'rich' ? extractPageLinks(input.content) : []
      )
    }
    logOperationCore(db, 'page.update', id, beforeRevisionId, resolvedActor)
    db.run('COMMIT')
    return updated
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

/**
 * The explicit, implemented conversion pairs, keyed `from->to`.
 *
 * This is deliberately a closed list, not a matrix: a new pair is one entry
 * plus its branch in {@link buildConvertedContent}. No generic "convert any
 * type to any type" path exists, so a caller can never ask for a conversion
 * nobody designed. The four pairs here are the ones with a defined, testable
 * content mapping that needs no new package:
 *
 * - `file->html`: "Convert to HTML page" for a File Note. The original
 *   attachment is kept and referenced from the new page; the File Note's
 *   structure is not carried over, so this is lossy.
 * - `html->code`: the authored HTML becomes inert Code Note source. CSS and
 *   JavaScript are not carried into the Code Note, so this is lossy.
 * - `code->markdown`: the verbatim source becomes Markdown. Lossless only
 *   when the Code Note's language is already `markdown`.
 */
const CONVERSION_PAIRS: ReadonlySet<string> = new Set([
  'file->html',
  'html->code',
  'code->markdown',
  'code->render'
])

/** True when an explicit, implemented conversion pair exists. */
export function canConvertPage(from: PageType, to: PageType): boolean {
  return CONVERSION_PAIRS.has(`${from}->${to}`)
}

/**
 * The single warning text for a lossy conversion. Kept here so the service and
 * every client that surfaces it show the same promise: the original is in the
 * page's revision history and can be restored.
 */
export const CONVERSION_LOSSY_WARNING =
  'This conversion keeps the original as a revision you can restore. Some formatting or file data is not carried into the new type.'

/** Escapes text that is placed into the generated HTML page's markup. */
function escapeHtmlText(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

interface BuiltConversion {
  content: string
  lossy: boolean
}

/**
 * Builds the target content for one explicit pair. Every branch parses the
 * source with its own canonical parser first, so malformed or foreign stored
 * content is refused before any write. The target is validated separately by
 * {@link validateConvertedContent} before the transaction commits.
 */
function buildConvertedContent(
  from: PageType,
  to: PageType,
  storedContent: string,
  db: Database
): BuiltConversion {
  if (from === 'file' && to === 'html') {
    const parsed = parseFileContent(storedContent)
    if (!parsed.ok) throw new PageValidationError(`Source Document is invalid: ${parsed.error}`)
    const attachmentId = attachmentIdFromUrl(parsed.content.attachmentUrl)
    if (attachmentId === null) {
      throw new PageValidationError('This Document does not reference a valid attachment.')
    }
    // The safety condition for "Convert to HTML page": the referenced file must
    // still exist as a living attachment. We never delete or rewrite it, so the
    // original bytes stay available through the new page's link.
    const attachment = getAttachment(db, attachmentId)
    if (attachment === null) {
      throw new PageValidationError('The file for this Document is no longer available.')
    }
    const label = escapeHtmlText(
      parsed.content.displayName ?? attachment.originalName ?? 'Attached file'
    )
    const href = escapeHtmlText(`${parsed.content.attachmentUrl}/view`)
    const html = `<p>Converted from the Document <strong>${label}</strong>. <a href="${href}">Open the original file</a>.</p>`
    return {
      // Outside-derived content never starts enabled (ADR-048 trust boundary),
      // even though new in-app-authored pages default to jsEnabled: true.
      content: serializeHtmlContent({ ...createEmptyHtmlContent(), html, jsEnabled: false }),
      lossy: true
    }
  }

  if (from === 'html' && to === 'code') {
    const parsed = parseHtmlContent(storedContent)
    if (!parsed.ok) throw new PageValidationError(`Source HTML page is invalid: ${parsed.error}`)
    return {
      content: serializeCodeContent({
        version: CODE_CONTENT_VERSION_LATEST,
        language: 'html',
        source: parsed.content.html
      }),
      lossy: true
    }
  }

  if (from === 'code' && to === 'markdown') {
    const parsed = parseCodeContent(storedContent)
    if (!parsed.ok) throw new PageValidationError(`Source Code Note is invalid: ${parsed.error}`)
    return {
      content: serializeMarkdownContent({ version: 1, markdown: parsed.content.source }),
      lossy: parsed.content.language !== 'markdown'
    }
  }

  if (from === 'code' && to === 'render') {
    const parsed = parseCodeContent(storedContent)
    if (!parsed.ok) throw new PageValidationError(`Source Code Note is invalid: ${parsed.error}`)
    // R-B: the source text moves into the Render Note itself. No companion page
    // is created, so the conversion yields exactly one new tree row.
    return {
      content: serializeRenderContent({
        ...createEmptyRenderContent(),
        source: parsed.content.source,
        mode: 'component',
        enabled: false
      }),
      lossy: false
    }
  }

  // Defensive: canConvertPage is checked by the caller, but a future edit that
  // adds a pair to the set without a branch must fail loudly, never fall through
  // to a silent no-op.
  throw new PageValidationError(`Conversion from ${from} to ${to} is not available.`)
}

/** Validates freshly built target content against the target type's own schema. */
function validateConvertedContent(to: PageType, content: string): void {
  if (to === 'html') {
    const parsed = parseHtmlContent(content)
    if (!parsed.ok) throw new PageValidationError(`Converted HTML page is invalid: ${parsed.error}`)
    return
  }
  if (to === 'code') {
    const parsed = parseCodeContent(content)
    if (!parsed.ok) throw new PageValidationError(`Converted Code Note is invalid: ${parsed.error}`)
    return
  }
  if (to === 'markdown') {
    const parsed = parseMarkdownPageContent(content)
    if (!parsed.ok)
      throw new PageValidationError(`Converted Markdown note is invalid: ${parsed.error}`)
    return
  }
  if (to === 'render') {
    const parsed = parseRenderContent(content)
    if (!parsed.ok)
      throw new PageValidationError(`Converted Render Note is invalid: ${parsed.error}`)
    return
  }
  throw new PageValidationError(`Conversion to ${to} is not available.`)
}

/** Result of a committed conversion. `warning` is present only when lossy. */
export interface ConvertPageResult {
  page: Page
  warning?: string
  conversion: { from: PageType; to: PageType; lossy: boolean }
}

/**
 * Version-checked, single-transaction type conversion.
 *
 * The read, expected-version check, source parse, target build, target
 * validation, before-revision capture, guarded write, search re-index and
 * operation log all share one `BEGIN IMMEDIATE`. A stale writer cannot retype a
 * page, and any validation failure rolls the whole unit back so the original
 * stays byte-identical. The before-revision is the preservation mechanism for
 * lossy pairs: the original type and content are restorable through the
 * existing revision path.
 */
export function convertPage(
  db: Database,
  id: string,
  input: ConvertPageInput
): ConvertPageResult | null {
  db.run('BEGIN IMMEDIATE')
  try {
    const existing = repo.getPage(db, id)
    if (!existing) {
      db.run('COMMIT')
      return null
    }
    if (existing.version !== input.expectedVersion) {
      throw new repo.PageVersionConflictError(input.expectedVersion, existing.version)
    }
    if (!canConvertPage(existing.pageType, input.targetType)) {
      throw new PageValidationError(
        `Conversion from ${existing.pageType} to ${input.targetType} is not available.`
      )
    }

    const built = buildConvertedContent(existing.pageType, input.targetType, existing.content, db)
    validateConvertedContent(input.targetType, built.content)

    const searchContent = searchContentForPage(db, input.targetType, built.content)
    const beforeRevisionId = captureRevisionCore(
      db,
      existing,
      searchContentForPage(db, existing.pageType, existing.content),
      'before_update',
      'local-client'
    )
    const updated = repo.updatePageCore(db, id, {
      pageType: input.targetType,
      content: built.content,
      searchContent,
      version: input.expectedVersion
    })
    if (updated === null) {
      db.run('COMMIT')
      return null
    }
    logOperationCore(db, 'page.update', id, beforeRevisionId, 'local-client')
    db.run('COMMIT')
    return {
      page: updated,
      ...(built.lossy ? { warning: CONVERSION_LOSSY_WARNING } : {}),
      conversion: { from: existing.pageType, to: input.targetType, lossy: built.lossy }
    }
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

export function duplicatePage(db: Database, id: string): Page | null {
  const source = repo.getPage(db, id)
  if (!source) return null
  const searchContent = searchContentForPage(db, source.pageType, source.content)
  // The repository copies outgoing links inside the duplicate's own
  // transaction, so a link-copy failure rolls the copy back entirely.
  return repo.duplicatePage(db, id, searchContent)
}

export function softDeletePage(db: Database, id: string, actor?: RecoveryActor): boolean {
  const resolvedActor = resolveActor(actor)
  db.run('BEGIN IMMEDIATE')
  try {
    const existing = repo.getPage(db, id)
    if (!existing) {
      db.run('COMMIT')
      return false
    }
    // The snapshot's search text comes from the shared extractor, not from the
    // raw stored JSON. Outgoing links die with the source; incoming links
    // survive as broken links so sources keep their stored IDs.
    const searchContent = searchContentForPage(db, existing.pageType, existing.content)
    const revisionId = repo.softDeletePageCore(db, id, searchContent, resolvedActor)
    if (revisionId === null) {
      db.run('COMMIT')
      return false
    }
    logOperationCore(db, 'page.trash', id, revisionId, resolvedActor)
    db.run('COMMIT')
    return true
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

/**
 * Moves several pages to Trash in ONE write transaction, reusing the exact
 * per-page core the single soft delete uses (pre-delete revision, child
 * promotion, sibling shift, outgoing-link removal, `page.trash` log row), so
 * a batch can never diverge from the single-page behaviour.
 *
 * Normalization happens before anything is deleted, because trashing a parent
 * promotes its children — after that, the original ancestor relationship is
 * gone. The requested ids are deduped and unknown or already-trashed ids are
 * dropped, but an explicitly requested living descendant is NEVER dropped
 * just because an ancestor is also in the batch: the confirmation named it,
 * so it is trashed too. (An earlier version dropped such descendants on the
 * assumption that trashing the ancestor cascaded; `softDeletePageCore`
 * promotes children instead of cascading, so the dropped descendants
 * survived as living pages at the ancestor's parent level.)
 *
 * Survivors are trashed DEEPEST-FIRST (depth = ancestor count, computed
 * before any deletion; ties keep input order), so a selected child is
 * trashed before its selected parent and the parent's own promotion then
 * only affects its UNSELECTED children, which still move up to the parent's
 * parent exactly as in a single delete. The returned ids are the ones
 * actually trashed, in that deterministic deepest-first order, so an
 * all-unknown batch returns an empty list rather than failing.
 */
export function softDeletePages(db: Database, ids: string[], actor?: RecoveryActor): string[] {
  const resolvedActor = resolveActor(actor)
  db.run('BEGIN IMMEDIATE')
  try {
    // Dedupe, preserving first-seen input order.
    const requested: string[] = []
    const seen = new Set<string>()
    for (const id of ids) {
      if (seen.has(id)) continue
      seen.add(id)
      requested.push(id)
    }

    // Living pages only: `repo.getPage` already excludes trashed rows, so an
    // unknown or already-trashed id simply never enters the living set.
    const living = new Map<string, Page>()
    for (const id of requested) {
      const page = repo.getPage(db, id)
      if (page !== null) living.set(id, page)
    }
    // Order the living requested pages deepest-first: depth is the ancestor
    // count, walked BEFORE anything is deleted (trashing a page rewrites its
    // children's parent_id, so the original chain would be gone afterwards).
    // The visited set bounds the walk if the stored hierarchy were ever
    // cyclic. Ties keep input order, so the processing — and therefore the
    // returned — order is deterministic.
    const depthOf = (id: string): number => {
      let depth = 0
      const visited = new Set<string>([id])
      let parentId = repo.getParentId(db, id)
      while (parentId !== null && parentId !== undefined) {
        if (visited.has(parentId)) break
        visited.add(parentId)
        depth += 1
        parentId = repo.getParentId(db, parentId)
      }
      return depth
    }
    const survivors = requested
      .filter((id) => living.has(id))
      .map((id, index) => ({ id, index, depth: depthOf(id) }))
      .sort((a, b) => b.depth - a.depth || a.index - b.index)
      .map((entry) => entry.id)

    const trashedIds: string[] = []
    for (const id of survivors) {
      const existing = repo.getPage(db, id)
      if (existing === null) continue
      const searchContent = searchContentForPage(db, existing.pageType, existing.content)
      const revisionId = repo.softDeletePageCore(db, id, searchContent, resolvedActor)
      if (revisionId === null) continue
      logOperationCore(db, 'page.trash', id, revisionId, resolvedActor)
      trashedIds.push(id)
    }

    db.run('COMMIT')
    return trashedIds
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

export interface BacklinkEntry {
  id: string
  title: string
  snippet: string | null
}

/** Living pages whose Rich Note content links to 	argetId. */
export function listBacklinks(db: Database, targetId: string): BacklinkEntry[] {
  const rows = repo.listBacklinks(db, targetId)
  return rows.map((row) => ({
    id: row.id,
    title: row.title,
    snippet: findLinkContext(repo.getPage(db, row.id)?.content ?? '', targetId)
  }))
}

/** Living pages this page links to (outgoing relationships). */
export function listOutgoingLinks(db: Database, sourceId: string): BacklinkEntry[] {
  const rows = repo.listOutgoingLinks(db, sourceId)
  return rows.map((row) => ({
    id: row.id,
    title: row.title,
    snippet: null
  }))
}

export function listPages(
  db: Database,
  options: {
    search?: string
    limit?: number
    offset?: number
    template?: boolean
    snippet?: boolean
  } = {}
): { pages: Page[]; total: number } {
  const { pages, total } = repo.listPages(db, options)
  // Backlink counts (plan Phase 15): ONE aggregate query over this list
  // window's ids, merged onto each DTO — both repository branches (search
  // and plain) flow through here, so neither can drift. Never per-row.
  const counts = repo.countBacklinksByTarget(
    db,
    pages.map((page) => page.id)
  )
  return {
    pages: pages.map((page) => ({ ...page, backlinkCount: counts.get(page.id) ?? 0 })),
    total
  }
}

export function listTrashedPages(db: Database): { pages: Page[]; total: number } {
  return repo.listTrashedPages(db)
}

export interface RestorePageInput {
  /** When present, use the revision-backed path; otherwise the legacy fallback. */
  revisionId?: string
  actor?: RecoveryActor
  /**
   * Trash restoration only: refuse a living page instead of letting a stale
   * pre-delete revision undo it. The history UI's explicit-revision restore
   * deliberately omits this flag so living-page undo keeps working.
   */
  requireTrashed?: boolean
}

/**
 * Restores ONE trashed page inside the caller's transaction, using the exact
 * steps the single trash restore has always used: resolve the pre-delete
 * snapshot when one is named, validate it whole before any write, capture the
 * current trashed state as a `before_restore` revision so the restore itself
 * is undoable, hand the hierarchy/link/search recovery to
 * `repo.restorePageCore`, and log the operation. The caller owns the
 * `BEGIN IMMEDIATE`; a throw (expired or corrupt snapshot) propagates so the
 * caller rolls back. Returns null when the page is missing or not trashed.
 *
 * `restoreIdentity` is forwarded to the repository core: a normal trash
 * restore (single or batch) leaves the row's icon/colour/flags as they were
 * when trashed; only an explicit undo to a named revision overwrites them.
 */
function restoreTrashedPageCore(
  db: Database,
  id: string,
  actor: RecoveryActor,
  options: { revisionId?: string; restoreIdentity: boolean }
): Page | null {
  const existing = db
    .query(
      'SELECT id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet FROM pages WHERE id = ?'
    )
    .get(id) as Record<string, unknown> | undefined
  if (!existing || existing.deleted_at === null) return null

  const pageType = String(existing.page_type) as PageType
  const currentContent = String(existing.content ?? '')

  let revision: repo.RevisionSnapshot | undefined
  let children: repo.ChildSnapshot[] | undefined
  let links: string[] | undefined
  let searchContent: string

  if (options.revisionId !== undefined) {
    revision = repo.getRevision(db, options.revisionId, id) ?? undefined
    if (!revision || isExpired(revision.capturedAt)) {
      throw new RecoveryDataExpiredError()
    }
    // Validate every required snapshot field BEFORE any mutation. A partial
    // or corrupt snapshot is treated exactly like an expired one: 410, no
    // writes, no half-restored page.
    if (
      revision.searchContent === null ||
      revision.childrenSnapshot === null ||
      revision.linksSnapshot === null
    ) {
      throw new RecoveryDataExpiredError()
    }
    try {
      const parsedChildren: unknown = JSON.parse(revision.childrenSnapshot)
      const parsedLinks: unknown = JSON.parse(revision.linksSnapshot)
      if (!Array.isArray(parsedChildren) || !Array.isArray(parsedLinks)) {
        throw new RecoveryDataExpiredError()
      }
      children = parsedChildren as repo.ChildSnapshot[]
      links = parsedLinks as string[]
    } catch (err) {
      if (err instanceof RecoveryDataExpiredError) throw err
      throw new RecoveryDataExpiredError()
    }
    // As in the living-page undo path, the snapshot's search text is immutable
    // history and may carry text from an attachment that has since been
    // trashed. Recompute from the restored content under CURRENT attachment
    // visibility; leave the revision row untouched.
    searchContent = searchContentForPage(db, revision.pageType, revision.content)
  } else {
    searchContent = searchContentForPage(db, pageType, currentContent)
  }

  // Capture the current trashed state so the restore itself is undoable.
  const beforeRevisionId = captureRevisionCore(
    db,
    {
      id: String(existing.id),
      title: String(existing.title ?? ''),
      content: currentContent,
      pageType,
      parentId: (existing.parent_id as string) || null,
      position: Number(existing.position ?? 0),
      createdAt: String(existing.created_at),
      updatedAt: String(existing.updated_at),
      deletedAt: String(existing.deleted_at),
      version: Number(existing.version ?? 0),
      icon: (existing.icon as NoteIcon) ?? null,
      color: (existing.color as NoteColor) ?? null,
      isTemplate: Number(existing.is_template ?? 0) !== 0,
      isSnippet: Number(existing.is_snippet ?? 0) !== 0
    },
    searchContentForPage(db, pageType, currentContent),
    'before_restore',
    actor
  )

  const page = repo.restorePageCore(db, id, {
    revision,
    children,
    links,
    searchContent,
    restoreIdentity: options.restoreIdentity,
    actor
  })
  if (page === null) return null
  logOperationCore(
    db,
    revision ? 'page.revision.restore' : 'page.restore',
    id,
    beforeRevisionId,
    actor
  )
  return page
}

export function restorePage(db: Database, id: string, input: RestorePageInput = {}): Page | null {
  const resolvedActor = resolveActor(input.actor)
  db.run('BEGIN IMMEDIATE')
  try {
    const existing = db
      .query(
        'SELECT id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet FROM pages WHERE id = ?'
      )
      .get(id) as Record<string, unknown> | undefined
    if (!existing) {
      db.run('COMMIT')
      return null
    }

    // A trash restore has no business touching a living page. Without this
    // guard, a stale `before_soft_delete` revision resolved by the route would
    // fall through to the living-page undo branch below and silently revert
    // the page. Refuse before any read or write beyond the existence check.
    if (input.requireTrashed === true && existing.deleted_at === null) {
      db.run('COMMIT')
      return null
    }

    const pageType = String(existing.page_type) as PageType
    const currentContent = String(existing.content ?? '')

    // A living page has no trash state to restore; the only valid operation is
    // an undo to a prior revision. The legacy fallback below is exclusively for
    // pre-015 trash, where no snapshot was captured.
    if (existing.deleted_at === null) {
      if (input.revisionId === undefined) {
        db.run('COMMIT')
        return null
      }
      const revision = repo.getRevision(db, input.revisionId, id) ?? undefined
      if (!revision || isExpired(revision.capturedAt) || revision.searchContent === null) {
        throw new RecoveryDataExpiredError()
      }
      // Capture the current living state so the undo itself is undoable.
      const beforeRevisionId = captureRevisionCore(
        db,
        {
          id: String(existing.id),
          title: String(existing.title ?? ''),
          content: currentContent,
          pageType,
          parentId: (existing.parent_id as string) || null,
          position: Number(existing.position ?? 0),
          createdAt: String(existing.created_at),
          updatedAt: String(existing.updated_at),
          deletedAt: null,
          version: Number(existing.version ?? 0),
          icon: (existing.icon as NoteIcon) ?? null,
          color: (existing.color as NoteColor) ?? null,
          isTemplate: Number(existing.is_template ?? 0) !== 0,
          isSnippet: Number(existing.is_snippet ?? 0) !== 0
        },
        searchContentForPage(db, pageType, currentContent),
        'before_restore',
        resolvedActor
      )
      const page = repo.restoreLivingPageCore(db, id, {
        revision,
        // Outgoing links are a derived index of the canonical content. A
        // before_update revision carries no links_snapshot, so derive them
        // from the revision's own content — the same rule updatePage uses.
        links: extractPageLinks(revision.content),
        // The snapshot's search text is immutable history: it was computed when
        // the revision was captured and may include text from an attachment
        // that has since been trashed. Recompute from the restored content under
        // CURRENT attachment visibility so a trashed document's words do not
        // become findable again. The revision row itself is never mutated.
        searchContent: searchContentForPage(db, revision.pageType, revision.content)
      })
      if (page === null) {
        db.run('COMMIT')
        return null
      }
      logOperationCore(db, 'page.revision.restore', id, beforeRevisionId, resolvedActor)
      db.run('COMMIT')
      return page
    }

    // --- Trashed page: existing restore-to-living behaviour (unchanged) -----
    // A normal trash restore (requireTrashed) keeps the row's identity; an
    // explicit undo to a named revision overwrites it with the snapshot's
    // values, NULL included (owner decisions 4 and 5).
    const page = restoreTrashedPageCore(db, id, resolvedActor, {
      revisionId: input.revisionId,
      restoreIdentity: input.requireTrashed !== true
    })
    db.run('COMMIT')
    return page
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

/**
 * Restores several trashed pages in ONE write transaction, reusing the exact
 * per-page core the single trash restore uses (`restoreTrashedPageCore`:
 * newest pre-delete snapshot, `before_restore` revision, hierarchy/link/
 * search recovery, operation log), so a batch can never diverge from the
 * single-page behaviour. The single-restore route resolves the newest
 * pre-delete snapshot per page; this batch does the same inside the
 * transaction. A throw (expired/corrupt snapshot) rolls the whole batch
 * back — all-or-nothing, like `createPagesBatch`.
 *
 * Normalization happens before anything is restored, because restoring a
 * page rewrites parent/position rows. The requested ids are deduped and
 * unknown or not-trashed ids are dropped (an all-unknown batch returns an
 * empty list rather than failing, mirroring `softDeletePages`).
 *
 * Parent/child pairs requested together — the decision, from the
 * single-restore semantics in `restorePageCore`: survivors are restored
 * SHALLOWEST-FIRST (depth = ancestor count over the stored `parent_id`
 * chain, trashed rows included, computed before any restore; ties keep
 * input order), the opposite of batch-delete's deepest-first. Restoring
 * an ancestor first means a descendant whose pre-delete snapshot records
 * that ancestor as its parent (the batch-delete case: the descendant was
 * trashed first, so its snapshot parent is the ancestor) finds its parent
 * living again and lands under it at its recorded position, instead of
 * taking the single-restore root fallback for a still-trashed parent.
 * Each page still returns to the location its OWN snapshot recorded:
 * a child that was trashed only after its parent's trash had promoted it
 * (its snapshot parent is the grandparent) lands at the grandparent, and
 * a restored parent never claims a trashed child — the repository core's
 * eligible-children rule only reclaims LIVING promoted children, whose
 * structure_version still matches. A child restored without its parent
 * keeps the single-restore behaviour exactly: root fallback when the
 * recorded parent is still trashed or gone.
 *
 * Returns the ids actually restored, in that deterministic
 * shallowest-first order.
 */
export function restorePages(db: Database, ids: string[], actor?: RecoveryActor): string[] {
  const resolvedActor = resolveActor(actor)
  db.run('BEGIN IMMEDIATE')
  try {
    // Dedupe, preserving first-seen input order.
    const requested: string[] = []
    const seen = new Set<string>()
    for (const id of ids) {
      if (seen.has(id)) continue
      seen.add(id)
      requested.push(id)
    }

    // Trashed pages only, with depth computed BEFORE anything is restored
    // (a restore rewrites parent_id/position, so the original chain would
    // be gone afterwards). The walk reads stored parent_id rows directly —
    // trashed ancestors included — and the visited set bounds it if the
    // stored hierarchy were ever cyclic.
    const rowOf = (
      id: string
    ): { parent_id: string | null; deleted_at: string | null } | undefined =>
      db.query('SELECT parent_id, deleted_at FROM pages WHERE id = ?').get(id) as
        | { parent_id: string | null; deleted_at: string | null }
        | undefined
    const candidates: Array<{ id: string; index: number; depth: number }> = []
    requested.forEach((id, index) => {
      const row = rowOf(id)
      if (!row || row.deleted_at === null) return
      let depth = 0
      const visited = new Set<string>([id])
      let parentId = row.parent_id
      while (parentId !== null && parentId !== undefined) {
        if (visited.has(parentId)) break
        visited.add(parentId)
        depth += 1
        parentId = rowOf(parentId)?.parent_id ?? null
      }
      candidates.push({ id, index, depth })
    })
    candidates.sort((a, b) => a.depth - b.depth || a.index - b.index)

    const restoredIds: string[] = []
    for (const candidate of candidates) {
      const revisionId = repo.findLatestPreDeleteRevision(db, candidate.id)?.id
      const page = restoreTrashedPageCore(db, candidate.id, resolvedActor, {
        revisionId,
        restoreIdentity: false
      })
      if (page !== null) restoredIds.push(candidate.id)
    }

    db.run('COMMIT')
    return restoredIds
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

export function permanentlyDeletePage(db: Database, id: string, actor?: RecoveryActor): boolean {
  const resolvedActor = resolveActor(actor)
  db.run('BEGIN IMMEDIATE')
  try {
    const deleted = repo.permanentlyDeletePageCore(db, id, resolvedActor)
    db.run('COMMIT')
    return deleted
  } catch (err) {
    db.run('ROLLBACK')
    throw err
  }
}

/** Bounded newest-first revision history for one page. */
export function listPageRevisions(
  db: Database,
  id: string,
  limit: number = MAX_PAGE_REVISIONS_PER_PAGE
): repo.RevisionSnapshot[] {
  return repo.listRevisions(db, id, limit)
}

/**
 * Id of the newest usable pre-delete snapshot, when one exists. The normal
 * trash-restore route uses it so hierarchy, links and search text come back;
 * pages trashed before migration 015 have no snapshot and fall back to legacy.
 */
export function latestPreDeleteRevisionId(db: Database, id: string): string | undefined {
  return repo.findLatestPreDeleteRevision(db, id)?.id
}

/** Bounded newest-first recent operations for the recovery view. */
export function listRecoveryOperations(db: Database, limit: number): repo.OperationRecord[] {
  return repo.listOperations(db, limit)
}

/** One transactional retention pass; call once at startup. */
export function pruneRecoveryData(db: Database): repo.PruneResult {
  const cutoff = new Date(Date.now() - RECOVERY_RETENTION_DAYS * MS_PER_DAY).toISOString()
  return repo.pruneRecoveryData(db, cutoff, MAX_PAGE_REVISIONS_PER_PAGE)
}
