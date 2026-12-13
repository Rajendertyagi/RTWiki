import { ActionIcon, Alert, Button, Group, Modal, Text, Tooltip } from '@mantine/core'
import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { IconArrowLeft, IconArrowsMaximize } from '@tabler/icons-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { LAYOUT, UI_TEXT } from '../../config/index.js'
import { useMediaQueryBelow } from '../../hooks/use-media-query.js'
import type { EditorStatus } from '../html-editor/use-codemirror.js'
import { PageWorkspace } from '../pages/page-workspace.js'
import classes from './quick-edit-dialog.module.css'
import type { StatusSaveState } from './save-state.js'

/**
 * Viewport width at or below which the dialog fills the screen, matching the
 * New Page dialog's narrow-window treatment.
 */
const FULL_SCREEN_BREAKPOINT_PX = 768

/**
 * Quick Edit: the full page workspace in a modal, Trilium-style.
 *
 * It hosts the SAME `PageWorkspace` every tab uses, so there is no second
 * editor and no second toolbar system. The isolation rules are the whole
 * design (see docs/PLAN... and the audit record):
 *
 * - The dialog owns its own flush ref, save state and format-error capture.
 *   It never calls App's global setters (`flushRef`, `setPageSaveState`,
 *   `setEditorStatus`). Wiring the dialog to App's global flush ref would
 *   clobber the main workspace's registration and null it on close.
 * - The main workspace stays mounted behind the modal; the global status bar
 *   therefore keeps describing the main tab, which is truthful.
 * - Duplicate/delete are no-arg wrappers bound to the dialog's page: flush the
 *   dialog editor first, then call App's by-id handlers.
 * - Internal-link navigation pushes onto a stack inside the dialog instead of
 *   switching the main tab; the back button pops it.
 */
export interface QuickEditDialogProps {
  /**
   * The initial navigation stack (page ids), bottom first. A tree entry is
   * `[pageId]`; a Ctrl+click on a link is `[sourcePageId, targetPageId]` so
   * Back returns to where the reader came from.
   */
  initialStack: readonly string[]
  pages: Page[]
  linkablePages: Array<{ id: string; title: string; pageType: PageType; content: string }>
  onClose: () => void
  onSaveContent: (id: string, content: string) => Promise<boolean>
  onPageReplaced: (page: Page) => void
  onRenamePage: (id: string, title: string) => Promise<boolean>
  onSaveIdentity: (id: string, icon: NoteIcon | null, color: NoteColor | null) => Promise<boolean>
  /** Opens the delete confirmation for a page (by id). */
  onDeleteRequest: (id: string) => void
  /** Duplicates a page (by id) without touching the main workspace's selection. */
  onDuplicate: (id: string) => void
  /** Re-reads the page list after a history restore. */
  refreshPages: () => void
  /** Creates a page through the controller so the tree refreshes. */
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
  /** The page currently open in the main tab, for same-page reconciliation. */
  mainPageId: string | null
  /**
   * Called on a successful exit when the popup showed the main tab's page, so
   * App remounts the main editor from saved content instead of keeping a
   * stale draft. App bumps its workspace epoch.
   */
  onMainPageChanged: () => void
  /**
   * Navigates the main tab to `id` (await, success-gated). App implements this
   * as `handleSelectPage`; it never clears the popup's stack itself.
   */
  onOpenInTab: (id: string) => Promise<boolean>
}

export function QuickEditDialog({
  initialStack,
  pages,
  linkablePages,
  onClose,
  onSaveContent,
  onPageReplaced,
  onRenamePage,
  onSaveIdentity,
  onDeleteRequest,
  onDuplicate,
  refreshPages,
  onCreatePage,
  mainPageId,
  onMainPageChanged,
  onOpenInTab
}: QuickEditDialogProps): JSX.Element | null {
  // The navigation stack: every internal link followed inside the popup
  // pushes here, so Back returns to the previous note without touching tabs.
  const [stack, setStack] = useState<string[]>([...initialStack])
  const currentId = stack[stack.length - 1]
  // Derived live from the page list, never a snapshot: a rename or save from
  // either surface stays visible here.
  const currentPage = pages.find((candidate) => candidate.id === currentId) ?? null

  // Dialog-local state. None of this lifts to App (isolation rule above).
  const [saveState, setSaveState] = useState<StatusSaveState>('saved')
  const [saveError, setSaveError] = useState<string | null>(null)
  const [formatError, setFormatError] = useState<string | null>(null)
  const [maximizeError, setMaximizeError] = useState<string | null>(null)
  const flushRef = useRef<(() => Promise<boolean | 'cancelled'>) | null>(null)
  const isNarrow = useMediaQueryBelow(FULL_SCREEN_BREAKPOINT_PX)

  // Once the popup has shown the page the main tab holds, that page's main
  // draft may be stale relative to what the popup saved. Sticky: navigating
  // away in the popup does not undo the fact.
  const touchedMainRef = useRef(false)
  useEffect(() => {
    if (mainPageId !== null && stack.includes(mainPageId)) touchedMainRef.current = true
  }, [stack, mainPageId])

  const reconcile = useCallback((): void => {
    if (touchedMainRef.current) onMainPageChanged()
  }, [onMainPageChanged])

  // If the page shown here disappears (deleted while open, including through
  // the delete confirmation this dialog can open), close the dialog. Runs
  // after the page list updates; harmless while closing normally.
  useEffect(() => {
    if (!currentPage) onClose()
  }, [currentPage, onClose])

  /** Flushes the dialog editor; false keeps the dialog open with the error. */
  const flush = useCallback(async (): Promise<boolean> => {
    if (!flushRef.current) return true
    const ok = await flushRef.current()
    if (ok === 'cancelled') return false
    if (ok) {
      setSaveError(null)
    } else {
      // The header must not keep claiming "Saved" beside a red alert.
      setSaveState('error')
      setSaveError(UI_TEXT.unsavedChangesWarning)
    }
    return ok
  }, [])

  const close = useCallback((): void => {
    void flush().then((ok) => {
      if (!ok) return
      reconcile()
      onClose()
    })
  }, [flush, reconcile, onClose])

  // Navigating the stack unmounts the current workspace (PageWorkspace is
  // keyed by page), so pending edits must flush first or a quick edit could
  // be lost. A failed flush keeps the current page and shows the error.
  // One navigation at a time: two rapid actions across an async flush could
  // otherwise pop past the bottom of the stack.
  const navigatingRef = useRef(false)
  const navigate = useCallback(
    (apply: () => void): void => {
      if (navigatingRef.current) return
      navigatingRef.current = true
      void flush()
        .then((ok) => {
          if (ok) apply()
        })
        .finally(() => {
          navigatingRef.current = false
        })
    },
    [flush]
  )

  const goBack = useCallback((): void => {
    if (stack.length > 1) {
      navigate(() => setStack((previous) => previous.slice(0, -1)))
    } else {
      close()
    }
  }, [stack.length, close, navigate])

  const openLinked = useCallback(
    (id: string): void => {
      navigate(() => {
        setStack((previous) => {
          if (previous[previous.length - 1] === id) return previous
          return [...previous, id]
        })
      })
    },
    [navigate]
  )

  // No-arg wrappers bound to the dialog's page: flush first, then App's by-id
  // handlers. EditorHeader calls these without arguments.
  const handleDelete = useCallback((): void => {
    void flush().then((ok) => {
      if (ok) onDeleteRequest(currentId)
    })
  }, [flush, onDeleteRequest, currentId])

  const handleDuplicate = useCallback((): void => {
    void flush().then((ok) => {
      if (ok) onDuplicate(currentId)
    })
  }, [flush, onDuplicate, currentId])

  /*
   * Maximize: flush the popup, then hand the page to the main tab.
   *
   * The dialog owns this exit completely: App's `onOpenInTab` only navigates
   * and reports success. Same-page maximize is refused (navigating would
   * leave the main tab's stale draft over the popup's save); the reconcile on
   * close handles that page instead.
   */
  const handleMaximize = useCallback((): void => {
    setMaximizeError(null)
    void flush().then(async (ok) => {
      if (!ok) return
      if (currentId === mainPageId) {
        setMaximizeError(UI_TEXT.quickEditAlreadyOpenMessage)
        return
      }
      const navigated = await onOpenInTab(currentId)
      if (!navigated) {
        setMaximizeError(UI_TEXT.unsavedChangesWarning)
        return
      }
      reconcile()
      onClose()
    })
  }, [flush, currentId, mainPageId, onOpenInTab, reconcile, onClose])

  const handleSaveStateChange = useCallback(
    (state: { isDirty: boolean; saveState: StatusSaveState; error?: string | null }): void => {
      setSaveState(state.saveState)
      if (state.error) setSaveError(state.error)
    },
    []
  )

  // Format errors only; caret stats belong to the main status bar.
  const handleEditorStatusChange = useCallback((status: EditorStatus): void => {
    setFormatError(status.formatError)
  }, [])

  const handleFlushRef = useCallback((fn: (() => Promise<boolean | 'cancelled'>) | null): void => {
    flushRef.current = fn
  }, [])

  if (!currentPage) return null

  const saveLabel =
    saveState === 'saving'
      ? UI_TEXT.saveStatusSaving
      : saveState === 'error'
        ? UI_TEXT.saveStatusError
        : saveState === 'pending'
          ? UI_TEXT.saveStatusPending
          : UI_TEXT.saveStatusSaved

  return (
    <Modal
      opened
      onClose={close}
      centered
      size={LAYOUT.quickEditWidth}
      fullScreen={isNarrow}
      closeOnClickOutside={false}
      title={
        <Group gap="xs" wrap="nowrap">
          {stack.length > 1 ? (
            <Button
              size="compact-xs"
              variant="subtle"
              leftSection={<IconArrowLeft size={12} />}
              onClick={goBack}
              data-testid="quick-edit-back"
            >
              {UI_TEXT.backLabel}
            </Button>
          ) : null}
          <Text size="sm" fw={600} truncate>
            {currentPage.title || UI_TEXT.untitledPage}
          </Text>
          <Text size="xs" c="dimmed" data-testid="quick-edit-save-state">
            {saveLabel}
          </Text>
          <Tooltip label={UI_TEXT.quickEditOpenInTabLabel}>
            <ActionIcon
              variant="subtle"
              aria-label={UI_TEXT.quickEditOpenInTabLabel}
              onClick={handleMaximize}
              data-testid="quick-edit-maximize"
            >
              <IconArrowsMaximize size={14} />
            </ActionIcon>
          </Tooltip>
        </Group>
      }
      classNames={{ body: isNarrow ? classes.bodyFull : classes.body }}
      data-testid="quick-edit-dialog"
    >
      {saveError !== null ? (
        <Alert color="red" variant="light" data-testid="quick-edit-save-error">
          {saveError}
        </Alert>
      ) : null}
      {maximizeError !== null ? (
        <Alert color="orange" variant="light" data-testid="quick-edit-maximize-error">
          {maximizeError}
        </Alert>
      ) : null}
      {formatError !== null ? (
        <Alert color="yellow" variant="light" data-testid="quick-edit-format-error">
          {formatError}
        </Alert>
      ) : null}
      <PageWorkspace
        key={currentPage.id}
        page={currentPage}
        linkablePages={linkablePages}
        onOpenPageLink={openLinked}
        onQuickEditPage={openLinked}
        onSaveContent={onSaveContent}
        onPageReplaced={onPageReplaced}
        onRenamePage={onRenamePage}
        onSaveIdentity={onSaveIdentity}
        onDuplicate={handleDuplicate}
        onDelete={handleDelete}
        onBack={goBack}
        onFlushRef={handleFlushRef}
        onSaveStateChange={handleSaveStateChange}
        onEditorStatusChange={handleEditorStatusChange}
        onHistoryRestored={refreshPages}
        onCreatePage={onCreatePage}
      />
    </Modal>
  )
}
