import { Text } from '@mantine/core'
import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { memo, useSyncExternalStore } from 'react'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
import { formatFileNoteStatus } from '../../util/format-size.js'
import { caretPositionLabel, selectionCountLabel } from '../html-editor/use-codemirror.js'
import { StatusBar } from './status-bar.js'
import type { WorkspaceStatusStore } from './status-store.js'

export interface StatusBreadcrumbItem {
  id: string
  title: string
  pageType?: PageType
  icon?: NoteIcon | null
  color?: NoteColor | null
}

export interface WorkspaceStatusBarProps {
  store: WorkspaceStatusStore
  selectedPage: Page | null
  breadcrumb: StatusBreadcrumbItem[]
  onHome: () => void
  onOpenPage: (id: string) => void
  onRetry: () => void
}

/**
 * Isolated status-bar subscriber backed by `useSyncExternalStore`. High-frequency
 * editor updates (caret moves, selection counts, autosave state transitions)
 * re-render only this footer instead of `App`.
 */
export const WorkspaceStatusBar = memo(function WorkspaceStatusBar({
  store,
  selectedPage,
  breadcrumb,
  onHome,
  onOpenPage,
  onRetry
}: WorkspaceStatusBarProps): JSX.Element {
  const { saveState, saveError, editorStatus, fileNoteStatus } = useSyncExternalStore(
    store.subscribe,
    store.getSnapshot,
    store.getSnapshot
  )

  if (!selectedPage) {
    return (
      <StatusBar pageTypeLabel={UI_TEXT.appName} saveState="saved">
        <Text size="xs" c="dimmed" data-testid="status-ready">
          {UI_TEXT.ready}
        </Text>
      </StatusBar>
    )
  }

  return (
    <StatusBar
      pageTypeLabel={pageTypeLabel(selectedPage.pageType)}
      page={selectedPage}
      breadcrumb={breadcrumb}
      onHome={onHome}
      onOpenPage={onOpenPage}
      saveState={saveState}
      saveError={saveState === 'error' ? saveError : null}
      onRetry={onRetry}
    >
      {selectedPage.pageType === 'file' ? (
        fileNoteStatus ? (
          <Text size="xs" c="dimmed" data-testid="status-file-badge">
            {formatFileNoteStatus(fileNoteStatus)}
          </Text>
        ) : null
      ) : editorStatus ? (
        <>
          <Text size="xs" c="dimmed" data-testid="status-caret-position">
            {caretPositionLabel(editorStatus)}
          </Text>
          {editorStatus.selectedChars > 0 ? (
            <Text size="xs" c="dimmed" data-testid="status-selection-count">
              {selectionCountLabel(editorStatus.selectedChars)}
            </Text>
          ) : null}
          {editorStatus.formatError !== null ? (
            <Text size="xs" c="red" role="alert" data-testid="status-format-error">
              {UI_TEXT.ideFormatErrorLabel}
            </Text>
          ) : null}
        </>
      ) : null}
    </StatusBar>
  )
})
