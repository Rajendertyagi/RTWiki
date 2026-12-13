/**
 * The one place the viewer's local asset locations are defined. The React
 * viewer and the build-time asset copy read the same constants, so the URL the
 * browser requests cannot drift from the folder the build writes.
 */
import type { ViewerDocType } from './preview-strategy.js'

/** Same-origin base URL for pdf.js cmaps/, standard_fonts/, wasm/ and iccs/. */
export const VIEWER_PDF_ASSETS_URL = '/pdf-assets/'

/** Folder name under `build/web` that holds those assets. */
export const VIEWER_PDF_ASSETS_DIR = 'pdf-assets'

/**
 * The pdf.js asset base for one File Note render, or `undefined` for non-PDF
 * formats. Kept pure so the offline/CSP decision can be asserted without a DOM
 * or a mocked module; the component adds the live pdf.js loader and worker.
 * No CDN fallback exists anywhere in this wiring (ADR-038).
 */
export function viewerPdfAssetsUrl(docType: ViewerDocType): string | undefined {
  return docType === 'pdf' ? VIEWER_PDF_ASSETS_URL : undefined
}
