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
 * The format-independent part of a `renderDocument` call, kept pure so the
 * offline/CSP decisions can be asserted without a DOM or a mocked module.
 * The component adds only the live container, abort signal and callbacks.
 */
export interface ViewerRenderTuning {
  readonly source: Uint8Array
  readonly type: ViewerDocType
  readonly pdf: {
    readonly workerFallbackCdn: false
    readonly assetsUrl: string
  }
  readonly theme: 'light' | 'dark'
}

/** Builds the exact tuning the viewer receives for one File Note render. */
export function viewerRenderTuning(
  bytes: Uint8Array,
  docType: ViewerDocType,
  theme: 'light' | 'dark'
): ViewerRenderTuning {
  return {
    source: bytes,
    type: docType,
    // Offline-first: never fall back to a CDN, and use the locally packaged
    // pdf.js assets for CMap/JPX/ICC support. No app-wide CSP change is needed.
    pdf: { workerFallbackCdn: false, assetsUrl: VIEWER_PDF_ASSETS_URL },
    theme
  }
}
