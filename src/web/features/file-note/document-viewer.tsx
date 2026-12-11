import { createViewerController, DocViewer } from '@p10node/office-engine'
import '@p10node/office-engine/styles.css'
import officeWorkerUrl from '@p10node/office-engine/worker?url'
import pdfWorkerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url'
import { useEffect, useMemo, useRef } from 'react'
import { neutraliseHostileLinks } from './neutralise-hostile-links.js'
import type { ViewerDocType } from './preview-strategy.js'
import { viewerPdfAssetsUrl } from './viewer-config.js'

/**
 * Thin React shell over office-engine's `<DocViewer>` (ADR-038), view-only in
 * Phase 1. RTWiki owns its own action row (Download / Open externally / Upload
 * revision), so the engine runs `headless` with its File menu, Open and
 * Download controls disabled; `allowSave` stays true and a host controller is
 * passed so Phase 2 editing can save through `controller.save()` without
 * rewiring this seam. All engine-specific props stay inside this module.
 *
 * The bytes are passed straight in as a `Uint8Array` — no document fetch. The
 * engine worker is a same-origin Vite asset (no blob worker, which the CSP
 * would block), styles come from the packaged stylesheet
 * (`injectStyles={false}`), and PDF rendering uses host-provided pdf.js with
 * its worker and `/pdf-assets/` assets resolved same-origin. No network
 * egress is possible.
 */
export interface DocumentViewerProps {
  /** The attachment's stored bytes, fetched once by the workspace. */
  readonly bytes: Uint8Array
  /** Byte-detected format, narrowed to a type the viewer actually renders. */
  readonly docType: ViewerDocType
  /** Colour theme, following RTWiki's computed Mantine scheme. */
  readonly theme: 'light' | 'dark'
  /** Receives a fatal render error as a user-facing message. */
  readonly onError: (message: string) => void
}

function officeWorker(): Worker {
  return new Worker(officeWorkerUrl, { type: 'module' })
}

async function loadPdfJs(): Promise<unknown> {
  const pdfjs = await import('pdfjs-dist')
  pdfjs.GlobalWorkerOptions.workerSrc = pdfWorkerUrl
  return pdfjs
}

export function DocumentViewer({
  bytes,
  docType,
  theme,
  onError
}: DocumentViewerProps): JSX.Element {
  const hostRef = useRef<HTMLDivElement | null>(null)
  const controller = useMemo(() => createViewerController(), [])

  // Hostile-link neutralization for the React lifecycle: engine re-renders can
  // reintroduce document-supplied hrefs, so reapply on DOM mutations. The
  // engine's own filter allows tel:/sms:/ftp(s):/relative — RTWiki's stricter
  // http/https/mailto/# policy must be enforced here (ADR-038 decision 5).
  useEffect(() => {
    const container = hostRef.current
    if (!container) return
    let applying = false
    const observer = new MutationObserver(() => {
      if (applying) return
      applying = true
      try {
        neutraliseHostileLinks(container)
      } finally {
        applying = false
      }
    })
    observer.observe(container, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['href', 'xlink:href']
    })
    return () => observer.disconnect()
  }, [])

  const pdfAssetsUrl = viewerPdfAssetsUrl(docType)
  const pdfjs = useMemo(
    () => (pdfAssetsUrl === undefined ? undefined : { module: loadPdfJs, assets: pdfAssetsUrl }),
    [pdfAssetsUrl]
  )

  return (
    <div ref={hostRef} className="rtwiki-file-note-viewer" data-testid="file-note-viewer">
      <DocViewer
        src={bytes}
        name={`document.${docType}`}
        editable={false}
        allowEdit={false}
        allowSave={true}
        allowDownload={false}
        allowOpen={false}
        fileMenu={false}
        headless={true}
        captureSelectAll={false}
        injectStyles={false}
        theme={theme}
        worker={officeWorker}
        pdfjs={pdfjs}
        controller={controller}
        onError={(err) => onError(err.message)}
      />
    </div>
  )
}
