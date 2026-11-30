import { notifications } from '@mantine/notifications'
import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '@rtwiki/shared/constants'
import { UI_TEXT } from '../../../config/index.js'

/**
 * Uploads one document and returns the URL the browser should offer it from.
 *
 * Mirrors `uploadImage` on purpose: one request shape, one set of failure
 * messages, and no second code path for a paste or a drop to diverge from. The
 * two differ only in what they are called and what the user is told.
 *
 * ## What it deliberately does not do
 *
 * It does not check the file's type before sending, and it does not build a
 * `data:` URL as a fallback. Both would be a second, weaker copy of rules the
 * server already enforces from the file's own bytes. The one check kept here is
 * the size limit, and only to spare the user a pointless wait — the server
 * rejects it regardless.
 */
export async function uploadDocument(file: File): Promise<string> {
  try {
    return (await postDocumentRecord(file)).url
  } catch (err) {
    const message = err instanceof Error ? err.message : UI_TEXT.documentUploadFailed
    notifications.show({
      title: UI_TEXT.documentUploadFailedTitle,
      message,
      color: 'red',
      autoClose: 8000
    })
    throw err instanceof Error ? err : new Error(message)
  }
}

/** The stored attachment's identity, as returned by the one upload endpoint. */
export interface UploadedAttachmentRecord {
  /** Canonical `/api/attachments/<id>` reference. */
  readonly url: string
  /** Byte-detected MIME type decided by the server, never the browser's guess. */
  readonly mimeType: string
  /** Safe original name kept for display. */
  readonly originalName: string
}

/**
 * Uploads one file through the SAME endpoint and request shape as
 * {@link uploadDocument}, returning the full stored record. File Notes need the
 * server-detected MIME type for `detectedFormat`; this is not a second pipeline
 * — it is the one ingest path with a richer read of its response.
 */
export async function uploadDocumentRecord(file: File): Promise<UploadedAttachmentRecord> {
  try {
    return await postDocumentRecord(file)
  } catch (err) {
    const message = err instanceof Error ? err.message : UI_TEXT.documentUploadFailed
    notifications.show({
      title: UI_TEXT.documentUploadFailedTitle,
      message,
      color: 'red',
      autoClose: 8000
    })
    throw err instanceof Error ? err : new Error(message)
  }
}

async function postDocumentRecord(file: File): Promise<UploadedAttachmentRecord> {
  if (file.size > PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES) {
    throw new Error(UI_TEXT.documentTooLarge)
  }

  const body = new FormData()
  // The field name is the server's contract.
  body.append('file', file, file.name)

  let response: Response
  try {
    response = await fetch('/api/attachments', { method: 'POST', body })
  } catch {
    // A network-level failure says nothing about the file, so it gets the same
    // plain message as a rejection rather than a technical one.
    throw new Error(UI_TEXT.documentUploadFailed)
  }

  if (!response.ok) {
    throw new Error(messageForStatus(response.status, await readErrorCode(response)))
  }

  // The response shape is the server's, so it is checked rather than assumed: an
  // unreadable reply must not become a broken link in the document.
  const payload: unknown = await response.json().catch(() => null)
  const url = readAttachmentUrl(payload)
  if (!url) throw new Error(UI_TEXT.documentUploadFailed)
  // A large document is still stored; the server's advisory warning is shown
  // without interrupting the insert.
  const warning = readWarning(payload)
  if (warning) {
    notifications.show({
      title: UI_TEXT.documentSizeWarningTitle,
      message: warning,
      color: 'yellow',
      autoClose: 8000
    })
  }
  return {
    url,
    mimeType: readAttachmentMimeType(payload) ?? '',
    originalName: readAttachmentOriginalName(payload) ?? file.name
  }
}

/** Reads the byte-detected MIME type from the upload response, if present. */
function readAttachmentMimeType(payload: unknown): string | null {
  const attachment = readAttachment(payload)
  const mimeType = attachment?.mimeType
  return typeof mimeType === 'string' && mimeType.length > 0 ? mimeType : null
}

/** Reads the safe original name from the upload response, if present. */
function readAttachmentOriginalName(payload: unknown): string | null {
  const attachment = readAttachment(payload)
  const originalName = attachment?.originalName
  return typeof originalName === 'string' && originalName.length > 0 ? originalName : null
}

function readAttachment(payload: unknown): { mimeType?: unknown; originalName?: unknown } | null {
  if (typeof payload !== 'object' || payload === null) return null
  const attachment = (payload as { attachment?: unknown }).attachment
  return typeof attachment === 'object' && attachment !== null
    ? (attachment as { mimeType?: unknown; originalName?: unknown })
    : null
}

/** The advisory message from a successful upload, if the server sent one. */
function readWarning(payload: unknown): string | null {
  if (typeof payload !== 'object' || payload === null) return null
  const warning = (payload as { warning?: unknown }).warning
  if (typeof warning !== 'object' || warning === null) return null
  const message = (warning as { message?: unknown }).message
  return typeof message === 'string' && message.length > 0 ? message : null
}

/**
 * Picks the message for a failed upload, from the server's reason code.
 *
 * Only codes a document can actually produce are handled. `svg_not_supported` and
 * `too_many_pixels` are image verdicts: a document is identified from a real
 * container, so it is never refused for either. They were mapped here, which
 * meant a user attaching a document could in principle have been told an image
 * was too large. An unmapped code falls through to the generic document message.
 */
function messageForStatus(status: number, code: string | null): string {
  if (code === 'unsupported_type') return UI_TEXT.attachmentUnsupportedType
  if (code === 'legacy_office') return UI_TEXT.legacyOfficeFormat
  if (code === 'password_protected') return UI_TEXT.passwordProtectedFormat
  if (status === 413) return UI_TEXT.documentTooLarge
  return UI_TEXT.documentUploadFailed
}

/**
 * Reads the server's reason code, if it sent one.
 *
 * The body is consumed here so the caller does not read it twice; a body that is
 * absent or unreadable simply yields `null`, which falls back to the status.
 */
async function readErrorCode(response: Response): Promise<string | null> {
  const payload: unknown = await response.json().catch(() => null)
  if (typeof payload !== 'object' || payload === null) return null
  const code = (payload as { code?: unknown }).code
  return typeof code === 'string' ? code : null
}

/** Pulls the stored URL out of the upload response, or null if it is not there. */
function readAttachmentUrl(payload: unknown): string | null {
  const attachment = readAttachment(payload)
  if (attachment === null) return null
  const url = (attachment as { url?: unknown }).url
  return typeof url === 'string' && url.length > 0 ? url : null
}
