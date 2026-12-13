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
import {
  forwardRef,
  type RefObject,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef
} from 'react'
import { fileNoteEngineTheme } from './file-note-engine-theme.js'
import { neutraliseHostileLinks } from './neutralise-hostile-links.js'
import type { ViewerDocType } from './preview-strategy.js'
import { viewerPdfAssetsUrl } from './viewer-config.js'

/**
 * Thin React shell over office-engine's `<DocViewer>` (ADR-038, ADR-045).
 * The engine's own formatting toolbar (`de-ebar`) IS the page toolbar for
 * File Notes, so the engine runs `headless` only to suppress its
 * top bar/File menu/Open/Download chrome — the formatting toolbar stays.
 * RTWiki owns the file actions in the shared toolbar row (Save, ••• menu;
 * ADR-052); engine props stay in this module — the workspace talks to the
 * viewer only through {@link DocumentViewerHandle} and the state/save
 * callbacks.
 *
 * ADR-053 relocation: the engine mounts its full formatting bar into a
 * `.de-ebar-host` div it owns inside `<DocViewer>` (per-kind toolbars portal
 * into it; no public prop renders the bar externally — the exported
 * `FormatBar` is a ~13-control subset). This shell moves that host node into
 * the workspace's shared-row slot (`ebarSlotRef`, published in the toolbar
 * node above the title row), so the row order is tabs → toolbar (ebar +
 * Save + •••) → title → document → info strip and the viewer is flush
 * document-only. The move is DOM-only: the host node keeps its React portal
 * children wherever it sits. Two guards keep React's deletion of the
 * engine-owned node safe — React removes a deleted host via
 * `originalParent.removeChild(host)`, which throws (and crashes the root)
 * if the node sits in the slot at deletion time:
 *  - a layout effect keyed on the format-driving props (`bytes`, `docType`,
 *    `editable`, `name`) moves the host back to its engine parent after the
 *    props-change commit, while the engine still shows the old client; the
 *    engine's later client-null commit then deletes it from home. The moved
 *    node's identity is remembered (`retiredHostRef`) so the relocation
 *    observer does not immediately move it back.
 *  - this component's layout-effect cleanup moves the host back on unmount;
 *    a parent's layout cleanups run before its children's DOM removal.
 * The slot itself is inert during a save flight (workspace-owned, ADR-053),
 * and the hostile-link observer below is extended to the slot subtree
 * because the relocated bar sits outside this viewer's container.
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
 * displaces the fixed-height shared toolbar row above the title). Both sit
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
  /**
   * Shared-row slot element (workspace-owned, ADR-053) the engine's
   * `.de-ebar-host` node is relocated into. Absent: the bar stays in the
   * viewer (standalone use).
   */
  readonly ebarSlotRef?: RefObject<HTMLDivElement | null>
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
    {
      bytes,
      docType,
      theme,
      name,
      editable,
      inputBlocked,
      ebarSlotRef,
      onError,
      onSave,
      onStateChange
    },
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

    // ADR-053 ebar relocation (see header): move the engine-owned
    // `.de-ebar-host` node into the workspace's shared-row slot, with
    // move-back guards so React can delete the node from its home parent.
    const slotRefProp = useRef(ebarSlotRef)
    slotRefProp.current = ebarSlotRef
    const movedHostRef = useRef<{
      host: HTMLElement
      parent: Node
      nextSibling: ChildNode | null
    } | null>(null)
    const retiredHostRef = useRef<HTMLElement | null>(null)
    const slotObserverRef = useRef<MutationObserver | null>(null)

    const moveHostToSlot = useCallback(() => {
      const container = hostRef.current
      const slot = slotRefProp.current?.current
      if (!container || !slot) return
      const host = container.querySelector<HTMLElement>('.de-ebar-host')
      if (!host || host === retiredHostRef.current) return
      if (host.parentElement === slot) return
      const parent = host.parentNode
      if (!parent) return
      movedHostRef.current = { host, parent, nextSibling: host.nextSibling }
      slot.appendChild(host)
      neutraliseHostileLinks(slot)
    }, [])

    const moveHostBack = useCallback(() => {
      const moved = movedHostRef.current
      if (!moved) return
      movedHostRef.current = null
      const { host, parent, nextSibling } = moved
      if (host.parentNode === parent) return
      // Retire this node identity: the relocation observer must not move it
      // straight back to the slot before the engine deletes it from home.
      retiredHostRef.current = host
      if (nextSibling && nextSibling.parentNode === parent) {
        parent.insertBefore(host, nextSibling)
      } else {
        parent.appendChild(host)
      }
    }, [])

    // After every commit: relocate a host that appeared in this commit (the
    // engine's client arriving is internal state, so this component may not
    // re-render) and attach the hostile-link observer to the slot once the
    // workspace has published it.
    useLayoutEffect(() => {
      moveHostToSlot()
      const slot = slotRefProp.current?.current
      if (slot && !slotObserverRef.current) {
        neutraliseHostileLinks(slot)
        const observer = new MutationObserver(() => neutraliseHostileLinks(slot))
        observer.observe(slot, {
          subtree: true,
          childList: true,
          attributes: true,
          attributeFilter: ['href', 'xlink:href']
        })
        slotObserverRef.current = observer
      }
    })

    // Format-driving props changed (or unmount): return the host home while
    // the engine still shows the old client, so its later deletion commit
    // removes the node from the parent React expects. Declared after the
    // relocation effect above so a props-change commit moves back last.
    // biome-ignore lint/correctness/useExhaustiveDependencies: the props are triggers, not values read in the body — the move-back must run when the format-driving props change, before the engine's later deletion commit
    useLayoutEffect(() => {
      moveHostBack()
      return () => moveHostBack()
    }, [bytes, docType, editable, name, moveHostBack])

    useEffect(() => () => slotObserverRef.current?.disconnect(), [])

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
          // ADR-053: a retired host deleted from its home clears the guard;
          // a newly appearing host relocates into the shared-row slot. The
          // move itself mutates this container, hence the `applying` guard.
          if (retiredHostRef.current && !retiredHostRef.current.isConnected) {
            retiredHostRef.current = null
          }
          moveHostToSlot()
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
    }, [moveHostToSlot])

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
