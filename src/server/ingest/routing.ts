import type { PageType } from '../../shared/contracts/pages.js'
import { acceptedFormatForExtension } from '../../shared/import/policy.js'
import type { ImportIntent } from '../../shared/schemas/import.js'
import type { DetectedUpload } from './detect-upload.js'
import type { IngestWarning } from './ingest-types.js'

/**
 * The one typed format-routing registry (Phase 2 import).
 *
 * Detection is byte-first and lives in `detect-upload.ts`; this module consumes
 * its result and answers exactly three questions for every accepted format:
 *
 * 1. what intent to use when the caller did not choose one;
 * 2. which page type a `convert` produces (`null` for attachment-only);
 * 3. which warnings must be surfaced to the user.
 *
 * Extensions are hints, never the authority: the detected format decides the
 * route, and a filename that disagrees with the bytes earns an
 * `extension_mismatch` warning while the original name is kept in provenance.
 * Every accepted format has a deliberate route; refusals (unreadable CFB, SVG,
 * TSV, password-protected, empty, undetectable bytes) are decided earlier by
 * detection and are never silently turned into an empty page here.
 */

/** The routing decision for one detected upload. */
export interface ImportRoute {
  /** Effective intent after applying the caller's override. */
  readonly intent: ImportIntent
  /** Page type a `convert`/`file-note` creates; `null` for `attach`. */
  readonly targetType: PageType | null
  /** Warnings that must be shown in the preview and again after confirm. */
  readonly warnings: readonly IngestWarning[]
  /** The detected format's MIME, for the preview's `detectedFormat` field. */
  readonly detectedFormat: string
}

const HTML_SCRIPTS_DISABLED_WARNING: IngestWarning = {
  code: 'html_scripts_disabled',
  message:
    'Scripts in this HTML file are disabled. Enable them on the page only if you trust the source.'
}

const LOSSY_CONVERSION_WARNING: IngestWarning = {
  code: 'lossy_conversion',
  message:
    'This file was converted to an editable note. Some formatting may be lost; the original file is kept as an attachment.'
}

const CSV_TRUNCATED_WARNING: IngestWarning = {
  code: 'csv/truncated',
  message:
    'This spreadsheet has more rows than the table preview can show. The full file is kept as an attachment.'
}

const CSV_PARSE_FALLBACK_WARNING: IngestWarning = {
  code: 'csv/parse_fallback',
  message:
    'This CSV could not be parsed as a table, so its text was imported unchanged. The original file is kept as an attachment.'
}

function extensionMismatchWarning(detectedFormat: string): IngestWarning {
  return {
    code: 'extension_mismatch',
    message: `The file's name does not match its contents (detected as ${detectedFormat}). The original name is kept for reference.`
  }
}

/**
 * Source-code extensions that become an inert Code Note. Code is data here: the
 * language is metadata for highlighting only and is never an execution
 * instruction. Kept as one map so the routing decision has one place to resolve
 * a source-code extension to a language label. This map is intentionally
 * separate from the editor's grammar registry; the Code Note content schema
 * stores the label as metadata.
 */
const SOURCE_CODE_LANGUAGES: Readonly<Record<string, string>> = {
  js: 'javascript',
  jsx: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  ts: 'typescript',
  tsx: 'typescript',
  py: 'python',
  rb: 'ruby',
  go: 'go',
  rs: 'rust',
  java: 'java',
  c: 'c',
  cpp: 'cpp',
  h: 'c',
  hpp: 'cpp',
  cs: 'csharp',
  php: 'php',
  swift: 'swift',
  kt: 'kotlin',
  scala: 'scala',
  sh: 'bash',
  bash: 'bash',
  zsh: 'bash',
  sql: 'sql',
  json: 'json',
  yaml: 'yaml',
  yml: 'yaml',
  toml: 'toml',
  xml: 'xml',
  css: 'css',
  scss: 'scss',
  less: 'less',
  vue: 'vue',
  svelte: 'svelte'
}

/** Lower-cased extension of a file name, without the leading dot. */
export function extensionOf(fileName: string): string | null {
  const dot = fileName.lastIndexOf('.')
  if (dot < 0 || dot === fileName.length - 1) return null
  return fileName.slice(dot + 1).toLowerCase()
}

/** The Code Note language for a source-code file name, or `null`. */
export function sourceCodeLanguageFor(fileName: string): string | null {
  const ext = extensionOf(fileName)
  return ext === null ? null : (SOURCE_CODE_LANGUAGES[ext] ?? null)
}

/**
 * A signature-less media-type hint derived from the filename, for the common
 * case where a multipart parser drops a `text/plain` part's Content-Type.
 * Extensions are hints only: byte detection still decides what the file is.
 */
/**
 * Text-hint extensions (E4/A1): signature-less diagram/TSV sources the File
 * Note preview routes by extension. Hinting `text/plain` here only lets the
 * bytes reach detection, which still decides — a binary Word `.dot`
 * template is a CFB container and is refused long before the
 * signature-less branch.
 */
const TEXT_HINT_EXTENSIONS: ReadonlySet<string> = new Set([
  'mmd',
  'mermaid',
  'puml',
  'plantuml',
  'pu',
  'wsd',
  'iuml',
  'dot',
  'gv',
  'tsv'
])

export function hintedTextTypeFor(fileName: string): string | null {
  const ext = extensionOf(fileName)
  if (ext === null) return null
  if (TEXT_HINT_EXTENSIONS.has(ext)) return 'text/plain'
  if (SOURCE_CODE_LANGUAGES[ext] !== undefined) return 'text/plain'
  const format = acceptedFormatForExtension(ext)
  return format?.signatureless ? format.mime : null
}

/** True when the filename's extension disagrees with the detected bytes. */
function hasExtensionMismatch(detected: DetectedUpload, originalName: string): boolean {
  const ext = extensionOf(originalName)
  if (ext === null) return false
  const hinted = acceptedFormatForExtension(ext)
  if (hinted === null) return false
  return hinted.mime !== detected.format.mime
}

/** Extension groups whose default is an attachment (container documents). */
const ATTACHMENT_BY_DEFAULT_EXTS: ReadonlySet<string> = new Set([
  'pdf',
  'docx',
  'docm',
  'dotx',
  'dotm',
  'pptx',
  'pptm',
  'potx',
  'potm',
  'ppsx',
  'ppsm',
  'xlsx',
  'xlsm',
  'xltx',
  'xltm',
  'ods',
  'odt',
  'odp',
  'odg',
  'rtf',
  'epub',
  'tex'
])

/**
 * Computes the routing decision for a detected upload.
 *
 * `requestedIntent` and `requestedTargetType` are the caller's explicit choices
 * (from the multipart fields or confirm items). When absent, the matrix below
 * supplies the default. An explicit `file-note` always forces the `file` target;
 * an explicit `attach` always clears it.
 */
export function routeImport(
  detected: DetectedUpload,
  originalName: string,
  requestedIntent?: ImportIntent,
  requestedTargetType?: PageType
): ImportRoute {
  const warnings: IngestWarning[] = []
  if (hasExtensionMismatch(detected, originalName)) {
    warnings.push(extensionMismatchWarning(detected.format.mime))
  }

  const ext = detected.format.ext.toLowerCase()
  let defaultIntent: ImportIntent
  let defaultTarget: PageType | null

  if (detected.kind === 'image' || detected.kind === 'media') {
    // Images and media cannot become a note on their own. They are stored as
    // attachments by default; File Note is the explicit way to give one a page.
    defaultIntent = 'attach'
    defaultTarget = null
  } else if (detected.kind === 'legacy-document') {
    // Legacy binary Office (.doc/.xls/.ppt): no text is extracted and there
    // is nothing to convert, so the bytes are stored as an attachment by
    // default. File Note is the explicit way to preview them view-only
    // (Track A2, ADR-044); a convert request is refused in the ingest core.
    defaultIntent = 'attach'
    defaultTarget = null
  } else if (detected.kind === 'text') {
    if (ext === 'html') {
      defaultIntent = 'convert'
      defaultTarget = 'html'
      warnings.push(HTML_SCRIPTS_DISABLED_WARNING)
    } else if (ext === 'csv') {
      defaultIntent = 'convert'
      defaultTarget = 'markdown'
      // CSV-specific warnings are added by the converter, which knows whether
      // it actually fell back or bounded the table.
    } else if (sourceCodeLanguageFor(originalName) !== null) {
      defaultIntent = 'convert'
      defaultTarget = 'code'
    } else {
      defaultIntent = 'convert'
      defaultTarget = 'markdown'
    }
  } else if (ATTACHMENT_BY_DEFAULT_EXTS.has(ext)) {
    defaultIntent = 'attach'
    defaultTarget = null
  } else {
    // A recognised container we have no specific rule for is still stored,
    // never dropped. Attachment is the safe default.
    defaultIntent = 'attach'
    defaultTarget = null
  }

  const intent = requestedIntent ?? defaultIntent
  let targetType: PageType | null
  if (intent === 'attach') {
    targetType = null
  } else if (intent === 'file-note') {
    targetType = 'file'
  } else {
    targetType = requestedTargetType ?? defaultTarget ?? 'markdown'
  }

  // A lossy conversion warning applies only when a container is actually being
  // converted into a note. `attach` stores the bytes verbatim and `file-note`
  // merely references them, so neither loses anything.
  if (intent === 'convert' && detected.kind === 'document') {
    warnings.push(LOSSY_CONVERSION_WARNING)
  }

  return { intent, targetType, warnings, detectedFormat: detected.format.mime }
}

export { CSV_PARSE_FALLBACK_WARNING, CSV_TRUNCATED_WARNING, LOSSY_CONVERSION_WARNING }
