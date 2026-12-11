import type { Page } from '@rtwiki/shared/contracts/pages'
import { attachmentIdFromUrl } from '@rtwiki/shared/schemas/file-content'
import { isNoteColor, isNoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { UI_TEXT } from '../../config/index.js'
import { observeServerPage } from '../../services/pages-api.js'

/**
 * Read helpers for the one attachment store. Every one of these addresses the
 * opaque id from a File Note's canonical reference; none of them invents a
 * second storage path or a client-side copy of the ingest rules.
 */

/** Fetches the stored bytes of a File Note's attachment as a Uint8Array. */
export async function fetchAttachmentBytes(url: string, signal?: AbortSignal): Promise<Uint8Array> {
  const response = await fetch(url, { signal })
  if (!response.ok) {
    throw new Error(`The file could not be loaded (${response.status}).`)
  }
  return new Uint8Array(await response.arrayBuffer())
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
  if (id === null) throw new Error('This File Note does not reference a valid attachment.')
  const response = await fetch(`/api/attachments/${encodeURIComponent(id)}/text`, { signal })
  if (!response.ok) {
    throw new Error(`The file's text could not be loaded (${response.status}).`)
  }
  const payload: unknown = await response.json().catch(() => null)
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
  return MIME_BY_EXTENSION[extension] ?? 'application/octet-stream'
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
  const raw = (payload as { page?: unknown }).page
  if (typeof raw !== 'object' || raw === null) return null
  const candidate = raw as Record<string, unknown>
  if (
    typeof candidate.id !== 'string' ||
    typeof candidate.title !== 'string' ||
    typeof candidate.content !== 'string' ||
    typeof candidate.pageType !== 'string' ||
    typeof candidate.position !== 'number' ||
    typeof candidate.version !== 'number' ||
    typeof candidate.createdAt !== 'string' ||
    typeof candidate.updatedAt !== 'string' ||
    (candidate.parentId !== null && typeof candidate.parentId !== 'string') ||
    (candidate.deletedAt !== null && typeof candidate.deletedAt !== 'string')
  ) {
    return null
  }
  const page: Page = {
    id: candidate.id,
    title: candidate.title,
    content: candidate.content,
    pageType: candidate.pageType as Page['pageType'],
    parentId: candidate.parentId as string | null,
    position: candidate.position,
    createdAt: candidate.createdAt,
    updatedAt: candidate.updatedAt,
    deletedAt: candidate.deletedAt as string | null,
    version: candidate.version,
    // Identity is additive: an older server response simply has no values, and
    // an unknown value is treated as unset rather than crashing the workspace.
    icon: isNoteIcon(candidate.icon) ? candidate.icon : null,
    color: isNoteColor(candidate.color) ? candidate.color : null,
    // Template/snippet flags are additive like identity: an older server
    // response has no values, and anything but literal true reads as false.
    isTemplate: candidate.isTemplate === true,
    isSnippet: candidate.isSnippet === true
  }
  return { page, attachmentId }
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
  detectedFormat: string
): Promise<FileNoteRevisionResult> {
  const body = new FormData()
  body.append('file', file, file.name)
  body.append('pageId', pageId)
  body.append('expectedVersion', String(expectedVersion))
  body.append('displayName', displayName)
  body.append('detectedFormat', detectedFormat)

  let response: Response
  try {
    response = await fetch('/api/import/file-note-revision', { method: 'POST', body })
  } catch {
    throw new Error(UI_TEXT.fileNoteUploadFailed)
  }

  if (response.status === 409) {
    throw new Error(UI_TEXT.fileNoteRevisionConflict)
  }
  if (!response.ok) {
    let message: string = UI_TEXT.fileNoteUploadFailed
    const payload: unknown = await response.json().catch(() => null)
    if (typeof payload === 'object' && payload !== null) {
      const error = (payload as { error?: unknown }).error
      if (typeof error === 'string' && error.length > 0) message = error
    }
    throw new Error(message)
  }

  const result = readRevisionResult(await response.json().catch(() => null))
  if (result === null) throw new Error(UI_TEXT.fileNoteRevisionFailed)
  // The server already committed this page; re-baseline the client's version so
  // a following rename/autosave does not offer the pre-revision version.
  observeServerPage(result.page)
  return result
}
