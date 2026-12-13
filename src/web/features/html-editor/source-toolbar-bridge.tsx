import { type ReactNode, useMemo, useRef } from 'react'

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
   * Anything this view owns that is not a formatting command.
   *
   * The JavaScript gate lives here: it is a view-level switch like the Markdown
   * page's Edit/Preview control, not a document command, and it belongs in the
   * row's trailing slot rather than in a strip of its own beside the editor.
   */
  trailing?: ReactNode
}

export function SourceToolbarBridge({
  trailing,
  ...actions
}: SourceToolbarBridgeProps): React.ReactElement {
  /*
   * The capabilities record is memoised on the source fields that change its
   * shape — `wordWrap`, `fontSize`, `fullscreen` and which optional actions
   * exist — not rebuilt on every render.
   *
   * This was built on every render, deliberately, because the shell reads
   * `state()` on every render rather than memoising it: a record frozen on
   * the first render would leave every pressed indicator stale. That concern
   * is about the *values* `state()` reads, not about the record's identity,
   * and the two are now separated:
   *
   * - The primitive fields are memo dependencies, so a change to any of them
   *   rebuilds the record with fresh values.
   * - Every callback delegates through `actionsRef`, which always holds the
   *   latest props, so a rebuilt record is never needed for a callback to be
   *   current — and a callback identity change alone (the parent passes
   *   inline lambdas) no longer churns the record per keystroke.
   * - `state()` still reads live editor state on every shell render:
   *   undo/redo depth comes from `getView()` (delegated, hence live) and the
   *   primitives above are current by construction.
   *
   * The presence booleans are dependencies because the command set's shape
   * depends on them: an action that appears later must add its command.
   */
  const actionsRef = useRef(actions)
  actionsRef.current = actions

  const hasOnFormat = actions.onFormat !== undefined
  const hasOnSaveNow = actions.onSaveNow !== undefined
  const hasOnToggleFullscreen = actions.onToggleFullscreen !== undefined
  const hasOnOpenFind = actions.onOpenFind !== undefined
  const hasOnOpenReplace = actions.onOpenReplace !== undefined
  const hasOnRefreshPreview = actions.onRefreshPreview !== undefined

  const { wordWrap, fontSize, fullscreen } = actions

  const capabilities = useMemo(() => {
    const latest = (): SourceEditingActions => actionsRef.current
    const delegated: SourceEditingActions = {
      getView: () => latest().getView(),
      onFormat: hasOnFormat ? () => latest().onFormat?.() : undefined,
      wordWrap,
      onToggleWordWrap: () => latest().onToggleWordWrap(),
      fontSize,
      onFontSizeChange: (size) => latest().onFontSizeChange(size),
      fullscreen,
      onToggleFullscreen: hasOnToggleFullscreen ? () => latest().onToggleFullscreen?.() : undefined,
      onSaveNow: hasOnSaveNow ? () => latest().onSaveNow?.() : undefined,
      onOpenFind: hasOnOpenFind ? () => latest().onOpenFind?.() : undefined,
      onOpenReplace: hasOnOpenReplace ? () => latest().onOpenReplace?.() : undefined,
      onRefreshPreview: hasOnRefreshPreview ? () => latest().onRefreshPreview?.() : undefined
    }
    return createSourceCapabilities(delegated)
  }, [
    wordWrap,
    fontSize,
    fullscreen,
    hasOnFormat,
    hasOnSaveNow,
    hasOnToggleFullscreen,
    hasOnOpenFind,
    hasOnOpenReplace,
    hasOnRefreshPreview
  ])

  return <DocumentToolbar capabilities={capabilities} testId="source-toolbar" trailing={trailing} />
}

/** Re-exported so a caller does not need the adapter's types for the props. */
export type { SourceEditingActions }
