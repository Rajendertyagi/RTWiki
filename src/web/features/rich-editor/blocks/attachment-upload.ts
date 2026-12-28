import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '@rtwiki/shared/constants'
import { requestRaw, UPLOAD_TIMEOUT_MS } from '../../../services/http.js'

/**
 * The per-kind wording for one attachment upload.
 *
 * The request shape is one shared contract (see {@link postAttachment}); what
 * differs between an image and a document is only what the user is told: the
 * too-large message, the generic failure message, and the table that picks a
 * message from the server's reason code. Each kind keeps its own table in its
 * own module (`image-upload.ts`, `document-upload.ts`) so a reason code one
 * kind can never produce is never mapped on the other's path.
 */
export interface AttachmentUploadMessages {
  /** Thrown before sending when the file exceeds the shared size limit. */
  readonly tooLarge: string
  /** Generic failure: network error, unreadable reply, unmapped refusal. */
  readonly failed: string
  /** Picks the message for a refusal, from the server's reason code. */
  readonly messageForStatus: (status: number, code: string | null) => string
}

/**
 * Posts one file to the one attachment endpoint and resolves with the parsed
 * response payload.
 *
 * The size check is reported locally for a fast, friendly failure; the
 * authoritative limit lives in the shared constants, so the two cannot drift
 * apart. The file's type is deliberately not checked before sending: the
 * browser only knows the declared type, which is the very thing that cannot
 * be trusted, and the server enforces its rules from the file's actual bytes.
 *
 * The response shape is the server's, so it is checked rather than assumed:
 * an unreadable reply, or one carrying no stored URL, throws the caller's
 * generic failure message instead of becoming a broken link in the document.
 */
export async function postAttachment(
  file: File,
  messages: AttachmentUploadMessages
): Promise<unknown> {
  if (file.size > PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES) {
    throw new Error(messages.tooLarge)
  }

  const body = new FormData()
  // The field name is the server's contract.
  body.append('file', file, file.name)

  let response: Response
  let text: string
  let bodyError: unknown
  try {
    const raw = await requestRaw('/api/attachments', {
      method: 'POST',
      body,
      timeoutMs: UPLOAD_TIMEOUT_MS
    })
    response = raw.response
    text = raw.text
    bodyError = raw.bodyError
  } catch {
    // A network-level failure says nothing about the file, so it gets the same
    // plain message as a rejection rather than a technical one.
    throw new Error(messages.failed)
  }

  let payload: unknown = null
  try {
    payload = text.trim() ? JSON.parse(text) : null
  } catch {
    payload = null
  }

  if (!response.ok) {
    const code =
      typeof payload === 'object' &&
      payload !== null &&
      typeof (payload as { code?: unknown }).code === 'string'
        ? (payload as { code: string }).code
        : null
    throw new Error(messages.messageForStatus(response.status, code))
  }

  if (bodyError !== undefined || !readAttachmentUrl(payload)) throw new Error(messages.failed)
  return payload
}

/**
 * Reads the server's reason code, if it sent one.
 *
 * The body is consumed here so the caller does not read it twice; a body that is
 * absent or unreadable simply yields `null`, which falls back to the status.
 */
export async function readErrorCode(response: Response): Promise<string | null> {
  const payload: unknown = await response.json().catch(() => null)
  if (typeof payload !== 'object' || payload === null) return null
  const code = (payload as { code?: unknown }).code
  return typeof code === 'string' ? code : null
}

/** The stored attachment object inside an upload response, or null. */
export function readAttachment(payload: unknown): {
  url?: unknown
  mimeType?: unknown
  originalName?: unknown
} | null {
  if (typeof payload !== 'object' || payload === null) return null
  const attachment = (payload as { attachment?: unknown }).attachment
  return typeof attachment === 'object' && attachment !== null
    ? (attachment as { url?: unknown; mimeType?: unknown; originalName?: unknown })
    : null
}

/** Pulls the stored URL out of the upload response, or null if it is not there. */
export function readAttachmentUrl(payload: unknown): string | null {
  const attachment = readAttachment(payload)
  if (attachment === null) return null
  const url = attachment.url
  return typeof url === 'string' && url.length > 0 ? url : null
}
