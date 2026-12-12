import {
  createViewerController,
  DocViewer,
  SheetTabs,
  useThemeRoot,
  useViewerState,
  ZoomBar
} from '@p10node/office-engine'
import '@p10node/office-engine/styles.css'
import officeWorkerUrl from '@p10node/office-engine/worker?url'
import pdfWorkerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url'
import { forwardRef, useCallback, useEffect, useImperativeHandle, useMemo, useRef } from 'react'
import { fileNoteEngineTheme } from './file-note-engine-theme.js'
import { neutraliseHostileLinks } from './neutralise-hostile-links.js'
import type { ViewerDocType } from './preview-strategy.js'
import { viewerPdfAssetsUrl } from './viewer-config.js'

/**
 * Thin React shell over office-engine's `<DocViewer>` (ADR-038, ADR-045).
 * The engine's own in-viewer formatting toolbar (`de-ebar`) IS the page
 * toolbar for File Notes, so the engine runs `headless` only to suppress its
 * top bar/File menu/Open/Download chrome — the formatting toolbar stays.
 * RTWiki owns the file action strip above the viewer (Save, ••• menu); all
 * engine-specific props stay inside this module — the workspace talks to the
 * viewer only through {@link DocumentViewerHandle} and the state/save
 * callbacks.
 *
 * Office documents are always editable (Track H): `editable` is the initial
 * edit state, so DOCX/XLSX/PPTX open in edit mode with no toggle, and after
 * a save-back reload the saved bytes reopen editable. `allowEdit={false}`
 * hides the engine's own edit-mode switch; there is no View/Edit toggle.
 *
 * `allowSave` deliberately stays `{editable}`: in the engine chunk
 * (`DocViewer-W8quoN2r.js`) the internal save `wt` no-ops unless
 * `St = allowSave && (onSave || allowDownload) && !isPdf`, and
 * `controller.save()` reaches `wt` via `attachViewer({ save: () => Y.current.save() })`
 * with `U = () => wt()` — so `allowSave={false}` would break programmatic
 * saving, which the workspace owns entirely (controller.save() + its
 * capture-phase Ctrl+S). No engine Save affordance can render instead: the
 * Save button (`P && St && … onClick: () => void It()`) lives in the `de-bar`
 * top bar, rendered only when `toolbar ?? !headless` — we pass `headless`
 * with no `toolbar`, so the bar is suppressed; the File-menu Save item is
 * gated by the same `canSave: St` and `fileMenu` is off here; the engine's
 * own Ctrl+S shortcuts are pre-empted by the workspace capture handler.
 *
 * While a save is in flight the host container is `inert` with
 * `pointer-events: none` and `aria-busy`: the engine does not block editing
 * while saving, so keystrokes typed during the flight would be accepted and
 * then lost when the saved bytes reload. The overlay makes them simply not
 * land (ADR-045).
 *
 * Headless chrome the engine suppresses with `headless` is restored here as
 * host controls driven by the same controller (the engine's `chrome.tsx`
 * controls for a headless viewer): `<SheetTabs>` as a full-width strip below
 * the document area (the built-in workbook tabs sit at the bottom of the
 * sheet view; the control renders nothing for non-workbooks) and
 * `<ZoomBar>` floating at the bottom-right of the document area (where the
 * built-in zoom pill sits; the control renders nothing for spreadsheets,
 * which have no zoom state, so the two never show together and neither
 * displaces the fixed-height host action strip above the viewer). Both sit
 * inside the inert host container, so they are blocked during a save flight
 * like the document itself. They render outside `<DocViewer>`'s own
 * `.de-root`, so each is wrapped in a `useThemeRoot(..., { host: true })`
 * root carrying the same RTWiki-mapped engine theme tokens the viewer root
 * carries; the engine controller remains the only state — no RTWiki-side
 * sheet or zoom state is duplicated.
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
  /** Display name handed to the engine (format detection + save name). */
  readonly name: string
  /**
   * Whether this format opens editable (DOCX/XLSX/PPTX only, ADR-038/045).
   * PDF, CSV and every other format stay strictly view-only: no editing, no
   * save. Passed to the engine as its initial edit state.
   */
  readonly editable: boolean
  /**
   * True while a host save (or revision upload) is in flight: the container
   * goes inert so no keystroke or click can reach the engine until the save
   * settles (ADR-045 during-flight window).
   */
  readonly inputBlocked?: boolean
  /** Receives a fatal render error as a user-facing message. */
  readonly onError: (message: string) => void
  /**
   * Receives the engine-saved file. Rejecting the returned promise keeps the
   * engine dirty, so a failed save (e.g. 409) never loses the user's edits.
   */
  readonly onSave: (blob: Blob, name: string) => void | Promise<void>
  /** Reports dirty/editing/saving transitions to the workspace. */
  readonly onStateChange: (state: {
    readonly dirty: boolean
    readonly editing: boolean
    readonly saving: boolean
  }) => void
}

/** Host commands the workspace drives through the viewer seam. */
export interface DocumentViewerHandle {
  /** Builds the edited file and hands it to `onSave` (the host Save path). */
  save: () => Promise<void>
}

function officeWorker(): Worker {
  return new Worker(officeWorkerUrl, { type: 'module' })
}

async function loadPdfJs(): Promise<unknown> {
  const pdfjs = await import('pdfjs-dist')
  pdfjs.GlobalWorkerOptions.workerSrc = pdfWorkerUrl
  return pdfjs
}

export const DocumentViewer = forwardRef<DocumentViewerHandle, DocumentViewerProps>(
  function DocumentViewer(
    { bytes, docType, theme, name, editable, inputBlocked, onError, onSave, onStateChange },
    ref
  ) {
    const hostRef = useRef<HTMLDivElement | null>(null)
    const controller = useMemo(() => createViewerController(), [])
    const engineTheme = useMemo(() => fileNoteEngineTheme(theme), [theme])
    const viewerState = useViewerState(controller)
    // Theme root for the host chrome controls below: same tokens as the
    // viewer's own root, sized by content (`host`) rather than by the viewer.
    const { className: chromeRootClassName, style: chromeRootStyle } = useThemeRoot(
      engineTheme,
      undefined,
      { host: true }
    )

    useImperativeHandle(
      ref,
      () => ({
        save: () => controller.save()
      }),
      [controller]
    )

    // Report state transitions without letting callback identity retrigger.
    const stateRef = useRef(onStateChange)
    stateRef.current = onStateChange
    const { dirty, editing, saving } = viewerState
    useEffect(() => {
      stateRef.current({ dirty, editing, saving })
    }, [dirty, editing, saving])

    // Hostile-link neutralization for the React lifecycle: engine re-renders can
    // reintroduce document-supplied hrefs, so reapply on DOM mutations. The
    // engine's own filter allows tel:/sms:/ftp(s):/relative — RTWiki's stricter
    // http/https/mailto/# policy must be enforced here (ADR-038 decision 5).
    useEffect(() => {
      const container = hostRef.current
      if (!container) return
      // Close the initial-render window: content mounted before this effect
      // ran is neutralized now, then the observer covers later re-renders.
      neutraliseHostileLinks(container)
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

    const handleEngineError = useCallback((err: Error) => onError(err.message), [onError])

    const pdfAssetsUrl = viewerPdfAssetsUrl(docType)
    const pdfjs = useMemo(
      () => (pdfAssetsUrl === undefined ? undefined : { module: loadPdfJs, assets: pdfAssetsUrl }),
      [pdfAssetsUrl]
    )

    return (
      <div
        ref={hostRef}
        className="rtwiki-file-note-viewer"
        data-testid="file-note-viewer"
        inert={inputBlocked === true}
        aria-busy={inputBlocked === true || undefined}
      >
        <div className="rtwiki-file-note-viewer-main">
          <DocViewer
            src={bytes}
            name={name}
            editable={editable}
            allowEdit={false}
            allowSave={editable}
            allowDownload={false}
            allowOpen={false}
            fileMenu={false}
            headless={true}
            captureSelectAll={false}
            injectStyles={false}
            theme={engineTheme}
            worker={officeWorker}
            pdfjs={pdfjs}
            controller={controller}
            onSave={onSave}
            onError={handleEngineError}
          />
          <div
            className={`${chromeRootClassName} rtwiki-file-note-zoom`}
            style={chromeRootStyle}
            data-testid="file-note-zoom"
          >
            <ZoomBar controller={controller} />
          </div>
        </div>
        <div
          className={`${chromeRootClassName} rtwiki-file-note-sheet-tabs`}
          style={chromeRootStyle}
          data-testid="file-note-sheet-tabs"
        >
          <SheetTabs controller={controller} />
        </div>
      </div>
    )
  }
)
