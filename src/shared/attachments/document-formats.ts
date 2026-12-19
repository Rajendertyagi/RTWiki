/**
 * The document formats RTWiki accepts — the single source of truth for that list.
 *
 * ## The same shape as the image allowlist, for the same reason
 *
 * This module is *policy*: which documents are allowed, and what we call them. It
 * does not inspect bytes. Deciding what a file actually is happens in the Rust
 * backend (`src-tauri/src/documents/detect`), which reads the file's own
 * bytes and then looks the answer up here.
 *
 * The split exists because this file is imported by the browser (the file
 * picker's `accept` attribute), so nothing here may pull in a Node-only module.
 * The parser that does the heavy lifting lives in the Rust backend
 * (`src-tauri/src/documents`), not here.
 *
 * ## Why documents are not detected by their magic number alone
 *
 * `.txt`, `.md` and `.html` have no signature at all — there is nothing in the
 * bytes that says "this is Markdown". The former Bun-side parser
 * (`officeparser`) refused them outright
 * ("Auto-detection of file type from buffer failed"), which is correct: a
 * library cannot know either. RTWiki therefore handles them by *format of
 * origin* rather than by detection:
 *
 * - A `.txt`/`.md`/`.html` upload is identified by the extension the *user's
 *   browser* reports, read **once**, and its text is extracted and stored as the
 *   page's own content. Since ADR-023 its original bytes are also stored and
 *   served back as a forced download (never rendered inline); legacy rows written
 *   before that change still have no bytes and 404.
 * - Everything with a real container (PDF, DOCX, ODT, XLSX, PPTX, RTF, EPUB) is
 *   identified from its bytes, and the bytes decide.
 *
 * The reported extension is therefore a naming hint for signature-less files,
 * never the authority on what the bytes are — a PDF renamed `.txt` is still
 * detected and stored as a PDF.
 */

import { ACCEPTED_IMAGE_FORMATS } from './image-formats.js'
import { ACCEPTED_MEDIA_FORMATS } from './media-formats.js'

/** A document format RTWiki accepts. */
export interface AcceptedDocumentFormat {
  /**
   * The only type recorded and served for this format.
   *
   * Ours, never the uploader's. For the signature-less formats this comes from
   * the reported extension, which is why they are marked below.
   */
  readonly mime: string
  /** The extension used when offering the file for download. */
  readonly ext: string
  /**
   * True when the bytes cannot identify this format, so the reported extension
   * is the only signal available.
   *
   * Such a format has no self-describing bytes, so the reported extension is the
   * only naming hint. Its text is extracted on import, and since ADR-023 its
   * original bytes are stored and served as a forced download. The flag exists so
   * the detection module and the tests can state that plainly rather than leaving
   * it to be inferred.
   */
  readonly signatureless: boolean
}

/**
 * Formats accepted for document attachment.
 *
 * PDF is the common case and is listed first only for readability; the order
 * carries no meaning because each entry is looked up by type.
 *
 * The office and OpenDocument families are included because the Rust document
 * parsers handle them, and because a study note's attachments are overwhelmingly
 * lecture slides and readings rather than spreadsheets.
 *
 * The signature-less trio is deliberately included with `signatureless: true`.
 * They are accepted, their text is extracted, and since ADR-023 their original
 * bytes are stored and served as forced downloads — see the module comment.
 */
export const ACCEPTED_DOCUMENT_FORMATS: readonly AcceptedDocumentFormat[] = [
  { mime: 'application/pdf', ext: 'pdf', signatureless: false },
  // Office Open XML. The macro-enabled and template variants are packaged exactly
  // like their base document (their macros are left unread), so the parser reads
  // them through the base format's parser. They are listed here so the file picker
  // offers them and so byte detection can hand the parser a hint for them.
  {
    mime: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    ext: 'docx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-word.document.macroEnabled.12',
    ext: 'docm',
    signatureless: false
  },
  {
    mime: 'application/vnd.openxmlformats-officedocument.wordprocessingml.template',
    ext: 'dotx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-word.template.macroEnabled.12',
    ext: 'dotm',
    signatureless: false
  },
  {
    mime: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
    ext: 'pptx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-powerpoint.presentation.macroEnabled.12',
    ext: 'pptm',
    signatureless: false
  },
  {
    mime: 'application/vnd.openxmlformats-officedocument.presentationml.template',
    ext: 'potx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-powerpoint.template.macroEnabled.12',
    ext: 'potm',
    signatureless: false
  },
  {
    mime: 'application/vnd.openxmlformats-officedocument.presentationml.slideshow',
    ext: 'ppsx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-powerpoint.slideshow.macroEnabled.12',
    ext: 'ppsm',
    signatureless: false
  },
  {
    mime: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    ext: 'xlsx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-excel.sheet.macroEnabled.12',
    ext: 'xlsm',
    signatureless: false
  },
  {
    mime: 'application/vnd.openxmlformats-officedocument.spreadsheetml.template',
    ext: 'xltx',
    signatureless: false
  },
  {
    mime: 'application/vnd.ms-excel.template.macroEnabled.12',
    ext: 'xltm',
    signatureless: false
  },
  // Legacy binary Office (OLE/CFB). The parser does not extract text from these,
  // so ingest classifies them from their CFB directory stream names and stores
  // the bytes with no extracted text (Track A2, ADR-044). They are previewed
  // view-only by the File Note viewer and are never served inline — see
  // {@link isLegacyOfficeMimeType}.
  { mime: 'application/msword', ext: 'doc', signatureless: false },
  { mime: 'application/vnd.ms-excel', ext: 'xls', signatureless: false },
  { mime: 'application/vnd.ms-powerpoint', ext: 'ppt', signatureless: false },
  // OpenDocument
  { mime: 'application/vnd.oasis.opendocument.text', ext: 'odt', signatureless: false },
  {
    mime: 'application/vnd.oasis.opendocument.presentation',
    ext: 'odp',
    signatureless: false
  },
  { mime: 'application/vnd.oasis.opendocument.spreadsheet', ext: 'ods', signatureless: false },
  { mime: 'application/vnd.oasis.opendocument.graphics', ext: 'odg', signatureless: false },
  // Rich Text, and e-books
  { mime: 'application/rtf', ext: 'rtf', signatureless: false },
  { mime: 'application/epub+zip', ext: 'epub', signatureless: false },
  // LaTeX is a structured document read by the document parser, not by RTWiki's
  // own text reader. It has no magic number, so the reported type supplies the
  // parser hint; it is still `signatureless: false` because the result is a
  // served document.
  { mime: 'application/x-tex', ext: 'tex', signatureless: false },
  // No signature: identified by the reported extension, converted on import,
  // and — since ADR-023 — stored and served back as a forced download. CSV is a
  // text file, so it takes this path (RTWiki's own decoder) rather than going
  // through the document parser.
  { mime: 'text/plain', ext: 'txt', signatureless: true },
  { mime: 'text/markdown', ext: 'md', signatureless: true },
  { mime: 'text/html', ext: 'html', signatureless: true },
  { mime: 'text/csv', ext: 'csv', signatureless: true }
]

/**
 * Fast lookup from a type to the format RTWiki stores.
 *
 * Keys are normalised because {@link acceptedDocumentFormatFor} normalises its
 * input, and media types are case-insensitive. The macro-enabled MIMEs are spelled
 * canonically (`macroEnabled`) in the allowlist, so without this the lookup would
 * never match them.
 */
const ACCEPTED_BY_MIME: ReadonlyMap<string, AcceptedDocumentFormat> = new Map(
  ACCEPTED_DOCUMENT_FORMATS.map((format) => [normaliseMimeType(format.mime) ?? format.mime, format])
)

/**
 * Fast lookup from a bare format key to the format RTWiki stores.
 *
 * The document parser reports a format key (`pdf`, `docx`, `odt`) rather than a
 * media type, so this is the index its results are resolved through. Without it
 * every detected format would need a hand-written key-to-MIME mapping, which is
 * exactly the second list that lets two things disagree.
 */
const ACCEPTED_BY_EXT: ReadonlyMap<string, AcceptedDocumentFormat> = new Map(
  ACCEPTED_DOCUMENT_FORMATS.map((format) => [format.ext, format])
)

/** The subset whose bytes can identify them, and which is therefore served. */
export const SERVED_DOCUMENT_MIME_TYPES: readonly string[] = ACCEPTED_DOCUMENT_FORMATS.filter(
  (f) => !f.signatureless
).map((f) => f.mime)

/**
 * The legacy binary Office MIME types (Track A2): stored and previewed
 * view-only in a File Note, but never served inline on `/view` — the one
 * definition both the preview strategy and the attachment route consult, so
 * the hidden UI button and the server refusal cannot drift apart.
 */
export const LEGACY_OFFICE_MIME_TYPES: ReadonlySet<string> = new Set([
  'application/msword',
  'application/vnd.ms-excel',
  'application/vnd.ms-powerpoint'
])

/** Whether a MIME type is a legacy binary Office format. */
export function isLegacyOfficeMimeType(mime: string | null | undefined): boolean {
  const normalised = normaliseMimeType(mime)
  return normalised !== null && LEGACY_OFFICE_MIME_TYPES.has(normalised)
}

/** Types the client may present in a file input's `accept`. */
export const ACCEPTED_DOCUMENT_MIME_TYPES: readonly string[] = ACCEPTED_DOCUMENT_FORMATS.map(
  (f) => f.mime
)

/**
 * Every extension we accept, for the picker's `accept` attribute.
 *
 * Extensions are listed as well as types because a file input filters far more
 * usefully on `.pdf,.docx` than on the equivalent MIME list, and because a
 * signature-less format is *only* identifiable by its extension.
 */
export const ACCEPTED_DOCUMENT_EXTENSIONS: readonly string[] = ACCEPTED_DOCUMENT_FORMATS.map(
  (f) => `.${f.ext}`
)

/** The `accept` attribute for a document file input, from the same list. */
export const DOCUMENT_FILE_ACCEPT_ATTRIBUTE = [
  ...ACCEPTED_DOCUMENT_MIME_TYPES,
  ...ACCEPTED_DOCUMENT_EXTENSIONS
].join(',')

/**
 * The `accept` attribute for the File Note upload picker (Track F): every
 * document format above plus the image and media formats the File Note
 * workspace previews. Defined once here, beside the document list it extends,
 * so the New Page dialog picker and the workspace cannot drift apart. Server
 * detection stays authoritative — this only steers the picker.
 */
export const FILE_NOTE_UPLOAD_ACCEPT_ATTRIBUTE = [
  DOCUMENT_FILE_ACCEPT_ATTRIBUTE,
  ...ACCEPTED_IMAGE_FORMATS.map((f) => f.mime),
  ...ACCEPTED_IMAGE_FORMATS.map((f) => `.${f.ext}`),
  ...ACCEPTED_MEDIA_FORMATS.map((f) => f.mime),
  ...ACCEPTED_MEDIA_FORMATS.map((f) => `.${f.ext}`)
].join(',')

/** A type RTWiki will accept, or `null` if it is not on the list. */
export function acceptedDocumentFormatFor(
  mime: string | null | undefined
): AcceptedDocumentFormat | null {
  const normalised = normaliseMimeType(mime)
  return normalised ? (ACCEPTED_BY_MIME.get(normalised) ?? null) : null
}

/**
 * Strips parameters from a media type, lowercased.
 *
 * Necessary rather than cosmetic: a `File` built from a `Blob` reports its type
 * with a charset appended — `text/plain;charset=utf-8` — so an exact lookup
 * never matches and every text upload is refused. Trimming at the semicolon is
 * what the media-type specification calls for, and it is why the same trap is
 * avoided for every format rather than only the text ones.
 */
export function normaliseMimeType(mime: string | null | undefined): string | null {
  if (typeof mime !== 'string') return null
  const trimmed = mime.split(';')[0]?.trim().toLowerCase() ?? ''
  return trimmed.length > 0 ? trimmed : null
}

/** A format key the parser reported, resolved to what RTWiki stores. */
export function acceptedDocumentFormatByExt(
  ext: string | null | undefined
): AcceptedDocumentFormat | null {
  if (!ext) return null
  return ACCEPTED_BY_EXT.get(ext.toLowerCase()) ?? null
}

/**
 * The format a signature-less type maps to, or `null`.
 *
 * Separate from {@link acceptedDocumentFormatFor} because it is only ever
 * consulted for a type the parser could not identify, and a caller must not be
 * able to reach a *served* format through it.
 */
export function signaturelessDocumentFormatFor(
  mime: string | null | undefined
): AcceptedDocumentFormat | null {
  const format = acceptedDocumentFormatFor(mime)
  return format?.signatureless ? format : null
}
