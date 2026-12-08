import {
  indentLess,
  indentMore,
  redo,
  redoDepth,
  toggleComment,
  undo,
  undoDepth
} from '@codemirror/commands'
import { foldAll, unfoldAll } from '@codemirror/language'
import type { EditorView } from '@codemirror/view'

import { UI_TEXT } from '../../config/index.js'
import {
  AVAILABLE,
  type Capability,
  type CapabilityState,
  type EditorCapabilities,
  unavailable
} from '../workspace/capabilities.js'

/**
 * The command adapter for the HTML/CSS/JavaScript source editors.
 *
 * ## What this replaces
 *
 * `source-toolbar.tsx` was a second toolbar: its own `role="toolbar"`, its own
 * `ActionIcon`s, its own `Tooltip`s, its own dividers, and no roving focus — every
 * one of its 17 controls was its own tab stop. It is the same defect
 * `rich-toolbar.tsx` had, in a feature nobody had migrated yet.
 *
 * This module keeps the seventeen *commands* and drops every pixel of chrome. The
 * row, the dividers, the tooltips, the one-tab-stop focus model and the overflow
 * all belong to `DocumentToolbar`.
 *
 * ## The seventeen, and where each one went
 *
 * Two are reused from the existing model rather than redeclared, because they are
 * genuinely the same actions on every surface: `history.undo` and `history.redo`.
 *
 * The rest become `ide.*` capabilities, because a source editor has no blocks, no
 * inline marks and no colours — reusing a document capability here would have been
 * a lie about what the control does. That includes indent and outdent: the Rich
 * Note's `indent.increase` is BlockNote's `nestBlock`, which is a different action
 * from CodeMirror's `indentMore`. Declaring them separately is what stops the
 * control from appearing twice in the model, which the model invariant test catches.
 *
 * ## Availability
 *
 * Undo and redo read CodeMirror's own `undoDepth`/`redoDepth`, so a greyed undo
 * means "nothing to undo" rather than "a broken button". Font size reports its own
 * bounds the way the old bar did, with native `disabled` plus a reason.
 */

/** What a source-editor workspace can do. Every CodeMirror surface (HTML, Code Note, Render Note) answers through this one adapter, so their toolbars cannot drift apart again. Surface-specific actions are optional and declared only when provided. */
export interface SourceEditingActions {
  /** The live CodeMirror view, or null before the editor mounts. */
  getView: () => EditorView | null
  /** Runs the lazily loaded Prettier build over the document. */
  onFormat?: () => void
  wordWrap: boolean
  onToggleWordWrap: () => void
  fontSize: number
  onFontSizeChange: (size: number) => void
  fullscreen?: boolean
  onToggleFullscreen?: () => void
  onSaveNow?: () => void
  /** Opens the floating find dialog. */
  onOpenFind?: () => void
  /** Opens the floating find/replace dialog. */
  onOpenReplace?: () => void
  /** Rebuilds the rendered preview from the current draft (HTML page only). */
  onRefreshPreview?: () => void
}

/** The font-size bounds and step, the old bar's own figures. */
const FONT_MIN = 10
const FONT_MAX = 24
const FONT_STEP = 1
/** The size "reset font size" returns to. */
const FONT_DEFAULT = 14

/**
 * Builds the capability record for one view of the HTML page.
 *
 * A plain function rather than a hook, because unlike the Rich Note there is no
 * reactive editor state to subscribe to: every one of these values is already held
 * by the owner as React state, and the toolbar re-renders because the owner does.
 * Inventing a subscription here would be a second source of truth.
 */
export function createSourceCapabilities(actions: SourceEditingActions): EditorCapabilities {
  /** Runs a CodeMirror command against the live view, if there is one. */
  const withView = (action: (view: EditorView) => void) => (): void => {
    const view = actions.getView()
    if (view) action(view)
  }

  /*
   * The command set, identical on every source-editor surface. A capability
   * is declared only when the surface provides its action: Refresh is the
   * HTML page's alone, Format only where a formatter is wired, Fullscreen
   * only where the surface implements the overlay. Everything else — history,
   * find/replace, comment, indent/outdent, fold, wrap, font size — is what a
   * CodeMirror editor is, so it is declared here once rather than per surface.
   */
  const commands: Partial<Record<Capability, () => void>> = {
    'history.undo': withView((view) => undo(view)),
    'history.redo': withView((view) => redo(view)),
    'ide.comment': withView((view) => toggleComment(view)),
    'ide.indent': withView((view) => indentMore(view)),
    'ide.outdent': withView((view) => indentLess(view)),
    'ide.foldAll': withView((view) => foldAll(view)),
    'ide.unfoldAll': withView((view) => unfoldAll(view)),
    'ide.wordWrap': actions.onToggleWordWrap,
    'ide.fontSmaller': (): void =>
      actions.onFontSizeChange(Math.max(FONT_MIN, actions.fontSize - FONT_STEP)),
    'ide.fontReset': (): void => actions.onFontSizeChange(FONT_DEFAULT),
    'ide.fontLarger': (): void =>
      actions.onFontSizeChange(Math.min(FONT_MAX, actions.fontSize + FONT_STEP))
  }
  if (actions.onRefreshPreview) commands['html.refreshPreview'] = actions.onRefreshPreview
  if (actions.onOpenFind) commands['ide.find'] = actions.onOpenFind
  if (actions.onOpenReplace) commands['ide.replace'] = actions.onOpenReplace
  if (actions.onFormat) commands['ide.format'] = actions.onFormat
  if (actions.onSaveNow) commands['ide.saveNow'] = actions.onSaveNow
  if (actions.onToggleFullscreen) commands['ide.fullscreen'] = actions.onToggleFullscreen

  /**
   * Live state: the dynamic editor states, declared where the commands exist.
   */
  const state = (): Partial<Record<Capability, CapabilityState>> => {
    const live: Partial<Record<Capability, CapabilityState>> = {}

    const view = actions.getView()

    if (view) {
      live['history.undo'] = {
        available: undoDepth(view.state) > 0 ? AVAILABLE : unavailable('nothing to undo')
      }
      live['history.redo'] = {
        available: redoDepth(view.state) > 0 ? AVAILABLE : unavailable('nothing to redo')
      }
    } else {
      // Before the editor mounts there is nothing to act on. Said rather than left
      // silent, so the control explains itself instead of looking merely inactive.
      live['history.undo'] = { available: unavailable('the editor is still loading') }
      live['history.redo'] = { available: unavailable('the editor is still loading') }
    }

    live['ide.fontSmaller'] = {
      available:
        actions.fontSize <= FONT_MIN
          ? unavailable(`already at the smallest size (${FONT_MIN})`)
          : AVAILABLE
    }
    live['ide.fontLarger'] = {
      available:
        actions.fontSize >= FONT_MAX
          ? unavailable(`already at the largest size (${FONT_MAX})`)
          : AVAILABLE
    }

    live['ide.wordWrap'] = { active: actions.wordWrap }

    if (actions.onToggleFullscreen) {
      live['ide.fullscreen'] = {
        active: actions.fullscreen ?? false,
        // The name of the action, not the state, which is what a toggle button's
        // accessible name should say. The old bar swapped between these two strings
        // and the model could not, hence `CapabilityState.label`.
        label: actions.fullscreen
          ? UI_TEXT.workspaceExitFullscreenLabel
          : UI_TEXT.workspaceFullscreenLabel
      }
    }

    return live
  }

  return { commands, state }
}
