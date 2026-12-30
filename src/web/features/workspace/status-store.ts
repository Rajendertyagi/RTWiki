import type { FileNoteStatus } from '../file-note/file-note-workspace.js'
import type { EditorStatus } from '../html-editor/use-codemirror.js'
import type { StatusSaveState } from './save-state.js'

/** High-frequency workspace status snapshot consumed by `StatusBar` via `useSyncExternalStore`. */
export interface WorkspaceStatusSnapshot {
  readonly saveState: StatusSaveState
  readonly saveError: string | null
  readonly editorStatus: EditorStatus | null
  readonly fileNoteStatus: FileNoteStatus | null
}

export interface WorkspaceStatusStore {
  subscribe: (listener: () => void) => () => void
  getSnapshot: () => WorkspaceStatusSnapshot
  setSaveState: (saveState: StatusSaveState, saveError?: string | null) => void
  setEditorStatus: (status: EditorStatus | null) => void
  setFileNoteStatus: (status: FileNoteStatus | null) => void
  clearEditorStatus: () => void
}

const INITIAL_SNAPSHOT: WorkspaceStatusSnapshot = {
  saveState: 'saved',
  saveError: null,
  editorStatus: null,
  fileNoteStatus: null
}

/**
 * Minimal external store for `StatusBar` so caret moves, selection changes, and
 * autosave transitions re-render only the footer instead of the entire `App` tree.
 */
export function createWorkspaceStatusStore(): WorkspaceStatusStore {
  let snapshot: WorkspaceStatusSnapshot = INITIAL_SNAPSHOT
  const listeners = new Set<() => void>()

  const update = (next: WorkspaceStatusSnapshot): void => {
    snapshot = next
    for (const listener of listeners) listener()
  }

  return {
    subscribe: (listener) => {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    getSnapshot: () => snapshot,
    setSaveState: (saveState, saveError = null) => {
      if (snapshot.saveState === saveState && snapshot.saveError === saveError) return
      update({ ...snapshot, saveState, saveError })
    },
    setEditorStatus: (editorStatus) => {
      const prev = snapshot.editorStatus
      if (
        prev === editorStatus ||
        (prev !== null &&
          editorStatus !== null &&
          prev.line === editorStatus.line &&
          prev.column === editorStatus.column &&
          prev.selectedChars === editorStatus.selectedChars &&
          prev.formatError === editorStatus.formatError)
      ) {
        return
      }
      update({ ...snapshot, editorStatus })
    },
    setFileNoteStatus: (fileNoteStatus) => {
      if (snapshot.fileNoteStatus === fileNoteStatus) return
      update({ ...snapshot, fileNoteStatus })
    },
    clearEditorStatus: () => {
      if (snapshot.editorStatus === null && snapshot.fileNoteStatus === null) return
      update({ ...snapshot, editorStatus: null, fileNoteStatus: null })
    }
  }
}
