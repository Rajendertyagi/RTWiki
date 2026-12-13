import { IMAGE_FILE_ACCEPT_ATTRIBUTE } from '../../../../shared/attachments/image-formats.js'
import { pickFile } from './file-picker.js'

/**
 * Opens the OS file picker for a single image and resolves with the chosen file.
 *
 * The accepted list is derived from the formats the server will detect, so
 * the picker and the server cannot drift apart. Everything else — creating,
 * awaiting and cleaning up the input, and the cancel grace — is the shared
 * {@link pickFile} implementation.
 */
export function pickImage(): Promise<File | null> {
  return pickFile(IMAGE_FILE_ACCEPT_ATTRIBUTE)
}
