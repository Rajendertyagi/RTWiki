import { indentLess, indentMore, redo, redoDepth, undo, undoDepth } from '@codemirror/commands'
import { openSearchPanel } from '@codemirror/search'
import type { EditorView } from '@codemirror/view'

import {
  AVAILABLE,
  type Capability,
  type CapabilityState,
  type EditorCapabilities,
  unavailable
} from '../workspace/capabilities.js'

/**
 * The Code Note adapter to the shared capability model.
 *
 * This is deliberately an adapter, not a toolbar. The shell (`DocumentToolbar`)
 * owns the controls, their roving focus, their overflow and their disabled
 * treatment; this module only says which commands a Code Note has and whether
 * each can act right now. No second toolbar system is introduced.
 *
 * Only commands that make sense for a verbatim source editor are declared —
 * undo/redo, find/replace, indentation and word wrap. Block marks, colours and
 * inserts are absent because a Code Note stores source text, not rich content.
 */
export interface CodeNoteCapabilityOptions {
  /** The shared editor preference, read from `editor-preferences.ts`. */
  readonly wordWrap: boolean
  /** Flips the shared word-wrap preference (persisted for every editor). */
  readonly onToggleWordWrap: () => void
}

type LiveView = () => EditorView | null

export function createCodeNoteCapabilities(
  getView: LiveView,
  options: CodeNoteCapabilityOptions
): EditorCapabilities {
  const commands: Partial<Record<Capability, () => void>> = {}

  // Undo/redo are CodeMirror's own history, the same one the editor's keymap
  // uses. Reimplementing them would mean a second history that could disagree.
  commands['history.undo'] = () => {
    const view = getView()
    if (view) undo(view)
  }
  commands['history.redo'] = () => {
    const view = getView()
    if (view) redo(view)
  }

  // The search panel hosts both find and replace; CodeMirror exposes one
  // command that opens it, so both capabilities open the same panel rather
  // than pretending a separate replace surface exists.
  commands['ide.find'] = () => {
    const view = getView()
    if (view) openSearchPanel(view)
  }
  commands['ide.replace'] = () => {
    const view = getView()
    if (view) openSearchPanel(view)
  }

  // Indent/outdent act on the selected lines through CodeMirror's own commands,
  // which honour the editor's configured indent unit.
  commands['ide.indent'] = () => {
    const view = getView()
    if (view) indentMore({ state: view.state, dispatch: (tr) => view.dispatch(tr) })
  }
  commands['ide.outdent'] = () => {
    const view = getView()
    if (view) indentLess({ state: view.state, dispatch: (tr) => view.dispatch(tr) })
  }

  // Word wrap is a persisted user preference, not per-page state.
  commands['ide.wordWrap'] = () => options.onToggleWordWrap()

  const state = (): Partial<Record<Capability, CapabilityState>> => {
    const live: Partial<Record<Capability, CapabilityState>> = {
      'ide.wordWrap': { active: options.wordWrap }
    }
    const view = getView()
    if (!view) return live
    live['history.undo'] = {
      available: undoDepth(view.state) > 0 ? AVAILABLE : unavailable('nothing to undo')
    }
    live['history.redo'] = {
      available: redoDepth(view.state) > 0 ? AVAILABLE : unavailable('nothing to redo')
    }
    return live
  }

  return { commands, state }
}
