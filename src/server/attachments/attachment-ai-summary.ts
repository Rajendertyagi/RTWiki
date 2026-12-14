import type { AttachmentRecord } from './attachment-repository.js'

/**
 * The metadata an external AI may see for an attachment (ADR-057).
 *
 * Deliberately excludes bytes and extracted text: text is served separately by
 * `/text` or `/markdown`, and `hasExtractedText` only says whether it exists.
 */
export interface AiAttachmentSummary {
  id: string
  originalName: string | null
  mimeType: string
  kind: AttachmentRecord['kind']
  byteSize: number
  hasExtractedText: boolean
}

/**
 * Whether an attachment row carries extracted text an AI can read.
 *
 * The one definition shared by the AI list summaries (`hasExtractedText`) and
 * the `/text` route (`extracted`), so the two surfaces cannot disagree about
 * what "has text" means.
 */
export function hasExtractedText(extractedText: string | null): boolean {
  return extractedText !== null && extractedText !== ''
}

/** One definition for both AI list endpoints (page-scoped and global). */
export function toAiAttachmentSummary(record: AttachmentRecord): AiAttachmentSummary {
  return {
    id: record.id,
    originalName: record.originalName,
    mimeType: record.mimeType,
    kind: record.kind,
    byteSize: record.byteSize,
    hasExtractedText: hasExtractedText(record.extractedText)
  }
}
