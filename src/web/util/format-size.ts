/**
 * The one human-readable byte-size formatter for the web UI.
 *
 * Binary units, because that is what the disk shows. `null` (size not yet
 * known) renders as an em dash rather than a fabricated number.
 */

const BYTES_PER_KB = 1024
const BYTES_PER_MB = BYTES_PER_KB * 1024
const BYTES_PER_GB = BYTES_PER_MB * 1024

export function formatSize(bytes: number | null): string {
  if (bytes === null) return '—'
  if (bytes < BYTES_PER_KB) return `${bytes} B`
  if (bytes < BYTES_PER_MB) return `${(bytes / BYTES_PER_KB).toFixed(1)} KB`
  if (bytes < BYTES_PER_GB) return `${(bytes / BYTES_PER_MB).toFixed(1)} MB`
  return `${(bytes / BYTES_PER_GB).toFixed(1)} GB`
}

/** The File Note status-bar badge text: `DOCX · 35.3 KB`, size omitted until known. */
export function formatFileNoteStatus(status: { format: string; sizeBytes: number | null }): string {
  return status.sizeBytes === null
    ? status.format
    : `${status.format} · ${formatSize(status.sizeBytes)}`
}
