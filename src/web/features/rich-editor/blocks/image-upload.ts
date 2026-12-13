import { notifications } from '@mantine/notifications'
import { UI_TEXT } from '../../../config/index.js'
import { postAttachment, readAttachmentUrl } from './attachment-upload.js'

/**
 * Uploads one image and returns the URL to store in the block.
 *
 * This is the single client entry point for images. BlockNote calls it for the
 * file picker, for paste and for drop, so all three go through one request shape
 * and one set of failure messages - there is no second path to keep in step.
 *
 * ## Why failures are reported here and not by the caller
 *
 * Paste and drop are handled inside BlockNote, not by RTWiki, so a caller-owned
 * error message would only ever appear for the Insert-menu route. Reporting from
 * this function means a rejected image is explained no matter which route
 * produced it. The error is still rethrown so the caller can restore its own
 * state; it is only the *message* that is owned centrally.
 *
 * ## What it deliberately does not do
 *
 * It does not check the file's type before sending, and it does not build a
 * `data:` URL as a fallback. Both would be a second, weaker copy of rules the
 * server already enforces from the file's actual bytes: the browser only knows
 * the declared type, which is the very thing that cannot be trusted. The one
 * check kept here is the size limit, and only to spare the user a pointless wait
 * - the server rejects it regardless. The request itself is the shared
 * {@link postAttachment}; this module owns only the image wording.
 */
export async function uploadImage(file: File): Promise<string> {
  try {
    return await postImage(file)
  } catch (err) {
    const message = err instanceof Error ? err.message : UI_TEXT.imageUploadFailed
    notifications.show({
      title: UI_TEXT.imageUploadFailedTitle,
      message,
      color: 'red',
      autoClose: 8000
    })
    throw err instanceof Error ? err : new Error(message)
  }
}

async function postImage(file: File): Promise<string> {
  const payload = await postAttachment(file, {
    tooLarge: UI_TEXT.imageTooLarge,
    failed: UI_TEXT.imageUploadFailed,
    messageForStatus
  })
  // `postAttachment` has already refused a reply with no stored URL; this
  // re-read is the same check at the point the URL is handed back.
  const url = readAttachmentUrl(payload)
  if (!url) throw new Error(UI_TEXT.imageUploadFailed)
  return url
}

/**
 * Picks the message for a failed upload.
 *
 * The server distinguishes why it refused an upload, and the reasons a user can
 * actually act on - an SVG, and too many pixels - get their own words rather than
 * a generic failure. A reason code is preferred over the status because the
 * status alone cannot tell those apart.
 */
function messageForStatus(status: number, code: string | null): string {
  if (code === 'svg_not_supported') return UI_TEXT.imageSvgNotSupported
  if (code === 'too_many_pixels') return UI_TEXT.imageTooManyPixels
  if (code === 'unsupported_type') return UI_TEXT.attachmentUnsupportedType
  if (status === 413) return UI_TEXT.imageTooLarge
  return UI_TEXT.imageUploadFailed
}
