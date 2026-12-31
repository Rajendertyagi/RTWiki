import {
  ActionIcon,
  Alert,
  Button,
  Group,
  Loader,
  Modal,
  Stack,
  Text,
  Tooltip
} from '@mantine/core'
import type { PageDocument, PageSummary } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { IconArrowLeft, IconArrowsMaximize } from '@tabler/icons-react'
import { QueryClientContext, useQuery } from '@tanstack/react-query'
import { useCallback, useContext, useEffect, useRef, useState } from 'react'
import { LAYOUT, UI_TEXT } from '../../config/index.js'
import { useMediaQueryBelow } from '../../hooks/use-media-query.js'
import {
  isCloseQuiesced,
  registerQuiesceContainer,
  type SurfaceSettlementSnapshot
} from '../../services/close-quiesce.js'
import { ApiError } from '../../services/http.js'
import { getConflictRecord, recordConflict } from '../../services/pages-conflict.js'
import {
  appQueryClient,
  isPageDocumentCurrent,
  pageDocumentQueryOptions,
  pageQueryKeys
} from '../../services/query-client.js'
import type { EditorStatus } from '../html-editor/use-codemirror.js'
import { PageWorkspace } from '../pages/page-workspace.js'
import type { LinkablePage } from '../rich-editor/wiki-link.js'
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
export interface QuickEditHandle {
  flush: () => Promise<boolean>
  isDirty: () => boolean
  getActivePageId: () => string | null
  getSettlementSnapshot: () => SurfaceSettlementSnapshot | null
}

export interface QuickEditDialogProps {
  initialStack: readonly string[]
  pages: PageSummary[]
  linkablePages: LinkablePage[]
  onClose: () => void
  onSaveContent: (id: string, content: string, expectedVersion: number) => Promise<PageDocument>
  onPageReplaced: (page: PageDocument, source?: 'main' | 'quick-edit') => void
  onRenamePage: (
    id: string,
    title: string,
    expectedVersion?: number
  ) => Promise<PageDocument | null>
  onSaveIdentity: (
    id: string,
    icon: NoteIcon | null,
    color: NoteColor | null,
    expectedVersion?: number
  ) => Promise<PageDocument | null>
  onDuplicateCreated?: (page: PageDocument) => void
  onRegisterHandle?: (handle: QuickEditHandle | null) => void
  onDeleteRequest: (id: string) => void
  onDuplicate: (id: string) => void
  refreshPages: () => void
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
  mainPageId: string | null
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
  onDuplicateCreated,
  onRegisterHandle,
  onDeleteRequest,
  onDuplicate,
  refreshPages,
  onCreatePage,
  mainPageId,
  onOpenInTab
}: QuickEditDialogProps): JSX.Element | null {
  const queryClient = useContext(QueryClientContext) ?? appQueryClient
  const [stack, setStack] = useState<string[]>([...initialStack])
  const currentId = stack[stack.length - 1]
  const currentIdRef = useRef<string | undefined>(currentId)
  currentIdRef.current = currentId
  const liveSummary = pages.find((candidate) => candidate.id === currentId) ?? null

  const pageQuery = useQuery(
    {
      ...pageDocumentQueryOptions(currentId ?? '', queryClient),
      enabled: Boolean(currentId)
    },
    queryClient
  )

  const [saveState, setSaveState] = useState<StatusSaveState>('saved')
  const [saveError, setSaveError] = useState<string | null>(null)
  const [formatError, setFormatError] = useState<string | null>(null)
  const [maximizeError, setMaximizeError] = useState<string | null>(null)
  const [adoptedSnapshot, setAdoptedSnapshot] = useState<PageDocument | null>(null)
  const flushRef = useRef<(() => Promise<boolean | 'cancelled'>) | null>(null)
  const settlementRef = useRef<(() => SurfaceSettlementSnapshot | null) | null>(null)
  const isDirtyRef = useRef(false)
  const lastSnapshotRef = useRef<PageDocument | null>(null)
  const opBusyRef = useRef(false)
  const opGenRef = useRef(0)
  const isNarrow = useMediaQueryBelow(FULL_SCREEN_BREAKPOINT_PX)

  const livePage =
    pageQuery.data?.id === currentId &&
    !pageQuery.isError &&
    isPageDocumentCurrent(queryClient, pageQuery.data)
      ? pageQuery.data
      : null

  if (adoptedSnapshot !== null && adoptedSnapshot.id === currentId) {
    const prev = lastSnapshotRef.current
    if (
      prev === null ||
      prev.id !== adoptedSnapshot.id ||
      adoptedSnapshot.version >= prev.version
    ) {
      lastSnapshotRef.current = adoptedSnapshot
    }
  }
  const prevSnapshot = lastSnapshotRef.current
  if (livePage !== null) {
    if (prevSnapshot === null || prevSnapshot.id !== livePage.id) {
      lastSnapshotRef.current = livePage
    } else if (!isDirtyRef.current && livePage.version >= prevSnapshot.version) {
      lastSnapshotRef.current = livePage
    }
  }
  // Keep the last snapshot mounted while dirty or if a refetch is in flight.
  const currentPage = lastSnapshotRef.current?.id === currentId ? lastSnapshotRef.current : livePage

  // Guard dirty QuickEdit drafts against external/sidebar version bumps without
  // overwriting unsaved local edits.
  useEffect(() => {
    if (!currentId || !currentPage) return
    const externalVersion = Math.max(
      liveSummary?.version ?? currentPage.version,
      livePage?.version ?? currentPage.version
    )
    if (externalVersion > currentPage.version) {
      if (isDirtyRef.current) {
        const existing = getConflictRecord(currentPage.id, 'quick-edit')
        if (!existing || existing.serverVersion !== externalVersion) {
          recordConflict({
            pageId: currentPage.id,
            editorId: 'quick-edit',
            actionKind: 'content',
            offeredVersion: currentPage.version,
            serverVersion: externalVersion,
            localContent: null,
            pageType: currentPage.pageType,
            localRevision: 0,
            message: 'This page was changed elsewhere, so your changes were not saved.'
          })
        }
      } else if (liveSummary && liveSummary.version > currentPage.version) {
        void queryClient.invalidateQueries({
          queryKey: pageQueryKeys.document(currentId),
          exact: true
        })
      }
    }
  }, [currentId, currentPage, liveSummary, livePage, queryClient])

  // Invalidate in-flight guarded operations on page change or unmount.
  useEffect(() => {
    void currentId
    opGenRef.current += 1
    return () => {
      opGenRef.current += 1
    }
  }, [currentId])

  useEffect(() => {
    if (!currentId) {
      onClose()
      return
    }
    const err = pageQuery.error
    if (err instanceof ApiError && err.status === 404) {
      const snap = lastSnapshotRef.current
      if (snap && snap.id === currentId && isDirtyRef.current) {
        recordConflict({
          pageId: currentId,
          editorId: 'quick-edit',
          actionKind: 'content',
          offeredVersion: snap.version,
          serverVersion: null,
          localContent: null,
          pageType: snap.pageType,
          localRevision: 0,
          serverMissing: true,
          message: 'This page was deleted elsewhere. Your unsaved edits are still here.'
        })
      } else {
        onClose()
      }
    }
  }, [currentId, pageQuery.error, onClose])

  const flush = useCallback(async (): Promise<boolean> => {
    if (!flushRef.current) return true
    const ok = await flushRef.current()
    if (ok === 'cancelled') return false
    if (ok) {
      setSaveError(null)
    } else {
      setSaveState('error')
      setSaveError(UI_TEXT.unsavedChangesWarning)
    }
    return ok
  }, [])

  useEffect(() => {
    onRegisterHandle?.({
      flush,
      isDirty: () => isDirtyRef.current,
      getActivePageId: () => currentIdRef.current ?? null,
      getSettlementSnapshot: () => settlementRef.current?.() ?? null
    })
    return () => onRegisterHandle?.(null)
  }, [flush, onRegisterHandle])

  const registerModalContainer = useCallback((el: HTMLDivElement | null): void => {
    registerQuiesceContainer('quick-edit', el)
  }, [])

  const runGuarded = useCallback((task: (gen: number) => Promise<void>): void => {
    if (opBusyRef.current || isCloseQuiesced()) return
    opBusyRef.current = true
    const gen = opGenRef.current
    void task(gen).finally(() => {
      opBusyRef.current = false
    })
  }, [])

  const close = useCallback((): void => {
    runGuarded(async (gen) => {
      const ok = await flush()
      if (!ok || opGenRef.current !== gen) return
      onClose()
    })
  }, [runGuarded, flush, onClose])

  const navigate = useCallback(
    (apply: () => void): void => {
      runGuarded(async (gen) => {
        const ok = await flush()
        if (ok && opGenRef.current === gen) apply()
      })
    },
    [runGuarded, flush]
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

  const handleDelete = useCallback((): void => {
    runGuarded(async (gen) => {
      const ok = await flush()
      if (ok && opGenRef.current === gen) onDeleteRequest(currentId)
    })
  }, [runGuarded, flush, onDeleteRequest, currentId])

  const handleDuplicate = useCallback((): void => {
    runGuarded(async (gen) => {
      const ok = await flush()
      if (ok && opGenRef.current === gen) onDuplicate(currentId)
    })
  }, [runGuarded, flush, onDuplicate, currentId])

  const handleMaximize = useCallback((): void => {
    if (isCloseQuiesced()) return
    setMaximizeError(null)
    runGuarded(async (gen) => {
      const ok = await flush()
      if (!ok || opGenRef.current !== gen) return
      if (currentId === mainPageId) {
        setMaximizeError(UI_TEXT.quickEditAlreadyOpenMessage)
        return
      }
      const navigated = await onOpenInTab(currentId)
      if (opGenRef.current !== gen) return
      if (!navigated) {
        setMaximizeError(UI_TEXT.unsavedChangesWarning)
        return
      }
      onClose()
    })
  }, [runGuarded, flush, currentId, mainPageId, onOpenInTab, onClose])

  const handleSaveStateChange = useCallback(
    (state: { isDirty: boolean; saveState: StatusSaveState; error?: string | null }): void => {
      isDirtyRef.current = state.isDirty
      setSaveState(state.saveState)
      if (state.error) setSaveError(state.error)
    },
    []
  )

  const handleEditorStatusChange = useCallback((status: EditorStatus): void => {
    setFormatError(status.formatError)
  }, [])

  const handleFlushRef = useCallback((fn: (() => Promise<boolean | 'cancelled'>) | null): void => {
    flushRef.current = fn
  }, [])

  const handleSettlementRef = useCallback(
    (fn: (() => SurfaceSettlementSnapshot | null) | null): void => {
      settlementRef.current = fn
    },
    []
  )

  const adoptConfirmed = useCallback((confirmed: PageDocument): void => {
    if (confirmed.id !== currentIdRef.current) return
    lastSnapshotRef.current = confirmed
    setAdoptedSnapshot(confirmed)
  }, [])

  const handleSaveContent = useCallback(
    async (id: string, content: string, expectedVersion: number): Promise<PageDocument> => {
      const confirmed = await onSaveContent(id, content, expectedVersion)
      adoptConfirmed(confirmed)
      return confirmed
    },
    [onSaveContent, adoptConfirmed]
  )

  const handlePageReplaced = useCallback(
    (page: PageDocument, source?: 'main' | 'quick-edit'): void => {
      adoptConfirmed(page)
      onPageReplaced(page, source)
    },
    [adoptConfirmed, onPageReplaced]
  )

  const handleRenamePage = useCallback(
    async (id: string, title: string, expectedVersion?: number): Promise<PageDocument | null> => {
      const confirmed = await onRenamePage(id, title, expectedVersion)
      if (confirmed) adoptConfirmed(confirmed)
      return confirmed
    },
    [onRenamePage, adoptConfirmed]
  )

  const handleSaveIdentity = useCallback(
    async (
      id: string,
      icon: NoteIcon | null,
      color: NoteColor | null,
      expectedVersion?: number
    ): Promise<PageDocument | null> => {
      const confirmed = await onSaveIdentity(id, icon, color, expectedVersion)
      if (confirmed) adoptConfirmed(confirmed)
      return confirmed
    },
    [onSaveIdentity, adoptConfirmed]
  )

  if (!currentId) return null

  const headerTitle = currentPage?.title || liveSummary?.title || UI_TEXT.untitledPage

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
      ref={registerModalContainer}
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
            {headerTitle}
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
      {currentPage ? (
        <PageWorkspace
          key={currentPage.id}
          editorId="quick-edit"
          page={currentPage}
          linkablePages={linkablePages}
          onOpenPageLink={openLinked}
          onQuickEditPage={openLinked}
          onSaveContent={handleSaveContent}
          onPageReplaced={handlePageReplaced}
          onRenamePage={handleRenamePage}
          onSaveIdentity={handleSaveIdentity}
          onDuplicateCreated={onDuplicateCreated}
          onDuplicate={handleDuplicate}
          onDelete={handleDelete}
          onBack={goBack}
          onFlushRef={handleFlushRef}
          onSettlementRef={handleSettlementRef}
          onSaveStateChange={handleSaveStateChange}
          onEditorStatusChange={handleEditorStatusChange}
          onHistoryRestored={refreshPages}
          onCreatePage={onCreatePage}
        />
      ) : pageQuery.error ? (
        <Alert color="red" variant="light" data-testid="quick-edit-load-error">
          <Stack gap="xs">
            <Text size="sm">
              {pageQuery.error instanceof Error ? pageQuery.error.message : UI_TEXT.errorTitle}
            </Text>
            <Button size="xs" variant="light" onClick={() => void pageQuery.refetch()}>
              Retry
            </Button>
          </Stack>
        </Alert>
      ) : (
        <Stack align="center" justify="center" py="xl" data-testid="quick-edit-loading">
          <Loader size="sm" />
          <Text size="sm" c="dimmed">
            {UI_TEXT.loadingPages}
          </Text>
        </Stack>
      )}
    </Modal>
  )
}
