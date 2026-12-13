import { DOCUMENT_FILE_ACCEPT_ATTRIBUTE } from '../../../../shared/attachments/document-formats.js'
import { pickFile } from './file-picker.js'

/**
 * Opens the OS file picker for a single document and resolves with the choice.
 *
 * The accepted list is derived from the same list the server enforces, so the
 * picker and the server cannot drift apart. Extensions are included as well
 * as types because a signature-less format (.txt, .md) is only identifiable
 * by its extension, and a file input filters far more usefully on both.
 * Everything else — creating, awaiting and cleaning up the input, and the
 * cancel grace — is the shared {@link pickFile} implementation.
 */
export function pickDocument(): Promise<File | null> {
  return pickFile(DOCUMENT_FILE_ACCEPT_ATTRIBUTE)
}
