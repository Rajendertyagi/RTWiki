import type { Page } from '@rtwiki/shared/contracts/pages'
import { attachmentIdFromUrl } from '@rtwiki/shared/schemas/file-content'
import { PageSchema } from '@rtwiki/shared/schemas/pages'
import { UI_TEXT } from '../../config/index.js'
import { requestRaw, UPLOAD_TIMEOUT_MS } from '../../services/http.js'
import {
  clearPageConflict,
  getConflictedVersion,
  getPage,
  latchPageConflict,
  observeConfirmedPage,
  observeServerPage,
  PageVersionConflictError
} from '../../services/pages-api.js'
/**
 * Read helpers for the one attachment store. Every one of these addresses the
 * opaque id from a File Note's canonical reference; none of them invents a
 * second storage path or a client-side copy of the ingest rules.
 */

/** Fetches the stored bytes of a File Note's attachment as a Uint8Array. */
export async function fetchAttachmentBytes(url: string, signal?: AbortSignal): Promise<Uint8Array> {
  const { response, bytes, bodyError } = await requestRaw(url, { signal, asBytes: true })
  if (!response.ok || bodyError !== undefined) {
    throw new Error(`The file could not be loaded (${response.status}).`)
  }
  return bytes ?? new Uint8Array()
}

/**
 * Fetches the server-extracted text of a File Note's attachment.
 *
 * Used for RTWiki's own Markdown/Shiki previews: the text was decided by the
 * one ingest pipeline and is returned as JSON, never as markup. This also works
 * for legacy signature-less rows whose original bytes were discarded.
 */
export async function fetchAttachmentText(url: string, signal?: AbortSignal): Promise<string> {
  const id = attachmentIdFromUrl(url)
  if (id === null) throw new Error('This Document does not reference a valid attachment.')
  const {
    response,
    text: rawText,
    bodyError
  } = await requestRaw(`/api/attachments/${encodeURIComponent(id)}/text`, { signal })
  if (!response.ok || bodyError !== undefined) {
    throw new Error(`The file's text could not be loaded (${response.status}).`)
  }
  let payload: unknown = null
  try {
    payload = rawText.trim() ? JSON.parse(rawText) : null
  } catch {
    payload = null
  }
  if (typeof payload !== 'object' || payload === null) return ''
  const text = (payload as { text?: unknown }).text
  return typeof text === 'string' ? text : ''
}

/**
 * MIME types by file extension for the Blob→File adapter. The engine's saved
 * Blob usually carries its type; when it does not (empty type), the extension
 * of the display name is the fallback. The server still decides the stored
 * format from bytes — this type is advisory metadata only.
 */
const MIME_BY_EXTENSION: Readonly<Record<string, string>> = {
  docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
  pdf: 'application/pdf',
  csv: 'text/csv',
  txt: 'text/plain',
  md: 'text/markdown'
}

/** The advisory MIME type for a display name's extension, or octet-stream. */
export function mimeFromExtension(displayName: string): string {
  const dot = displayName.lastIndexOf('.')
  if (dot < 0 || dot === displayName.length - 1) return 'application/octet-stream'
  const extension = displayName.slice(dot + 1).toLowerCase()
  return Object.hasOwn(MIME_BY_EXTENSION, extension)
    ? MIME_BY_EXTENSION[extension]
    : 'application/octet-stream'
}

/**
 * Wraps an engine-saved Blob as a File for the atomic revision endpoint,
 * preserving the display name and falling back to the extension MIME type
 * when the Blob carries none.
 */
export function blobToFile(blob: Blob, displayName: string): File {
  return new File([blob], displayName, {
    type: blob.type || mimeFromExtension(displayName)
  })
}

/** The server's atomic replacement result: the updated page and the new id. */
export interface FileNoteRevisionResult {
  readonly page: Page
  readonly attachmentId: string
}

/** Validates the replacement response rather than trusting its shape. */
function readRevisionResult(payload: unknown): FileNoteRevisionResult | null {
  if (typeof payload !== 'object' || payload === null) return null
  const attachmentId = (payload as { attachmentId?: unknown }).attachmentId
  if (typeof attachmentId !== 'string' || attachmentId.length === 0) return null
  const parsed = PageSchema.safeParse((payload as { page?: unknown }).page)
  if (!parsed.success) return null
  return { page: parsed.data as Page, attachmentId }
}

/**
 * Replaces a File Note's attachment in ONE server transaction.
 *
 * The bytes, the page id, the expected version and the display metadata travel
 * together, so there is no window in which a stored attachment is not yet
 * referenced by the page. A stale version is answered with 409 and leaves no
 * attachment, revision or operation row behind.
 */
export async function replaceFileNoteRevision(
  file: File,
  pageId: string,
  expectedVersion: number,
  displayName: string,
  detectedFormat: string,
  options?: { resolveConflict?: boolean }
): Promise<FileNoteRevisionResult> {
  if (!options?.resolveConflict) {
    const conflictedVersion = getConflictedVersion(pageId)
    if (conflictedVersion !== undefined) {
      throw new PageVersionConflictError(
        pageId,
        conflictedVersion,
        UI_TEXT.fileNoteRevisionConflict
      )
    }
  }

  const body = new FormData()
  body.append('file', file, file.name)
  body.append('pageId', pageId)
  body.append('expectedVersion', String(expectedVersion))
  body.append('displayName', displayName)
  body.append('detectedFormat', detectedFormat)

  let response: Response
  let text: string
  let bodyError: unknown
  try {
    const raw = await requestRaw('/api/import/file-note-revision', {
      method: 'POST',
      body,
      timeoutMs: UPLOAD_TIMEOUT_MS
    })
    response = raw.response
    text = raw.text
    bodyError = raw.bodyError
  } catch (err) {
    throw new FileNoteAmbiguousUploadError(
      UI_TEXT.fileNoteUploadFailed,
      err instanceof Error ? err : undefined
    )
  }

  if (response.status === 409) {
    latchPageConflict(pageId, expectedVersion)
    throw new PageVersionConflictError(pageId, expectedVersion, UI_TEXT.fileNoteRevisionConflict)
  }
  let payload: unknown = null
  try {
    payload = text.trim() ? JSON.parse(text) : null
  } catch {
    payload = null
  }
  if (!response.ok) {
    let message: string = UI_TEXT.fileNoteUploadFailed
    if (typeof payload === 'object' && payload !== null) {
      const error = (payload as { error?: unknown }).error
      if (typeof error === 'string' && error.length > 0) message = error
    }
    throw new Error(message)
  }

  if (bodyError !== undefined) {
    throw new FileNoteAmbiguousUploadError(UI_TEXT.fileNoteRevisionFailed)
  }
  const result = readRevisionResult(payload)
  if (result === null) {
    throw new FileNoteAmbiguousUploadError(UI_TEXT.fileNoteRevisionFailed)
  }
  // The server already committed this page; monotonically advance observed
  // version without clearing other editors' conflict records.
  if (options?.resolveConflict) {
    observeConfirmedPage(result.page)
  } else {
    observeServerPage(result.page)
  }
  return result
}

/**
 * Thrown when a File Note upload's outcome is unknown (timeout, network drop,
 * or unreadable 2xx body). Callers must reconcile via `reconcileAmbiguousFileNoteRevision`
 * instead of assuming the server rolled back or auto-retrying.
 */
export class FileNoteAmbiguousUploadError extends Error {
  constructor(
    message: string,
    readonly causeError?: Error
  ) {
    super(message)
    this.name = 'FileNoteAmbiguousUploadError'
  }
}

export type FileNoteReconciliationOutcome =
  | { kind: 'committed'; page: Page }
  | { kind: 'conflict'; page: Page }
  | { kind: 'unchanged'; page: Page }
  | { kind: 'missing' }

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.byteLength !== b.byteLength) return false
  for (let i = 0; i < a.byteLength; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

export interface ExpectedFileNoteMetadata {
  readonly displayName?: string
  readonly detectedFormat?: string
}

async function fetchAttachmentWithType(
  url: string,
  signal?: AbortSignal
): Promise<{ bytes: Uint8Array; contentType: string }> {
  const { response, bytes, bodyError } = await requestRaw(url, { signal, asBytes: true })
  if (!response.ok || bodyError !== undefined) {
    throw new Error(`The file could not be loaded (${response.status}).`)
  }
  const rawType = response.headers.get('content-type') ?? ''
  const contentType = rawType.split(';')[0]?.trim().toLowerCase() ?? ''
  return { bytes: bytes ?? new Uint8Array(), contentType }
}

/**
 * Reconciles an ambiguous File Note revision upload by reading the authoritative
 * server page and verifying page type, display name, server-detected MIME, and
 * stored attachment bytes.
 */
export async function reconcileAmbiguousFileNoteRevision(
  pageId: string,
  expectedVersion: number,
  pendingFile: File,
  expectedMetadata?: ExpectedFileNoteMetadata,
  signal?: AbortSignal
): Promise<FileNoteReconciliationOutcome> {
  let latest: Page
  try {
    latest = await getPage(pageId, signal)
  } catch (err) {
    if (err instanceof Error && 'status' in err && (err as { status?: number }).status === 404) {
      return { kind: 'missing' }
    }
    throw err
  }

  if (latest.version === expectedVersion) {
    return { kind: 'unchanged', page: latest }
  }

  // Version moved on: verify page type, display name, authoritative server MIME, and bytes.
  if (latest.pageType === 'file') {
    try {
      const parsed = JSON.parse(latest.content) as {
        attachmentUrl?: unknown
        displayName?: unknown
        detectedFormat?: unknown
      }
      const urlOk = typeof parsed.attachmentUrl === 'string' && parsed.attachmentUrl.length > 0
      const nameOk =
        expectedMetadata?.displayName === undefined ||
        parsed.displayName === expectedMetadata.displayName
      const pageFormat =
        typeof parsed.detectedFormat === 'string' ? parsed.detectedFormat.trim().toLowerCase() : ''
      if (urlOk && nameOk && pageFormat.length > 0) {
        const [stored, localBuffer] = await Promise.all([
          fetchAttachmentWithType(parsed.attachmentUrl as string, signal),
          pendingFile.arrayBuffer()
        ])
        // Rust's ingest pipeline sets detectedFormat from its authoritative
        // attachment mime_type (falling back to the client hint only if empty).
        const mimeOk =
          stored.contentType.length > 0
            ? pageFormat === stored.contentType
            : expectedMetadata?.detectedFormat === undefined ||
              pageFormat === expectedMetadata.detectedFormat.trim().toLowerCase()
        if (mimeOk && bytesEqual(stored.bytes, new Uint8Array(localBuffer))) {
          clearPageConflict(pageId, latest)
          return { kind: 'committed', page: latest }
        }
      }
    } catch {
      // Fall through to conflict if attachment metadata/bytes cannot be verified.
    }
  }

  latchPageConflict(pageId, expectedVersion)
  return { kind: 'conflict', page: latest }
}
