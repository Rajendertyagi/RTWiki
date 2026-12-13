import type { Database } from 'bun:sqlite'
import {
  normaliseMimeType,
  signaturelessDocumentFormatFor
} from '../../shared/attachments/document-formats.js'
import {
  DEFAULT_IMPORTED_PAGE_TITLE,
  DOCUMENT_SIZE_WARNING_BYTES
} from '../../shared/constants/index.js'
import type { Page, PageType } from '../../shared/contracts/pages.js'
import { importedNoteTitle } from '../../shared/import/policy.js'
import {
  CODE_CONTENT_VERSION_LATEST,
  CODE_PLAIN_TEXT_LANGUAGE,
  serializeCodeContent
} from '../../shared/schemas/code-content.js'
import {
  attachmentUrlFor,
  FILE_CONTENT_VERSION_LATEST,
  serializeFileContent
} from '../../shared/schemas/file-content.js'
import {
  HTML_CONTENT_VERSION_LATEST,
  serializeHtmlContent
} from '../../shared/schemas/html-content.js'
import { serializeMarkdownContent } from '../../shared/schemas/markdown-content.js'
import { parseRichContent } from '../../shared/schemas/rich-content.js'
import {
  checksumOf,
  insertAttachment,
  normaliseOriginalName
} from '../attachments/attachment-repository.js'
import { DOCUMENT_TEXT_MAX_CHARS } from '../attachments/document-detect.js'
import {
  getPage,
  PageVersionConflictError,
  updatePageCore
} from '../repositories/page-repository.js'
import {
  captureRevisionCore,
  createPageCore,
  HierarchyError,
  logOperationCore,
  PageValidationError,
  searchContentForPage
} from '../services/page-service.js'
import { csvToMarkdown } from './csv-to-markdown.js'
import type { DetectResult } from './detect-upload.js'
import { detectUpload } from './detect-upload.js'
import { documentToMarkdown, extractImages } from './document-to-markdown.js'
import type {
  CommitResult,
  CommittedImport,
  IngestDependencies,
  IngestFailure,
  IngestFileInput,
  IngestRejectionReason,
  IngestResult,
  IngestWarning,
  PreparedImport,
  PrepareResult
} from './ingest-types.js'
import { insertImportSource } from './provenance-repository.js'
import {
  hintedTextTypeFor,
  LOSSY_CONVERSION_WARNING,
  routeImport,
  sourceCodeLanguageFor
} from './routing.js'

/**
 * The one server-side ingest pipeline (ADR-024 §1).
 *
 * Detection and conversion are asynchronous and happen **before** the write
 * transaction opens. Everything inside `BEGIN IMMEDIATE` is synchronous, so the
 * page, its attachment and its provenance commit as one unit and a crash can
 * never leave a partial import observable.
 *
 * Phase 3 splits that single pipeline into two explicit stages without adding a
 * second one:
 *
 *   `prepareImport`  — validation, detection, conversion, descriptor building.
 *                      Pure with respect to the database; safe for a preview.
 *   `commit*`        — the original single transaction, replayed from the
 *                      descriptor. `ingestFile = prepare + commit`, so the
 *                      existing `POST /api/import` and attachment consumers are
 *                      byte-for-byte unchanged in behaviour.
 *
 * The preview/confirm routes reuse these same two stages. No detection or
 * conversion logic is duplicated there.
 */

type IngestStatus = 400 | 404 | 409 | 413 | 415 | 422

/**
 * A caller error detected inside the write transaction (attaching to a
 * page type that cannot hold attachments, revising a page that is not a
 * Document). Typed so the commit wrappers and the import routes map it to
 * a 400 `invalid_field` answer instead of a 500 — the transaction still
 * rolls back exactly as it did when these were plain `Error`s.
 */
export class IngestValidationError extends Error {}

function reject(
  reason: IngestRejectionReason,
  status: IngestStatus,
  message: string
): IngestFailure {
  return { ok: false, reason, status, message }
}

function fromDetectFailure(failure: Extract<DetectResult, { ok: false }>): IngestFailure {
  switch (failure.reason) {
    case 'empty':
      return reject('empty', 400, 'That file is empty.')
    case 'unsupported_type':
      return reject('unsupported_type', 415, 'That file type is not supported.')
    case 'svg_not_supported':
      return reject('svg_not_supported', 415, 'SVG files are not supported.')
    case 'too_many_pixels':
      return reject('too_many_pixels', 413, 'That image has too many pixels.')
    case 'extract_failed':
      return reject('extract_failed', 422, 'That document could not be opened.')
    case 'legacy_office':
      return reject('legacy_office', 422, 'Save as .docx, .xlsx or .pptx and try again.')
    case 'password_protected':
      return reject('password_protected', 422, 'Remove the password and try again.')
  }
}

/**
 * Appends a canonical attachment reference to an existing page's stored content
 * so the shared reference scanner, retention and search all see it. Rich pages
 * get a paragraph block with a link inline; Markdown pages get a link line.
 * Other types are refused by the caller before this is reached, so no JSON
 * document is ever corrupted by a stray Markdown link.
 */
function appendAttachmentReference(
  storedContent: string,
  attachmentId: string,
  displayName: string
): string {
  const url = `/api/attachments/${attachmentId}`
  let parsed: unknown
  try {
    parsed = JSON.parse(storedContent)
  } catch {
    parsed = null
  }
  if (Array.isArray(parsed)) {
    return JSON.stringify([
      ...parsed,
      {
        type: 'paragraph',
        content: [
          {
            type: 'link',
            href: url,
            content: [{ type: 'text', text: displayName, styles: {} }]
          }
        ]
      }
    ])
  }
  return `${storedContent}\n\n[${displayName}](${url})\n`
}

/**
 * Validates, detects and converts one file into a descriptor that is ready to
 * commit. This stage performs **no database reads or writes**, which is what
 * lets `POST /api/import/preview` run the real pipeline without creating
 * anything. Failure is always a structured value, never a thrown error.
 */
export async function prepareImport(
  input: IngestFileInput,
  deps: IngestDependencies
): Promise<PrepareResult> {
  // Source validation comes first: paste and API sources are refused before a
  // single byte is examined (ADR-023 security gate).
  if (input.sourceKind !== 'file') {
    return reject('unsupported_source', 400, 'This import source is not supported.')
  }
  // Defensive: the HTTP layer rejects a missing file before it reaches here, but
  // the core must not hand a null to the detector if called directly.
  if (!input.bytes) {
    return reject('no_file', 400, 'No file was provided.')
  }
  if (input.bytes.length === 0) {
    return reject('empty', 400, 'That file is empty.')
  }
  if (input.originalName.trim().length === 0) {
    return reject('invalid_field', 400, 'A file name is required.')
  }

  // Multipart parsers commonly drop a `text/plain` part's Content-Type, so a
  // filename extension is used as a *hint* to recover the signature-less type.
  // Byte detection still decides what the file really is; this only lets a
  // source-code or text file reach the detector at all.
  //
  // An empty reported type always uses the hint. A non-empty reported type that
  // is not a recognised signature-less document format (e.g. `text/javascript`
  // for a `.js` file) also falls back to the hint when the extension is a known
  // text/source-code type — otherwise the signature-less branch in detection
  // would refuse it. An explicit `null` means the caller deliberately supplied
  // no type and must still be refused for undetectable bytes, exactly as before.
  const hinted = hintedTextTypeFor(input.originalName)
  const normalisedReported =
    input.reportedType === null || input.reportedType === undefined
      ? null
      : normaliseMimeType(input.reportedType)
  const reportedType =
    input.reportedType === ''
      ? (hinted ?? '')
      : normalisedReported === null
        ? input.reportedType
        : signaturelessDocumentFormatFor(normalisedReported)
          ? input.reportedType
          : normalisedReported.startsWith('image/') ||
              normalisedReported.startsWith('audio/') ||
              normalisedReported.startsWith('video/')
            ? input.reportedType
            : (hinted ?? input.reportedType)

  // All asynchronous work happens before the write lock is taken.
  const detected = await detectUpload(input.bytes, reportedType, {
    limits: deps.limits,
    maxImagePixels: deps.maxImagePixels
  })
  if (!detected.ok) return fromDetectFailure(detected)

  // The one routing registry decides the effective intent, target type and
  // warnings from the byte-first detection result. Extensions are only hints
  // (used for source-code classification and mismatch warnings), never the
  // authority. When the caller supplies no explicit intent and asks for routing
  // defaults, the registry's default wins for every format (plan §4.1: PDF/Office
  // attach by default; images attach by default). Without routing defaults, the
  // legacy createPage boolean maps to convert/attach as before.
  const explicitIntent = input.intent
  const route = routeImport(detected, input.originalName, explicitIntent, input.targetType)
  let intent = explicitIntent ?? (input.createPage ? 'convert' : 'attach')
  if (explicitIntent === undefined && input.applyRoutingDefaults === true) {
    intent = route.intent
  }
  const targetType: PageType | null =
    intent === 'attach'
      ? null
      : intent === 'file-note'
        ? 'file'
        : (route.targetType ?? (intent === 'convert' ? 'markdown' : null))
  const createPage = intent !== 'attach'

  // Images and media cannot become a note on their own. `attach` and
  // `file-note` are the deliberate ways to give them a home; an explicit
  // `convert` is refused with an actionable message rather than producing an
  // empty page.
  if (intent === 'convert' && (detected.kind === 'image' || detected.kind === 'media')) {
    return reject(
      'conversion_failed',
      422,
      'Images and media cannot become a note. Choose Document or attachment instead.'
    )
  }

  // Signature-less text is returned untruncated by detection. On the page path,
  // refuse an over-limit file rather than silently dropping its tail: losing
  // content during import is forbidden (AGENTS.md §4). On the attachment path
  // the full bytes are stored (D1-A), so only the search-index text is capped
  // and nothing is lost — accept it as before.
  if (createPage && detected.kind === 'text' && detected.truncated) {
    return reject(
      'text_too_long',
      413,
      `This note's text is longer than the ${DOCUMENT_TEXT_MAX_CHARS.toLocaleString('en-US')} character limit. Split it into smaller notes, or import it as a file attachment instead.`
    )
  }

  // Conversion is only needed when a page is created. Detection already
  // produces the search text for the attachment (documents via `searchText`,
  // signature-less files via flattened raw text), so the attachment-only path
  // skips the `ast.to('md')` cost entirely. That path is also the one Stage 3
  // uses for every upload, including images — and an image has no Markdown to
  // produce, so calling the converter there would wrongly reject it.
  //
  // For documents, officeparser extracted embedded images at parse time. Give
  // each one an id now (synchronously, before the write lock) so the Markdown
  // generator can render real RTWiki URLs through `onNode`, and the images can
  // be stored under those ids inside the same transaction as the page.
  const imageExtraction =
    createPage && detected.kind === 'document' ? extractImages(detected.ast) : null
  const imageIds = new Map<string, string>()
  if (imageExtraction) {
    for (const image of imageExtraction.images) {
      imageIds.set(image.name, crypto.randomUUID())
    }
  }
  let unresolvedImages = 0
  let markdown: string | null = null
  let conversionWarnings: readonly IngestWarning[] = []
  const needsMarkdown =
    createPage &&
    (targetType === 'markdown' ||
      // A Rich Note target is converted to BlockNote JSON in the browser, which
      // needs the source Markdown carried in the preview. Without this the
      // browser converts an empty string and the imported note has no content.
      targetType === 'rich' ||
      ((targetType === 'html' || targetType === 'code') && detected.kind !== 'text'))
  // A legacy binary Office file has no convertible AST (Track A2): refuse
  // exactly when conversion would be needed, with the converter's own
  // unsupported message. Keyed on needsMarkdown, not on the intent alone —
  // an explicit convert with targetType 'file' is legitimate and stores the
  // bytes as a File Note.
  if (needsMarkdown && detected.kind === 'legacy-document') {
    return reject(
      'conversion_failed',
      422,
      'This document could not be converted into editable content.'
    )
  }
  if (needsMarkdown) {
    if (detected.kind === 'text' && detected.format.ext === 'csv') {
      const csv = csvToMarkdown(detected.rawText)
      markdown = csv.markdown
      conversionWarnings = csv.warnings
    } else {
      const converted = await documentToMarkdown(detected, {
        imageUrlResolver: (name) => {
          const id = imageIds.get(name)
          return id ? `/api/attachments/${id}` : null
        },
        // A name the resolver cannot map is an image we failed to bring across.
        // Count it so the warning is emitted even when the library reported no
        // loss of its own — never degrade silently (AGENTS.md §4).
        onUnresolvedImage: () => {
          unresolvedImages++
        },
        skippedImages: () => (imageExtraction?.skipped ?? 0) + unresolvedImages
      })
      if (!converted.ok) return reject('conversion_failed', 422, converted.message)
      markdown = converted.markdown
      conversionWarnings = converted.warnings
    }
  }

  const warnings: IngestWarning[] = [...route.warnings, ...conversionWarnings]
  // Lossy conversion is a property of the effective intent and the actual
  // conversion, not of the routing default alone. A PDF/Office converted on
  // explicit request must warn; an attachment-only import must not.
  const needsLossyWarning = intent === 'convert' && detected.kind === 'document'
  if (needsLossyWarning && !warnings.some((w) => w.code === 'lossy_conversion')) {
    warnings.push(LOSSY_CONVERSION_WARNING)
  }
  if (!needsLossyWarning) {
    for (let i = warnings.length - 1; i >= 0; i -= 1) {
      if (warnings[i]?.code === 'lossy_conversion') warnings.splice(i, 1)
    }
  }
  // The size warning is about the stored bytes, not the conversion, so it applies
  // to the attachment route too. It used to be nested under `converted?.ok`, which
  // silently dropped it for every `createPage: false` upload — the exact path the
  // attachment route takes.
  if (
    detected.kind === 'document' &&
    input.bytes.length > (deps.documentSizeWarningBytes ?? DOCUMENT_SIZE_WARNING_BYTES)
  ) {
    warnings.push({
      code: 'document_size_warning',
      message: 'This document is large. It was added, but it may be slow to open and search.'
    })
  }

  const attachmentId = crypto.randomUUID()
  const pageId = createPage ? crypto.randomUUID() : null
  const originalName = normaliseOriginalName(input.originalName) ?? 'import'
  const checksum = checksumOf(input.bytes)
  const extractedText =
    detected.kind === 'document'
      ? detected.searchText
      : detected.kind === 'text'
        ? detected.rawText.replace(/\s+/g, ' ').trim().slice(0, DOCUMENT_TEXT_MAX_CHARS)
        : detected.kind === 'legacy-document'
          ? // Stored view-only with no extracted text (Track A2): the File
            // Note shows a notice that the file is not searchable.
            ''
          : null

  const images: Array<{
    id: string
    mimeType: string
    byteSize: number
    originalName: string
    checksum: string
    data: Uint8Array
  }> = []
  if (imageExtraction) {
    for (const image of imageExtraction.images) {
      const id = imageIds.get(image.name)
      if (!id) throw new Error('Invariant: extracted image without an id')
      images.push({
        id,
        mimeType: image.mimeType,
        byteSize: image.bytes.length,
        originalName: image.name,
        checksum: checksumOf(image.bytes),
        data: image.bytes
      })
    }
  }

  const pageTitle =
    (input.title ?? importedNoteTitle(input.originalName)) || DEFAULT_IMPORTED_PAGE_TITLE
  let page: PreparedImport['page'] = null
  if (pageId !== null && targetType !== null) {
    let content: string
    if (targetType === 'markdown') {
      content = serializeMarkdownContent({ version: 1, markdown: markdown ?? '' })
    } else if (targetType === 'html') {
      // Imported HTML is a native HTML page with scripts disabled. The raw text
      // is stored verbatim; the editor's sandbox is the actual boundary.
      const source = detected.kind === 'text' ? detected.rawText : (markdown ?? '')
      content = serializeHtmlContent({
        version: HTML_CONTENT_VERSION_LATEST,
        html: source,
        jsEnabled: false
      })
    } else if (targetType === 'code') {
      // Code is inert data: the language is metadata for highlighting only.
      const source = detected.kind === 'text' ? detected.rawText : (markdown ?? '')
      content = serializeCodeContent({
        version: CODE_CONTENT_VERSION_LATEST,
        language: sourceCodeLanguageFor(input.originalName) ?? CODE_PLAIN_TEXT_LANGUAGE,
        source
      })
    } else if (targetType === 'file') {
      // File Note: a canonical attachment reference, never a copy of the bytes.
      // The shared serializer is the one definition of this shape, so the
      // writer and the workspace/search readers cannot drift apart.
      content = serializeFileContent({
        version: FILE_CONTENT_VERSION_LATEST,
        attachmentUrl: attachmentUrlFor(attachmentId),
        displayName: originalName,
        detectedFormat: detected.format.mime
      })
    } else if (targetType === 'rich') {
      // Rich Note content is canonical BlockNote JSON. The browser converts
      // Markdown to BlockNote blocks (using the app schema) and passes the
      // result as `input.content`; the server validates it here. If no
      // pre-converted content is supplied (e.g. preview before client
      // conversion), keep a markdown placeholder — confirm must override it
      // before commit, and commit rejects an unconverted placeholder.
      if (input.content !== undefined) {
        const parsed = parseRichContent(input.content)
        if (!parsed.ok) {
          return reject('conversion_failed', 422, parsed.error)
        }
        content = input.content
      } else {
        content = serializeMarkdownContent({ version: 1, markdown: markdown ?? '' })
      }
    } else {
      // `diagram`/`render` are not producible from a file import conversion.
      // Reject with a clear message rather than silently creating invalid content.
      return reject(
        'conversion_failed',
        422,
        `Files cannot be converted to ${targetType} notes. Choose Markdown, Rich Note, HTML, Code Note, or Document instead.`
      )
    }
    page = {
      id: pageId,
      title: pageTitle,
      pageType: targetType,
      content,
      parentId: input.parentId ?? null,
      icon: input.icon ?? null,
      color: input.color ?? null
    }
  }

  return {
    ok: true,
    attachment: {
      id: attachmentId,
      mimeType: detected.format.mime,
      byteSize: input.bytes.length,
      kind: detected.kind === 'image' ? 'image' : detected.kind === 'media' ? 'media' : 'document',
      extractedText,
      originalName,
      checksum,
      data: input.bytes
    },
    page,
    images,
    provenance:
      pageId !== null
        ? {
            id: crypto.randomUUID(),
            sourceKind: 'file',
            originalName,
            byteSize: input.bytes.length,
            checksum,
            mimeType: detected.format.mime
          }
        : null,
    warnings,
    mimeType: detected.format.mime,
    byteSize: input.bytes.length,
    detectedFormat: detected.format.mime,
    intent,
    markdown: markdown ?? null,
    ...(input.attachToPage ? { attachToPage: input.attachToPage } : {})
  }
}

/**
 * Writes one prepared import inside the caller's transaction. No `BEGIN` here:
 * the single and batch commit wrappers own the lock so a multi-page confirm can
 * commit every item as one unit. Throws on failure so the caller rolls back.
 */
function commitPreparedImportCore(db: Database, prepared: PreparedImport): CommittedImport {
  // D1-A: the original bytes are ALWAYS stored, including for signature-less
  // files. ADR-023 reversed ADR-015 §7 for the ingest path so an imported text
  // file is downloadable like every other document.
  insertAttachment(db, {
    id: prepared.attachment.id,
    mimeType: prepared.attachment.mimeType,
    byteSize: prepared.attachment.byteSize,
    kind: prepared.attachment.kind,
    extractedText: prepared.attachment.extractedText,
    originalName: prepared.attachment.originalName,
    checksum: prepared.attachment.checksum,
    data: prepared.attachment.data
  })

  if (prepared.page !== null) {
    // Conversion runs exactly when createPage is true, which is the only case
    // that sets pageId. Fail loudly rather than store a page-less import if
    // that invariant is ever broken.
    if (prepared.provenance === null) {
      throw new Error('Invariant: page requested without a provenance descriptor')
    }

    // Store every extracted image under the id the Markdown already references.
    // This is inside the same transaction: a failed image write rolls back the
    // page, so the note can never link to an attachment that does not exist.
    for (const image of prepared.images) {
      insertAttachment(db, {
        id: image.id,
        mimeType: image.mimeType,
        byteSize: image.byteSize,
        kind: 'image',
        extractedText: null,
        originalName: image.originalName,
        checksum: image.checksum,
        data: image.data
      })
    }

    createPageCore(db, prepared.page.id, {
      title: prepared.page.title,
      pageType: prepared.page.pageType,
      content: prepared.page.content,
      parentId: prepared.page.parentId,
      icon: prepared.page.icon,
      color: prepared.page.color
    })
    insertImportSource(db, {
      id: prepared.provenance.id,
      pageId: prepared.page.id,
      attachmentId: prepared.attachment.id,
      sourceKind: prepared.provenance.sourceKind,
      originalName: prepared.provenance.originalName,
      byteSize: prepared.provenance.byteSize,
      checksum: prepared.provenance.checksum,
      mimeType: prepared.provenance.mimeType
    })
  }

  // "Attach to an existing page" is a separate action, not an import event: no
  // page and no provenance row are created. The page is updated through the
  // existing versioned (compare-and-swap) save path inside this same transaction,
  // so a stale version rolls the attachment write back with it — no orphan.
  if (prepared.attachToPage) {
    const target = getPage(db, prepared.attachToPage.pageId)
    if (!target) {
      throw new HierarchyError('Target page not found', 404)
    }
    if (target.pageType !== 'rich' && target.pageType !== 'markdown') {
      throw new IngestValidationError('Attachments can only be added to notes and Markdown pages.')
    }
    const newContent = appendAttachmentReference(
      target.content,
      prepared.attachment.id,
      prepared.attachment.originalName
    )
    // Preserve the page's existing searchable text and add the new document's
    // extracted text, so attaching does not make previously findable prose
    // disappear from the index.
    const indexed = db
      .query('SELECT content FROM search_index WHERE page_id = ?')
      .get(target.id) as { content: string } | null
    const beforeSearchContent = indexed?.content ?? ''
    const searchContent = [beforeSearchContent, prepared.attachment.extractedText ?? '']
      .filter((part) => part.length > 0)
      .join(' ')
    // Attaching is a content change to an existing page, so it must be undoable
    // exactly like a normal versioned save. These are the same core helpers
    // `updatePage` uses; they run inside the caller's transaction (no nested
    // BEGIN), so the snapshot, the CAS write, the search row and the operation
    // row commit as one unit and a stale version rolls all of them back.
    const beforeRevisionId = captureRevisionCore(
      db,
      target,
      beforeSearchContent,
      'before_update',
      'local-client'
    )
    updatePageCore(db, target.id, {
      content: newContent,
      version: prepared.attachToPage.expectedVersion,
      searchContent
    })
    logOperationCore(db, 'page.update', target.id, beforeRevisionId, 'local-client')
  }

  return {
    pageId: prepared.page?.id ?? null,
    attachmentId: prepared.attachment.id,
    mimeType: prepared.mimeType,
    byteSize: prepared.byteSize,
    warnings: prepared.warnings
  }
}

/** Commits one prepared import in a single transaction (the original path). */
export function commitPreparedImport(db: Database, prepared: PreparedImport): IngestResult {
  db.run('BEGIN IMMEDIATE')
  try {
    const committed = commitPreparedImportCore(db, prepared)
    db.run('COMMIT')
    return {
      ok: true,
      attachmentId: committed.attachmentId,
      pageId: committed.pageId,
      mimeType: committed.mimeType,
      byteSize: committed.byteSize,
      warnings: committed.warnings
    }
  } catch (err) {
    db.run('ROLLBACK')
    if (err instanceof HierarchyError) {
      return reject('parent_not_found', 404, 'Parent page not found')
    }
    if (err instanceof PageVersionConflictError) {
      return reject(
        'version_conflict',
        409,
        'That page changed since you opened it. Reload it and try again.'
      )
    }
    if (err instanceof IngestValidationError) {
      return reject('invalid_field', 400, err.message)
    }
    if (err instanceof PageValidationError) {
      return reject('conversion_failed', 422, err.message)
    }
    throw err
  }
}

/**
 * Commits every prepared import in ONE transaction. This is the confirm path:
 * it reuses `createPageCore` (the same core `createPagesBatch` loops over) plus
 * the existing `insertAttachment`/`insertImportSource` helpers, so a failure in
 * any item rolls the whole set back and no partial import is ever observable.
 */
export function commitPreparedImports(
  db: Database,
  prepareds: readonly PreparedImport[]
): CommitResult {
  db.run('BEGIN IMMEDIATE')
  try {
    const committed = prepareds.map((prepared) => commitPreparedImportCore(db, prepared))
    db.run('COMMIT')
    return { ok: true, committed }
  } catch (err) {
    db.run('ROLLBACK')
    if (err instanceof HierarchyError) {
      return reject('parent_not_found', 404, 'Parent page not found')
    }
    if (err instanceof PageVersionConflictError) {
      return reject(
        'version_conflict',
        409,
        'That page changed since you opened it. Reload it and try again.'
      )
    }
    if (err instanceof IngestValidationError) {
      return reject('invalid_field', 400, err.message)
    }
    if (err instanceof PageValidationError) {
      return reject('conversion_failed', 422, err.message)
    }
    throw err
  }
}

/**
 * Ingests one file: prepare, then store bytes + page + provenance in a single
 * transaction. Failure is always a structured value, never a thrown error, so
 * an HTTP consumer can map it to a status without guessing.
 */
export async function ingestFile(
  db: Database,
  input: IngestFileInput,
  deps: IngestDependencies
): Promise<IngestResult> {
  const prepared = await prepareImport(input, deps)
  if (!prepared.ok) return prepared
  return commitPreparedImport(db, prepared)
}

// ---------------------------------------------------------------------------
// File Note revision replacement
// ---------------------------------------------------------------------------

/** Caller-supplied fields of a File Note revision, alongside the uploaded bytes. */
export interface FileNoteRevisionInput {
  readonly pageId: string
  readonly expectedVersion: number
  readonly displayName: string
  /**
   * Advisory client hint. The byte-detected MIME from the one ingest pipeline
   * is authoritative for the stored `detectedFormat`, exactly as on creation.
   */
  readonly detectedFormat: string
}

/** Structured outcome of the atomic replacement commit. */
export type FileNoteRevisionResult =
  | { readonly ok: true; readonly page: Page; readonly attachmentId: string }
  | {
      readonly ok: false
      readonly status: 400 | 404 | 409
      readonly code: 'not_found' | 'version_conflict' | 'invalid_field'
      readonly message: string
    }

/**
 * Writes one File Note revision inside the caller's transaction. No `BEGIN`
 * here: the wrapper owns the lock so the attachment, the before_update
 * revision, the compare-and-swap page write and the operation row commit as a
 * single unit. A stale version throws `PageVersionConflictError`, which rolls
 * the attachment write back with it — no orphan, no revision, no operation.
 *
 * This is the same set of core helpers the attach-to-page branch of
 * `commitPreparedImportCore` uses; it is not a second ingest pipeline or a
 * second attachment store. Detection and byte storage still come from the one
 * `prepareImport` descriptor.
 */
export function commitFileNoteRevisionCore(
  db: Database,
  prepared: PreparedImport,
  input: FileNoteRevisionInput
): { page: Page; attachmentId: string } {
  // The new bytes go into the one attachment store, verbatim, with the
  // pipeline's detection and checksum — never a client-side copy of the rules.
  insertAttachment(db, {
    id: prepared.attachment.id,
    mimeType: prepared.attachment.mimeType,
    byteSize: prepared.attachment.byteSize,
    kind: prepared.attachment.kind,
    extractedText: prepared.attachment.extractedText,
    originalName: prepared.attachment.originalName,
    checksum: prepared.attachment.checksum,
    data: prepared.attachment.data
  })

  // Read the target under the write lock and refuse anything that is not a
  // File Note, so a stray id cannot overwrite an unrelated page's content.
  const target = getPage(db, input.pageId)
  if (!target) throw new HierarchyError('Document not found', 404)
  if (target.pageType !== 'file') {
    throw new IngestValidationError('A new revision can only be uploaded to a Document.')
  }

  // The shared serializer is the one definition of this shape, so the writer
  // and every reader (search, retention, history) cannot drift apart.
  const content = serializeFileContent({
    version: FILE_CONTENT_VERSION_LATEST,
    attachmentUrl: attachmentUrlFor(prepared.attachment.id),
    displayName: input.displayName,
    detectedFormat: prepared.attachment.mimeType || input.detectedFormat
  })
  const beforeSearchContent = searchContentForPage(db, target.pageType, target.content)
  const searchContent = searchContentForPage(db, 'file', content)

  // Same cores `updatePage` uses, run inside this caller-owned transaction: the
  // snapshot, the CAS write, the search row and the operation row commit
  // together, and a stale version rolls all of them back.
  const beforeRevisionId = captureRevisionCore(
    db,
    target,
    beforeSearchContent,
    'before_update',
    'local-client'
  )
  const updated = updatePageCore(db, target.id, {
    content,
    version: input.expectedVersion,
    searchContent
  })
  if (updated === null) throw new HierarchyError('Document not found', 404)
  logOperationCore(db, 'page.update', target.id, beforeRevisionId, 'local-client')
  return { page: updated, attachmentId: prepared.attachment.id }
}

/** Commits one File Note revision in a single transaction. */
export function replaceFileNoteAttachment(
  db: Database,
  prepared: PreparedImport,
  input: FileNoteRevisionInput
): FileNoteRevisionResult {
  db.run('BEGIN IMMEDIATE')
  try {
    const committed = commitFileNoteRevisionCore(db, prepared, input)
    db.run('COMMIT')
    return { ok: true, ...committed }
  } catch (err) {
    db.run('ROLLBACK')
    if (err instanceof PageVersionConflictError) {
      return {
        ok: false,
        status: 409,
        code: 'version_conflict',
        message: 'That page changed since you opened it. Reload it and try again.'
      }
    }
    if (err instanceof HierarchyError) {
      return { ok: false, status: 404, code: 'not_found', message: err.message }
    }
    if (err instanceof IngestValidationError) {
      return { ok: false, status: 400, code: 'invalid_field', message: err.message }
    }
    throw err
  }
}
