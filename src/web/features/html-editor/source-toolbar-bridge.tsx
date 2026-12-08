import type { ReactNode } from 'react'

import { DocumentToolbar } from '../workspace/document-toolbar.js'
import { createSourceCapabilities, type SourceEditingActions } from './source-capabilities.js'

/**
 * The bridge from the source editor to the unified toolbar.
 *
 * ## Why this file exists
 *
 * The same reason `rich-toolbar-bridge.tsx` does. `createSourceCapabilities` is a
 * plain function, so it needs no hook of its own; but something has to hold the
 * editor actions, call it, and render the shared shell. That is this.
 *
 * ## Why the trigger is the shell's
 *
 * `source-toolbar.tsx` drew its own `ActionIcon`s, its own tooltips and its own
 * `role="toolbar"` inside the app toolbar row — two nested toolbars on one HTML
 * page, with two focus models and two divider systems. This component draws no
 * control at all: the shared shell owns every control, and the HTML page's own
 * JavaScript gate rides in the row's `trailing` slot, exactly where the Markdown
 * page puts its Edit/Preview control.
 */
export type SourceToolbarBridgeProps = SourceEditingActions & {
  /**
   * Trim the bar to the workspace controls (Refresh) plus `trailing`.
   *
   * The HTML page's toolbar is the owner-approved minimal one: Edit/Preview,
   * the JavaScript gate, Refresh. The IDE commands remain on the keymap, so
   * nothing is lost by not drawing buttons for them.
   */
  minimal?: boolean
  /**
   * Anything this view owns that is not a formatting command.
   *
   * The JavaScript gate lives here: it is a view-level switch like the Markdown
   * page's Edit/Preview control, not a document command, and it belongs in the
   * row's trailing slot rather than in a strip of its own beside the editor.
   */
  trailing?: ReactNode
}

export function SourceToolbarBridge({
  minimal,
  trailing,
  ...actions
}: SourceToolbarBridgeProps): React.ReactElement {
  /*
   * Built on every render, deliberately.
   *
   * The shell reads `state()` on every render rather than memoising it, because a
   * surface's `state()` is a reader over live editor state, not a value. A record
   * frozen on the first render would leave every pressed indicator stale — measured
   * on the Rich Note, where that bug survived because Markdown-only tests passed.
   *
   * So a fresh record per render is the same shape here, and `useMemo` would only
   * reintroduce the bug it looks like it prevents. The record is cheap: a dozen
   * closures over props the owner already holds.
   */
  const capabilities = createSourceCapabilities(actions, { minimal })

  return <DocumentToolbar capabilities={capabilities} testId="source-toolbar" trailing={trailing} />
}

/** Re-exported so a caller does not need the adapter's types for the props. */
export type { SourceEditingActions }
