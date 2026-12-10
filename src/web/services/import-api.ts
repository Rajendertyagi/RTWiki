import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import type {
  ImportIntent,
  ImportItemFields,
  ImportPreview
} from '@rtwiki/shared/schemas/import.js'

const API_BASE = '/api'

interface ApiError {
  error: string
  code?: string
}

/** The attachment record the server reads back after a successful import. */
export interface ImportedAttachment {
  id: string
  mimeType: string
  byteSize: number
  kind: 'image' | 'document' | 'media'
  extractedText: string | null
  originalName: string | null
  checksum: string | null
  createdAt: string
}

/** The provenance snapshot written in the same transaction as the page. */
export interface ImportProvenance {
  id: string
  pageId: string
  attachmentId: string
  sourceKind: string
  originalName: string
  byteSize: number
  checksum: string
  mimeType: string
  createdAt: string
}

export interface ImportWarning {
  code: string
  message: string
}

export interface ImportResult {
  /** `null` for an attachment-only (`attach`) import. */
  page: Page | null
  attachment: ImportedAttachment
  /** `null` for an attachment-only (`attach`) import. */
  provenance: ImportProvenance | null
  warnings: ImportWarning[]
}

/** Options shared by the single-file and preview requests (Phase 2). */
export interface ImportRequestOptions {
  readonly title?: string
  readonly parentId?: string
  readonly intent?: ImportIntent
  readonly targetType?: PageType
  readonly items?: readonly ImportItemFields[]
}

// `ImportPreview` / `ImportPreviewPage` come from the shared Zod schema, so the
// client and server cannot disagree about the preview response shape.
export type { ImportPreview, ImportPreviewPage } from '@rtwiki/shared/schemas/import.js'

/** What a successful confirm committed. */
export interface ImportConfirmResult {
  pages: Page[]
  warnings: ImportWarning[]
}

/**
 * Sends one file through the server's single ingest pipeline and returns the
 * page, attachment, provenance and warnings it committed together.
 *
 * The browser never reads the file: detection, conversion and storage all
 * happen server-side, so the client cannot disagree with the server about what
 * was imported. A refusal is surfaced as an `Error` carrying the server's own
 * message, which the picker shows next to the control the user pressed.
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

  const res = await fetch(`${API_BASE}/import`, { method: 'POST', body: form })
  if (!res.ok) {
    const body = (await res.json()) as ApiError
    throw new Error(body.error || `Failed to import file (${res.status})`)
  }
  return (await res.json()) as ImportResult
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
  const form = new FormData()
  for (const file of Array.isArray(files) ? files : [files]) form.append('file', file)
  if (opts?.title !== undefined) form.append('title', opts.title)
  if (opts?.parentId !== undefined) form.append('parentId', opts.parentId)
  if (opts?.intent !== undefined) form.append('intent', opts.intent)
  if (opts?.targetType !== undefined) form.append('targetType', opts.targetType)
  if (opts?.items !== undefined) form.append('items', JSON.stringify(opts.items))
  form.append('source', JSON.stringify({ kind: 'file' }))

  const res = await fetch(`${API_BASE}/import/preview`, { method: 'POST', body: form })
  if (!res.ok) {
    const body = (await res.json()) as ApiError
    throw new Error(body.error || `Failed to preview import (${res.status})`)
  }
  return (await res.json()) as ImportPreview
}

/**
 * Releases a preview the user cancelled so the server can drop its retained
 * bytes immediately. Fire-and-forget by design: this is a memory optimisation,
 * not a write, so a network failure must never surface as a user-facing error —
 * the entry simply expires on its own. No page or attachment is ever created.
 */
export function discardImportPreview(previewId: string): void {
  void fetch(`${API_BASE}/import/preview/${encodeURIComponent(previewId)}`, {
    method: 'DELETE'
  }).catch(() => {
    // Deliberately swallowed: discarding is best-effort and has no user-visible
    // outcome. The server's TTL is the backstop if this request never lands.
  })
}

/**
 * Commits every prepared page from a preview in one transaction. An optional
 * `parentId` overrides the parent captured at preview; omitting it keeps the
 * preview's value. Cancelling means simply never calling this function.
 */
export async function confirmImport(
  previewId: string,
  opts?: { parentId?: string | null; items?: readonly ImportItemFields[] }
): Promise<ImportConfirmResult> {
  const res = await fetch(`${API_BASE}/import/confirm`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      previewId,
      ...(opts?.parentId !== undefined ? { parentId: opts.parentId } : {}),
      ...(opts?.items !== undefined ? { items: opts.items } : {})
    })
  })
  if (!res.ok) {
    const body = (await res.json()) as ApiError
    throw new Error(body.error || `Failed to confirm import (${res.status})`)
  }
  return (await res.json()) as ImportConfirmResult
}
