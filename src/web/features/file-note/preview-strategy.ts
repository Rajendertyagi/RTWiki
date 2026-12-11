import {
  isLegacyOfficeMimeType,
  normaliseMimeType
} from '@rtwiki/shared/attachments/document-formats'
import { resolveCodeLanguage } from '../code/code-registry.js'
import type { DiagramLanguage } from '../rich-editor/blocks/diagram-render.js'

/**
 * The in-app preview policy for a File Note, derived from the byte-detected
 * format (and the display name only as a naming hint for signature-less text).
 *
 * This is deliberately a pure function: it decides *which* renderer owns the
 * file, never renders anything. Keeping the decision separate from the React
 * surface makes the security-relevant choices testable without a DOM — in
 * particular that RTWiki's own Micromark/Shiki/sandbox win over the viewer's
 * Markdown/HTML renderers, and that legacy Office previews view-only.
 */
export type ViewerDocType =
  | 'pdf'
  | 'docx'
  | 'xlsx'
  | 'pptx'
  | 'csv'
  | 'odt'
  | 'ods'
  | 'odp'
  | 'rtf'
  | 'tsv'
  | 'doc'
  | 'xls'
  | 'ppt'

export type FilePreviewStrategy =
  | { kind: 'viewer'; docType: ViewerDocType }
  | { kind: 'diagram'; language: DiagramLanguage }
  | { kind: 'markdown' }
  | { kind: 'code'; language: string }
  | { kind: 'text' }
  | { kind: 'html' }
  | { kind: 'image' }
  | { kind: 'media'; mediaType: 'audio' | 'video' }
  | { kind: 'unsupported'; reason: 'no_preview' }

/** Formats the File Note viewer (office-engine, ADR-038) renders and RTWiki has no better own renderer for. */
const VIEWER_MIME_TYPES: Readonly<Record<string, ViewerDocType>> = {
  'application/pdf': 'pdf',
  'application/vnd.openxmlformats-officedocument.wordprocessingml.document': 'docx',
  'application/vnd.ms-word.document.macroEnabled.12': 'docx',
  'application/vnd.openxmlformats-officedocument.wordprocessingml.template': 'docx',
  'application/vnd.ms-word.template.macroEnabled.12': 'docx',
  'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet': 'xlsx',
  'application/vnd.ms-excel.sheet.macroEnabled.12': 'xlsx',
  'application/vnd.openxmlformats-officedocument.spreadsheetml.template': 'xlsx',
  'application/vnd.ms-excel.template.macroEnabled.12': 'xlsx',
  'application/vnd.openxmlformats-officedocument.presentationml.presentation': 'pptx',
  'application/vnd.ms-powerpoint.presentation.macroEnabled.12': 'pptx',
  'application/vnd.openxmlformats-officedocument.presentationml.template': 'pptx',
  'application/vnd.ms-powerpoint.template.macroEnabled.12': 'pptx',
  'application/vnd.openxmlformats-officedocument.presentationml.slideshow': 'pptx',
  'application/vnd.ms-powerpoint.slideshow.macroEnabled.12': 'pptx',
  'text/csv': 'csv',
  'application/vnd.oasis.opendocument.text': 'odt',
  'application/vnd.oasis.opendocument.spreadsheet': 'ods',
  'application/vnd.oasis.opendocument.presentation': 'odp',
  'application/rtf': 'rtf',
  // Legacy binary Office (Track A2): stored view-only and rendered by the
  // viewer. The viewer lookup runs before any refusal, so these win.
  'application/msword': 'doc',
  'application/vnd.ms-excel': 'xls',
  'application/vnd.ms-powerpoint': 'ppt'
}

/**
 * The viewer docTypes that are legacy binary Office, derived from the one
 * MIME definition in `document-formats.ts` so the Open-externally hiding
 * below and the server's `/view` refusal cannot drift apart.
 */
const LEGACY_VIEWER_DOC_TYPES: ReadonlySet<ViewerDocType> = new Set(
  Object.entries(VIEWER_MIME_TYPES)
    .filter(([mime]) => isLegacyOfficeMimeType(mime))
    .map(([, docType]) => docType)
)

/**
 * Containers RTWiki stores but the viewer has no renderer for. They stay
 * downloadable; claiming a preview would be a lie.
 */
const NO_PREVIEW_MIME_TYPES = new Set([
  'application/vnd.oasis.opendocument.graphics',
  'application/epub+zip',
  'application/x-tex'
])

/**
 * Diagram-source extensions for signature-less text, mapped to the host
 * dispatcher's languages (E4). Checked only inside the text-like branch
 * below, so a binary Word template named `.dot` (detected `application/msword`)
 * can never be routed to Graphviz by its name.
 */
const DIAGRAM_EXTENSION_LANGUAGES: Readonly<Record<string, DiagramLanguage>> = {
  mmd: 'mermaid',
  mermaid: 'mermaid',
  puml: 'plantuml',
  plantuml: 'plantuml',
  pu: 'plantuml',
  wsd: 'plantuml',
  iuml: 'plantuml',
  dot: 'graphviz',
  gv: 'graphviz'
}

/** Lower-cased final extension of a display name, or '' when there is none. */
function extensionOf(displayName: string | undefined): string {
  if (typeof displayName !== 'string') return ''
  const dot = displayName.lastIndexOf('.')
  if (dot < 0 || dot === displayName.length - 1) return ''
  return displayName.slice(dot + 1).toLowerCase()
}

/**
 * Chooses the preview owner for one File Note.
 *
 * The order matters: RTWiki's own renderers are checked before any viewer
 * fallback, so a Markdown file is never handed to `marked` and a raw HTML file
 * is never handed to the viewer's iframe — both would bypass RTWiki's single
 * sanitisation/sandbox decisions.
 */
export function resolvePreviewStrategy(
  detectedFormat: string,
  displayName?: string
): FilePreviewStrategy {
  const mime = normaliseMimeType(detectedFormat) ?? ''

  const viewerDocType = VIEWER_MIME_TYPES[mime]
  if (viewerDocType !== undefined) return { kind: 'viewer', docType: viewerDocType }

  if (NO_PREVIEW_MIME_TYPES.has(mime)) {
    return { kind: 'unsupported', reason: 'no_preview' }
  }

  if (mime === 'text/markdown') return { kind: 'markdown' }
  if (mime === 'text/html') return { kind: 'html' }
  if (mime === 'application/json') return { kind: 'code', language: 'json' }

  if (mime.startsWith('image/')) return { kind: 'image' }
  if (mime.startsWith('audio/')) return { kind: 'media', mediaType: 'audio' }
  if (mime.startsWith('video/')) return { kind: 'media', mediaType: 'video' }

  // Signature-less text: the extension is only a naming hint. The one code
  // language registry decides whether it is source; Markdown/HTML are routed
  // to RTWiki's own renderers above, never to Shiki or the viewer.
  if (mime === 'text/plain' || mime === '') {
    const extension = extensionOf(displayName)
    if (extension === 'md') return { kind: 'markdown' }
    if (extension === 'html' || extension === 'htm') return { kind: 'html' }
    const diagramLanguage = DIAGRAM_EXTENSION_LANGUAGES[extension]
    if (diagramLanguage !== undefined) return { kind: 'diagram', language: diagramLanguage }
    // TSV is text/plain with a .tsv name (its MIME is never an accepted
    // detected format): sheet preview through the viewer, view-only.
    if (extension === 'tsv') return { kind: 'viewer', docType: 'tsv' }
    const language = resolveCodeLanguage(extension)
    if (language !== undefined && language !== 'markdown' && language !== 'html') {
      return { kind: 'code', language }
    }
    return { kind: 'text' }
  }

  return { kind: 'unsupported', reason: 'no_preview' }
}

/**
 * Short format label for the status-bar badge (Track C3): the familiar
 * extension for known document types, extension fallback for signature-less
 * text, then the MIME subtype. Pure, like the strategy itself.
 */
/**
 * Office/ODF/RTF extensions whose own spelling is the better label: a
 * macro-enabled or template variant detected as its base MIME still reads
 * as itself (DOCM, DOTX, XLSM, PPTM, POTX, PPSX, ODT, RTF…).
 */
const OFFICE_FORMAT_EXTENSIONS: ReadonlySet<string> = new Set([
  'docx',
  'docm',
  'dotx',
  'dotm',
  'xlsx',
  'xlsm',
  'xltx',
  'xltm',
  'pptx',
  'pptm',
  'potx',
  'potm',
  'ppsx',
  'ppsm',
  'odt',
  'ods',
  'odp',
  'odg',
  'rtf',
  'doc',
  'xls',
  'ppt'
])

export function fileNoteFormatLabel(detectedFormat: string, displayName?: string): string {
  const mime = normaliseMimeType(detectedFormat) ?? detectedFormat
  const ext = extensionOf(displayName)
  if (OFFICE_FORMAT_EXTENSIONS.has(ext)) return ext.toUpperCase()
  switch (mime) {
    case 'application/vnd.openxmlformats-officedocument.wordprocessingml.document':
    case 'application/vnd.ms-word.document.macroEnabled.12':
    case 'application/vnd.openxmlformats-officedocument.wordprocessingml.template':
    case 'application/vnd.ms-word.template.macroEnabled.12':
      return 'DOCX'
    case 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet':
    case 'application/vnd.ms-excel.sheet.macroEnabled.12':
    case 'application/vnd.openxmlformats-officedocument.spreadsheetml.template':
    case 'application/vnd.ms-excel.template.macroEnabled.12':
      return 'XLSX'
    case 'application/vnd.openxmlformats-officedocument.presentationml.presentation':
    case 'application/vnd.ms-powerpoint.presentation.macroEnabled.12':
    case 'application/vnd.openxmlformats-officedocument.presentationml.template':
    case 'application/vnd.ms-powerpoint.template.macroEnabled.12':
    case 'application/vnd.openxmlformats-officedocument.presentationml.slideshow':
    case 'application/vnd.ms-powerpoint.slideshow.macroEnabled.12':
      return 'PPTX'
    case 'application/msword':
      return 'DOC'
    case 'application/vnd.ms-excel':
      return 'XLS'
    case 'application/vnd.ms-powerpoint':
      return 'PPT'
    case 'application/pdf':
      return 'PDF'
    case 'text/csv':
      return 'CSV'
    default: {
      const ext = extensionOf(displayName)
      if (ext !== '') return ext.toUpperCase()
      const subtype = mime.split('/').pop() ?? mime
      return subtype.toUpperCase()
    }
  }
}

/**
 * The "Open externally" target for a File Note. Documents use ADR-016's
 * separate inline `/view` route; images and media are already drawn inline by
 * the download route, so they use the canonical URL directly. Download always
 * uses the canonical URL, whose server-set disposition forces a save.
 */
export function fileNoteOpenUrl(attachmentUrl: string, strategy: FilePreviewStrategy): string {
  if (attachmentUrl === '') return ''
  // Legacy binary Office is excluded from `/view` server-side (Track A2), so
  // there is no inline external target to offer. Download remains available.
  if (strategy.kind === 'viewer' && LEGACY_VIEWER_DOC_TYPES.has(strategy.docType)) return ''
  // Diagram sources are signature-less text, and `/view` refuses those with
  // a 404 (`isServableDocument` requires a non-signatureless format), so
  // there is no inline external target to offer. Download remains available.
  if (strategy.kind === 'diagram') return ''
  // TSV is likewise signature-less text/plain: `/view` 404s it too.
  if (strategy.kind === 'viewer' && strategy.docType === 'tsv') return ''
  const isDocument =
    strategy.kind === 'viewer' ||
    strategy.kind === 'unsupported' ||
    strategy.kind === 'text' ||
    strategy.kind === 'markdown' ||
    strategy.kind === 'code' ||
    strategy.kind === 'html'
  return isDocument ? `${attachmentUrl}/view` : attachmentUrl
}
