import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import {
  type ImportIntent,
  type ImportItemFields,
  type ImportPreview,
  ImportPreviewSchema
} from '@rtwiki/shared/schemas/import.js'
import { PageSchema } from '@rtwiki/shared/schemas/pages'
import { z } from 'zod'
import { BACKUP_TIMEOUT_MS, importTimeoutMs, requestForm, requestJson, requestRaw } from './http.js'

const API_BASE = '/api'

const ImportWarningSchema = z.object({
  code: z.string(),
  message: z.string()
})

const PartialImportedPageSchema = z.strictObject({
  id: z.string().min(1)
})

const PartialImportedAttachmentSchema = z.strictObject({
  id: z.string().min(1),
  mimeType: z.string(),
  byteSize: z.number().int().nonnegative()
})

const FullImportedAttachmentSchema = z.object({
  id: z.string().min(1),
  mimeType: z.string(),
  byteSize: z.number().int().nonnegative(),
  kind: z.enum(['image', 'document', 'media']),
  extractedText: z.string().nullable(),
  originalName: z.string().nullable(),
  checksum: z.string().nullable(),
  createdAt: z.string()
})

const PartialImportProvenanceSchema = z.strictObject({
  pageId: z.string().min(1),
  attachmentId: z.string().min(1),
  sourceKind: z.string(),
  originalName: z.string()
})

const FullImportProvenanceSchema = z.object({
  id: z.string().min(1),
  pageId: z.string().min(1),
  attachmentId: z.string().min(1),
  sourceKind: z.string(),
  originalName: z.string(),
  byteSize: z.number().int().nonnegative(),
  checksum: z.string(),
  mimeType: z.string(),
  createdAt: z.string()
})

/**
 * Validates `POST /api/import` responses with canonical `PageSchema` while
 * explicitly preserving the backend's intentional partial post-commit fallback
 * (`{ id }`, partial attachment, partial provenance) when diagnostic readback
 * misses a committed row (`handlers_import.rs`).
 */
export const ImportResultSchema = z.object({
  page: z.union([PageSchema, PartialImportedPageSchema]).nullable(),
  attachment: z.union([FullImportedAttachmentSchema, PartialImportedAttachmentSchema]),
  provenance: z.union([FullImportProvenanceSchema, PartialImportProvenanceSchema]).nullable(),
  warnings: z.array(ImportWarningSchema)
})

export const ImportConfirmResultSchema = z.object({
  pages: z.array(PageSchema),
  warnings: z.array(ImportWarningSchema)
})

/** The attachment record the server reads back after a successful import. */
export type ImportedAttachment = z.infer<typeof FullImportedAttachmentSchema>

/** The provenance snapshot written in the same transaction as the page. */
export type ImportProvenance = z.infer<typeof FullImportProvenanceSchema>

export type ImportWarning = z.infer<typeof ImportWarningSchema>

export interface ImportResult {
  /** `null` for an attachment-only (`attach`) import; partial `{ id }` if post-commit readback missed. */
  page: Page | { id: string } | null
  attachment: ImportedAttachment | z.infer<typeof PartialImportedAttachmentSchema>
  /** `null` for an attachment-only (`attach`) import; partial snapshot if post-commit readback missed. */
  provenance: ImportProvenance | z.infer<typeof PartialImportProvenanceSchema> | null
  warnings: ImportWarning[]
}

/** Options shared by the single-file and preview requests (Phase 2). */
export interface ImportRequestOptions {
  readonly title?: string
  readonly parentId?: string
  readonly intent?: ImportIntent
  readonly targetType?: PageType
  readonly items?: readonly ImportItemFields[]
  readonly signal?: AbortSignal
}

// `ImportPreview` / `ImportPreviewPage` come from the shared Zod schema, so the
// client and server cannot disagree about the preview response shape.
export type { ImportPreview, ImportPreviewPage } from '@rtwiki/shared/schemas/import.js'

/** What a successful confirm committed. */
export type ImportConfirmResult = z.infer<typeof ImportConfirmResultSchema>

/**
 * Sends one file through the server's single ingest pipeline and returns the
 * page, attachment, provenance and warnings it committed together.
 */
export async function importFile(file: File, opts?: ImportRequestOptions): Promise<ImportResult> {
  const form = new FormData()
  form.append('file', file)
  if (opts?.title !== undefined) form.append('title', opts.title)
  if (opts?.parentId !== undefined) form.append('parentId', opts.parentId)
  if (opts?.intent !== undefined) form.append('intent', opts.intent)
  if (opts?.targetType !== undefined) form.append('targetType', opts.targetType)
  if (opts?.items !== undefined) form.append('items', JSON.stringify(opts.items))
  form.append('source', JSON.stringify({ kind: 'file' }))

  return requestForm<ImportResult>(`${API_BASE}/import`, form, {
    timeoutMs: importTimeoutMs(1),
    signal: opts?.signal,
    schema: ImportResultSchema,
    fallbackError: 'Failed to import file'
  })
}

/**
 * Runs the server's real detection/conversion stage without committing anything.
 * The returned `previewId` is a one-time key: confirm consumes it, and a second
 * confirm is refused. Nothing is stored until `confirmImport` is called.
 */
export async function previewImport(
  files: File | File[],
  opts?: ImportRequestOptions
): Promise<ImportPreview> {
  const fileList = Array.isArray(files) ? files : [files]
  const form = new FormData()
  for (const file of fileList) form.append('file', file)
  if (opts?.title !== undefined) form.append('title', opts.title)
  if (opts?.parentId !== undefined) form.append('parentId', opts.parentId)
  if (opts?.intent !== undefined) form.append('intent', opts.intent)
  if (opts?.targetType !== undefined) form.append('targetType', opts.targetType)
  if (opts?.items !== undefined) form.append('items', JSON.stringify(opts.items))
  form.append('source', JSON.stringify({ kind: 'file' }))

  return requestForm<ImportPreview>(`${API_BASE}/import/preview`, form, {
    timeoutMs: importTimeoutMs(fileList.length),
    signal: opts?.signal,
    schema: ImportPreviewSchema,
    fallbackError: 'Failed to preview import'
  })
}

/**
 * Releases a preview the user cancelled so the server can drop its retained
 * bytes immediately. Fire-and-forget by design.
 */
export function discardImportPreview(previewId: string): void {
  void requestRaw(`${API_BASE}/import/preview/${encodeURIComponent(previewId)}`, {
    method: 'DELETE'
  }).catch(() => {
    // Deliberately swallowed: discarding is best-effort; server TTL is the backstop.
  })
}

/**
 * Commits every prepared page from a preview in one transaction.
 */
export async function confirmImport(
  previewId: string,
  opts?: { parentId?: string | null; items?: readonly ImportItemFields[]; signal?: AbortSignal }
): Promise<ImportConfirmResult> {
  return requestJson<ImportConfirmResult>(`${API_BASE}/import/confirm`, {
    method: 'POST',
    timeoutMs: BACKUP_TIMEOUT_MS,
    signal: opts?.signal,
    schema: ImportConfirmResultSchema,
    json: {
      previewId,
      ...(opts?.parentId !== undefined ? { parentId: opts.parentId } : {}),
      ...(opts?.items !== undefined ? { items: opts.items } : {})
    },
    fallbackError: 'Failed to confirm import'
  })
}
