import { type RenderResult, renderDocument } from 'omni-doc-viewer'
import { useEffect, useRef } from 'react'
import { neutraliseHostileLinks } from './neutralise-hostile-links.js'
import type { ViewerDocType } from './preview-strategy.js'
import { viewerRenderTuning } from './viewer-config.js'

/**
 * Thin React shell over the core `renderDocument` from omni-doc-viewer.
 *
 * Deliberately NOT the package's `<DocViewer>`: RTWiki owns its own action row
 * (Download / Open externally / Upload revision) and its own UI text, and the
 * React shell would bring a second toolbar with its own labels and print/download
 * controls. The core renderer gives one handle whose `destroy()` tears down
 * listeners and engine resources on unmount or source change.
 *
 * The bytes are passed straight in as a `Uint8Array` — the Phase 0 proof
 * verified this path renders PDF and DOCX with no document fetch at all. The
 * PDF worker resolves same-origin from Vite's emitted asset and the CDN fallback
 * is explicitly off, so no network egress is possible.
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
  /** Receives a recoverable renderer warning for diagnostics. */
  readonly onWarning: (message: string) => void
}

export function DocumentViewer({
  bytes,
  docType,
  theme,
  onError,
  onWarning
}: DocumentViewerProps): JSX.Element {
  const hostRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    const container = hostRef.current
    if (!container) return

    const controller = new AbortController()
    let handle: RenderResult | null = null
    let cancelled = false

    void renderDocument({
      container,
      ...viewerRenderTuning(bytes, docType, theme),
      signal: controller.signal,
      onWarning: (warning) => {
        if (!cancelled) onWarning(warning.message)
      }
    })
      .then((result) => {
        if (cancelled) {
          result.destroy()
          return
        }
        // Third-party renderers may emit document-supplied hrefs (PDF link
        // annotations, DOCX external relationships, PPTX hyperlinks) without
        // scheme validation. Neutralise executable schemes before the content is
        // trusted in the host DOM; CSP is defence in depth, not the only layer.
        neutraliseHostileLinks(container)
        handle = result
      })
      .catch((err: unknown) => {
        if (cancelled || controller.signal.aborted) return
        onError(err instanceof Error ? err.message : 'The document could not be displayed.')
      })

    return () => {
      cancelled = true
      controller.abort()
      handle?.destroy()
      container.replaceChildren()
    }
  }, [bytes, docType, theme, onError, onWarning])

  return <div ref={hostRef} className="rtwiki-file-note-viewer" data-testid="file-note-viewer" />
}
