import { Alert, Stack, Text } from '@mantine/core'
import { notifications } from '@mantine/notifications'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import { importedNoteTitle, markdownNoteTitle } from '@rtwiki/shared/import/policy'
import {
  BLANK_OFFICE_MIME,
  type BlankOfficeKind,
  blankOfficeDisplayName,
  buildBlankOfficeFile
} from '@rtwiki/shared/office/blank-office-file.js'
import type { ImportItemFields } from '@rtwiki/shared/schemas/import.js'
import { parseMarkdownPageContent } from '@rtwiki/shared/schemas/markdown-content.js'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity.js'
import { IconAlertCircle, IconCheck } from '@tabler/icons-react'
import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { CloseDialog } from './components/close-dialog.js'
import { pageTypeLabel } from './components/page-type-badge.js'
import { WindowChrome } from './components/window-chrome.js'
import { UI_TEXT } from './config/index.js'
import { debugLog } from './diagnostics/debug-log.js'
import { Calendar } from './features/calendar/calendar.js'
import { ScheduleNotifierHost } from './features/calendar/schedule-notifications.js'
import { Dashboard } from './features/dashboard/dashboard.js'
import type { FileNoteStatus } from './features/file-note/file-note-workspace.js'
import { QuickFinder } from './features/finder/quick-finder.js'
import {
  caretPositionLabel,
  type EditorStatus,
  selectionCountLabel
} from './features/html-editor/use-codemirror.js'
import { DeleteConfirmModal } from './features/pages/delete-confirm-modal.js'
import { ImportPreviewModal } from './features/pages/import-preview-modal.js'
import { NewPageDialog } from './features/pages/new-page-dialog.js'
import { PageWorkspace } from './features/pages/page-workspace.js'
import {
  buildTemplateContent,
  type RichTemplateKey
} from './features/rich-editor/rich-templates.js'
import { SettingsWorkspace } from './features/settings/settings-workspace.js'
import { ShortcutHelpModal } from './features/shortcuts/shortcut-help.js'
import { fetchShutdownToken, requestShutdown } from './features/shutdown/shutdown-client.js'
import { StopConfirmModal } from './features/shutdown/stop-confirm-modal.js'
import { TabStrip } from './features/tabs/tab-strip.js'
import {
  closeInTabs,
  closeManyInTabs,
  type OpenTab,
  openInTabs,
  renameInTabs,
  reorderInTabs
} from './features/tabs/tabs-model.js'
import { TrashView } from './features/trash/trash-view.js'
import { BuildUpdateBanner } from './features/workspace/build-update-banner.js'
import {
  type LayoutPreferences,
  loadLayoutPreferences,
  resetLayoutPreferences,
  saveLayoutPreferences
} from './features/workspace/layout-preferences.js'
import { QuickEditDialog } from './features/workspace/quick-edit-dialog.js'
import { StatusBar, type StatusSaveState } from './features/workspace/status-bar.js'
import { useBuildUpdate } from './features/workspace/use-build-update.js'
import {
  loadWorkspaceSession,
  resolveRestorableWorkspace,
  saveWorkspaceSession,
  type WorkspaceStorage
} from './features/workspace/workspace-session.js'
import { usePagesController } from './hooks/use-pages-controller.js'
import { useRestoreOperation } from './hooks/use-restore-operation.js'
import { RestoreStatusBanner } from './features/backup/restore-status-banner.js'
import { AppShellLayout } from './layout/app-shell.js'
import { Sidebar } from './layout/sidebar.js'
import { UtilityRail } from './layout/utility-rail.js'
import {
  confirmImport,
  discardImportPreview,
  type ImportPreview,
  previewImport
} from './services/import-api.js'
import { isNativeMode } from './services/native-bridge.js'
import { downloadTextFile, sanitizeFileName } from './util/file-download.js'
import { formatFileNoteStatus } from './util/format-size.js'
import { pagePreviewText } from './util/page-preview-text.js'
import { recordRecentPage } from './util/recent-pages.js'

/** sessionStorage adapter; unavailable storage degrades to no persistence. */
function createSessionStorage(): WorkspaceStorage | null {
  try {
    if (typeof window !== 'undefined' && window.sessionStorage) {
      return window.sessionStorage
    }
  } catch {
    // Privacy modes can throw on access; restoration is best-effort.
  }
  return null
}

/** Builds a clean URL keeping only the host (ip:port) plus an optional
 * ?page=<id> deep-link param — never a path segment. */
function buildPageUrl(id: string | null): string {
  const params = new URLSearchParams(window.location.search)
  if (id) params.set('page', id)
  else params.delete('page')
  const qs = params.toString()
  return qs ? `${window.location.pathname}?${qs}` : window.location.pathname
}

/** Mirrors the active page into the URL. Skipped when the URL already matches
 * (avoids duplicate history entries); during a popstate we replace rather than
 * push so the browser's own history entry is authoritative. When a committed
 * ref is passed it is updated to the synced id/URL — the popstate handler
 * restores that URL when a back/forward flush is cancelled. */
function syncHistory(
  id: string | null,
  isPopstate: boolean,
  committed?: { current: { id: string | null; url: string } | null }
): void {
  const current = new URLSearchParams(window.location.search).get('page') ?? null
  if (current === id) {
    if (committed) {
      committed.current = { id, url: `${window.location.pathname}${window.location.search}` }
    }
    return
  }
  const url = buildPageUrl(id)
  if (isPopstate) window.history.replaceState({ pageId: id }, '', url)
  else window.history.pushState({ pageId: id }, '', url)
  if (committed) committed.current = { id, url }
}

/**
 * True when the page runs inside the Tauri desktop shell. Constant for the
 * lifetime of the document: the IPC bridge is injected before the app boots
 * and never appears or disappears at runtime.
 */
const isNative = isNativeMode()

export function App(): JSX.Element {
  // Tell the native shell to reveal the window only once React has actually
  // mounted and rendered. The shell used to reveal on WebView2's page-load
  // event, which also fires for ERR_CONNECTION_REFUSED error pages — showing a
  // connection-error flash during boot. This signal proves the real app is on
  // screen. Browser mode has no shell bridge, so the call is a safe no-op there.
  useEffect(() => {
    if (!isNative) return
    void invoke('app_ready').catch(() => {
      // Best-effort: the shell's safety timeout reveals the window regardless.
    })
  }, [])

  const [pendingFlushError, setPendingFlushError] = useState<string | null>(null)
  // A flush may resolve 'cancelled' when the user explicitly cancels leaving
  // (File Note Save/Discard/Cancel prompt): navigation stops WITHOUT the
  // pending-flush error banner, which is reserved for genuine save failures.
  const flushRef = useRef<(() => Promise<boolean | 'cancelled'>) | null>(null)

  /**
   * The one flush gate for every navigation site. True only when leaving is
   * allowed: a genuine save failure shows the pending-flush banner, while an
   * explicit user cancel ('cancelled') stops navigation silently.
   *
   * Declared before the pages controller because the controller's own
   * selection changes (create child/sibling/root, duplicate) must pass
   * through this same gate before they call `setSelectedPage` — see
   * `flushBeforeNavigate` in `use-pages-controller.ts`. Those paths used to
   * navigate straight from the tree, unmounting the editor and disposing
   * its pending autosave debounce with the user's last edits in it.
   */
  const flushQuietly = useCallback(async (): Promise<boolean> => {
    if (!flushRef.current) return true
    const ok = await flushRef.current()
    if (ok === 'cancelled') return false
    if (ok === false) {
      setPendingFlushError(UI_TEXT.unsavedChangesWarning)
      return false
    }
    setPendingFlushError(null)
    return true
  }, [])

  const controller = usePagesController({ flushBeforeNavigate: flushQuietly })
  // Mounted here, not inside the conditionally mounted Settings panel: a
  // restore left over from the previous run must be visible without opening
  // Backup Settings. The hook's state is shared, so the panel sees the same.
  const restoreOperation = useRestoreOperation()
  const [openTabs, setOpenTabs] = useState<OpenTab[]>([])
  // Pane geometry preferences (Slice 2): explicit user widths and collapse
  // flags, persisted to a versioned localStorage store. Never tabs, page
  // IDs, or content — document/session restoration stays in workspace-session.
  const [layoutPrefs, setLayoutPrefs] = useState<LayoutPreferences>(loadLayoutPreferences)
  const [treeWidth, setTreeWidth] = useState(layoutPrefs.treeWidth)
  const [treeOpen, setTreeOpen] = useState(!layoutPrefs.treeCollapsed)
  const prefsRef = useRef(layoutPrefs)
  prefsRef.current = layoutPrefs

  const persistLayoutPrefs = (next: LayoutPreferences): void => {
    setLayoutPrefs(next)
    saveLayoutPreferences(next)
  }

  const handleToggleTree = (): void => {
    const next = !treeOpen
    setTreeOpen(next)
    persistLayoutPrefs({ ...prefsRef.current, treeCollapsed: !next })
  }

  const handleTreeWidthCommit = (width: number): void => {
    persistLayoutPrefs({ ...prefsRef.current, treeWidth: width })
  }

  // --- Browser-refresh workspace restoration (metadata only) ---
  const workspaceStorageRef = useRef<WorkspaceStorage | null>(null)
  if (workspaceStorageRef.current === null) {
    workspaceStorageRef.current = createSessionStorage()
  }
  // Flips true once per app lifetime when loading first completes; guards
  // both the restore attempt and all subsequent saves.
  const sessionReadyRef = useRef(false)
  // Set while we are responding to a browser back/forward (popstate) so the
  // resulting selection does not push a fresh history entry (that would trap
  // the user in a loop).
  const isPopstateRef = useRef(false)
  // Last committed page id/URL (updated by syncHistory): the popstate
  // handler restores this URL when a back/forward flush is cancelled.
  const committedHistoryRef = useRef<{ id: string | null; url: string } | null>(null)
  if (committedHistoryRef.current === null) {
    committedHistoryRef.current = {
      id: new URLSearchParams(window.location.search).get('page') ?? null,
      url: `${window.location.pathname}${window.location.search}`
    }
  }
  // True while a popstate-triggered flush is in progress; rapid subsequent
  // pops are queued (latest target wins) and processed once it settles, so
  // URL/history cannot stay desynced from the selection.
  const popstateFlushRef = useRef(false)
  const pendingPopstateRef = useRef<{ targetId: string | null } | null>(null)
  const [seedExpandedIds, setSeedExpandedIds] = useState<ReadonlySet<string>>(new Set())
  // Live expansion mirror for persistence writes (avoids re-render coupling).
  const expandedIdsRef = useRef<ReadonlySet<string>>(new Set())

  // Runs exactly once, when the initial page load completes.
  // biome-ignore lint/correctness/useExhaustiveDependencies: one-shot restoration gated on the first completed load
  useEffect(() => {
    if (controller.loading || sessionReadyRef.current) return
    sessionReadyRef.current = true
    // A `?page=<id>` URL names the page to open, but it must not *replace* the
    // workspace.
    //
    // This branch used to `return` before the session was read, so any reload
    // with the parameter present opened that one page and dropped every other
    // open tab - and then rewrote the session with just that page, making the
    // loss permanent. The app writes `?page=` into the URL itself on every
    // navigation, so this was not an edge case: open two pages, reload, and one
    // of them was gone. The deep link is now additive - the session restores,
    // and the linked page is ensured open and made active.
    const deepLinkId = new URLSearchParams(window.location.search).get('page')
    const deepLinkPage = deepLinkId ? controller.pages.find((p) => p.id === deepLinkId) : undefined
    const storage = workspaceStorageRef.current
    if (!storage) return
    const session = loadWorkspaceSession(storage)
    if (!session && !deepLinkPage) return
    debugLog('ui', 'ui_browser_reload_restore', {})

    let activePageId: string | null = null
    let tabs: OpenTab[] = []
    let restoredExpansion = 0
    if (session) {
      const resolved = resolveRestorableWorkspace(session, controller.pages)
      if (resolved) {
        tabs = resolved.tabs
        activePageId = resolved.activePageId
        restoredExpansion = resolved.expandedTreeIds.length
        if (resolved.expandedTreeIds.length > 0) {
          const seed = new Set(resolved.expandedTreeIds)
          expandedIdsRef.current = seed
          setSeedExpandedIds(seed)
        }
      }
    }

    // The linked page joins the restored set rather than replacing it.
    if (deepLinkPage && !tabs.some((tab) => tab.pageId === deepLinkPage.id)) {
      tabs = [
        ...tabs,
        {
          pageId: deepLinkPage.id,
          title: deepLinkPage.title || UI_TEXT.untitledPage,
          pageType: deepLinkPage.pageType,
          icon: deepLinkPage.icon,
          color: deepLinkPage.color
        }
      ]
    }
    if (deepLinkPage) {
      activePageId = deepLinkPage.id
      const params = new URLSearchParams(window.location.search)
      params.set('page', deepLinkPage.id)
      window.history.replaceState(
        { pageId: deepLinkPage.id },
        '',
        `${window.location.pathname}?${params.toString()}`
      )
    }

    // "Nothing to restore" means neither tabs nor expansion. A session holding
    // only an expanded subtree - every tab closed, the tree still open where you
    // left it - is a real state and must be kept. An earlier version of this
    // block tested `tabs.length === 0` alone, which wiped that expansion: the
    // check conflated "no pages" with "nothing", and closing every tab then
    // reloading lost the tree shape.
    if (tabs.length === 0 && restoredExpansion === 0) {
      debugLog('navigation', 'nav_session_invalid_discarded', { code: 'no_valid_pages' })
      saveWorkspaceSession(storage, {
        version: 1,
        openPageIds: [],
        activePageId: null,
        expandedTreeIds: []
      })
      return
    }
    setOpenTabs(tabs)
    controller.selectPage(activePageId)
    debugLog('navigation', 'nav_session_restored', {
      pageId: activePageId ?? undefined
    })
  }, [controller.loading, controller.pages])

  // Persist workspace metadata after every meaningful navigation change.
  // Defined after the comment above; mirrors for expansion writes live
  // with that state's declarations.
  const selectedId = controller.selectedPage?.id ?? null

  // Any selection (tree click, dashboard card, create, duplicate) opens or
  // activates that page's tab. openInTabs deduplicates by page id.
  useEffect(() => {
    const page = controller.selectedPage
    if (!page) return
    setOpenTabs((prev) => {
      const next = openInTabs(prev, page, UI_TEXT.untitledPage)
      if (next !== prev) {
        debugLog('navigation', 'nav_tab_opened', { pageId: page.id })
      }
      return next
    })
  }, [controller.selectedPage])

  // Display-only parent chain for the open page (Workspace Hierarchy).
  // Kept as {id,title} pairs so the status-bar breadcrumb can navigate;
  // PageWorkspace takes the plain title list derived below.
  const breadcrumbTrail = useMemo(() => {
    const byId = new Map(controller.pages.map((p) => [p.id, p]))
    const chain: Array<{
      id: string
      title: string
      pageType?: PageType
      icon?: NoteIcon | null
      color?: NoteColor | null
    }> = []
    let cursor = controller.selectedPage?.parentId ?? null
    while (cursor !== null) {
      const parent = byId.get(cursor)
      if (!parent) break
      chain.unshift({
        id: parent.id,
        title: parent.title || UI_TEXT.untitledPage,
        pageType: parent.pageType,
        icon: parent.icon,
        color: parent.color
      })
      cursor = parent.parentId ?? null
    }
    return chain
  }, [controller.pages, controller.selectedPage])

  const linkablePages = useMemo(
    () =>
      controller.pages.map((p) => ({
        id: p.id,
        title: p.title,
        pageType: p.pageType,
        preview: pagePreviewText(p),
        content: p.content,
        deletedAt: p.deletedAt,
        isTemplate: p.isTemplate,
        isSnippet: p.isSnippet
      })),
    [controller.pages]
  )
  /*
   * `breadcrumbTrail` is the info bar's path, built further down with the open
   * subfile appended. There is no second, title-only copy of it for the page
   * workspace: the HTML editor's breadcrumb moved to the info bar, so nothing in
   * the workspace needs the plain title list, and two copies of a path would be
   * two answers to "where am I".
   */
  const [newDialogOpen, setNewDialogOpen] = useState(false)
  const [newDialogType, setNewDialogType] = useState<PageType>('rich')
  // The navigation stack shown in the Quick Edit popup; null when closed.
  // The dialog owns the stack after opening from this initial value.
  const [quickEditStack, setQuickEditStack] = useState<string[] | null>(null)
  // Bumped when the popup showed the main tab's page, so the main workspace
  // remounts from saved content instead of keeping a stale draft.
  const [mainWorkspaceEpoch, setMainWorkspaceEpoch] = useState(0)
  // Settings workspace view (replaces the page/dashboard in the main area).
  const [settingsOpen, setSettingsOpen] = useState(false)
  // Calendar / study timetable view (replaces the page/dashboard in the main area).
  const [calendarOpen, setCalendarOpen] = useState(false)
  // Trash workspace view (replaces the page/dashboard in the main area).
  const [trashOpen, setTrashOpen] = useState(false)
  // Keyboard shortcut help modal state.
  const [shortcutsOpen, setShortcutsOpen] = useState(false)

  // Opens the Trash view, flushing pending edits first.
  const handleOpenTrash = async (): Promise<void> => {
    if (!(await flushQuietly())) return
    setTrashOpen(true)
    setSettingsOpen(false)
    setCalendarOpen(false)
  }

  // Opens the Settings workspace, flushing pending edits first so leaving a
  // page never silently drops unsaved work.
  const handleOpenSettings = async (): Promise<void> => {
    if (!(await flushQuietly())) return
    setSettingsOpen(true)
    setTrashOpen(false)
    setCalendarOpen(false)
  }

  const handleCloseSettings = (): void => {
    setSettingsOpen(false)
  }

  // Opens the Calendar view, flushing pending edits first so leaving a page
  // never silently drops unsaved work.
  const handleOpenCalendar = async (): Promise<void> => {
    if (!(await flushQuietly())) return
    setCalendarOpen(true)
    setSettingsOpen(false)
    setTrashOpen(false)
  }

  const handleCloseCalendar = (): void => {
    setCalendarOpen(false)
  }
  const [deleteTarget, setDeleteTarget] = useState<
    { kind: 'one'; id: string; title: string } | { kind: 'many'; ids: string[] } | null
  >(null)
  // True while a delete confirm is in flight: disables the modal's confirm
  // button (and the ref guards re-entry before React re-renders), so a
  // double click cannot fire a duplicate batch request.
  const [deleteConfirming, setDeleteConfirming] = useState(false)
  const deleteConfirmingRef = useRef(false)
  // Phase 3: a preview is held only in memory until the user confirms. Clearing
  // it (Cancel) only discards that in-memory preview — no page or attachment is
  // ever written on the server.
  const [importPreview, setImportPreview] = useState<ImportPreview | null>(null)
  const [importConfirming, setImportConfirming] = useState(false)
  const [importRepreviewing, setImportRepreviewing] = useState(false)
  const [importConfirmError, setImportConfirmError] = useState<string | null>(null)
  const importFilesRef = useRef<File[]>([])
  const [stopDialogOpen, setStopDialogOpen] = useState(false)
  const [shutdownToken, setShutdownToken] = useState<string | null>(null)
  const [shutdownStatus, setShutdownStatus] = useState<'idle' | 'stopping' | 'stopped' | 'error'>(
    'idle'
  )
  const [shutdownError, setShutdownError] = useState<string | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    void fetchShutdownToken().then((token) => {
      if (token) setShutdownToken(token)
    })
  }, [])

  /**
   * There is deliberately **no** flush on `pagehide` or `visibilitychange`.
   *
   * Up to `PROVISIONAL_AUTOSAVE_DEBOUNCE_MS` of typing is
   * lost when the document is torn down, and prescribed flushing the controller on
   * those two events. That was built here, measured, and **removed**: it is a
   * design error, not a fault in the implementation.
   *
   * Two reasons, and the second is the one that decided it.
   *
   * 1. **The write is not deliverable.** Neither event lets the page await
   *    anything. A browser tears the document down as soon as the handler returns,
   *    so an in-flight `PATCH` is usually cancelled. The fix would trade a certain
   *    two-second loss for an *unreliable* save.
   * 2. **A background write races the app's optimistic concurrency.** Page writes
   *    are version-checked: a stale `version` is refused with 409. Every existing
   *    flush is user-initiated and awaited, so a conflict surfaces to whoever
   *    caused it. A flush fired by the browser on teardown is neither, and it
   *    lands between a read and a write belonging to someone else — a second tab,
   *    or the user themselves — turning their edit into a conflict they did not
   *    cause and cannot explain.
   *
   * Measured: adding the listeners took the browser suite from 5 failures to 12,
   * every one a rename-and-navigate spec. Removing them returned it to 5, and
   * those 5 are `backup-panel`, which is flaky independently of this and failed on
   * the unmodified baseline too.
   *
   * The loss this would have prevented is real and is still real. Its fix belongs
   * with the draft-in-`IndexedDB` option that entry weighs and rejects on privacy
   * grounds — the owner's decision, because it means a second copy of private note
   * content in the browser profile. What must not happen is shipping a "fix" that
   * breaks version-checked writes to close a two-second window.
   */
  useEffect(() => {
    // Deliberately empty. The comment above is the point: someone reaching for a
    // lifecycle handler here should meet the measurement before the idea.
  }, [])

  const handleStop = useCallback((): void => {
    setStopDialogOpen(true)
  }, [])

  const handleStopConfirm = useCallback(async (): Promise<void> => {
    if (!shutdownToken) {
      setShutdownError(UI_TEXT.stopError)
      setShutdownStatus('error')
      setStopDialogOpen(false)
      return
    }
    setShutdownStatus('stopping')
    setShutdownError(null)
    setStopDialogOpen(false)
    const result = await requestShutdown(shutdownToken)
    if (result.success) {
      setShutdownStatus('stopped')
    } else {
      setShutdownStatus('error')
      setShutdownError(result.error ?? UI_TEXT.stopError)
    }
  }, [shutdownToken])

  const handleCreateRich = (): void => {
    setNewDialogType('rich')
    setNewDialogOpen(true)
  }

  const handleCreateHtml = (): void => {
    setNewDialogType('html')
    setNewDialogOpen(true)
  }

  // Browser back/forward support: flush-gated like every other navigation.
  // The browser has already moved the URL, so a cancelled/failed flush
  // restores the last committed URL instead of selecting the target (a
  // genuine save failure already shows the pending-flush banner via
  // flushQuietly — it is not duplicated here).
  useEffect(() => {
    const processPopState = (targetId: string | null): void => {
      const currentId = controller.selectedPage?.id ?? null
      if (targetId === currentId) {
        isPopstateRef.current = false
        return
      }
      const committed = committedHistoryRef.current
      let previous = { id: currentId, url: buildPageUrl(currentId) }
      if (committed !== null && committed.id === currentId) previous = committed
      popstateFlushRef.current = true
      void (async () => {
        try {
          if (await flushQuietly()) {
            setEditorStatus(null)
            setFileNoteStatus(null)
            controller.selectPage(targetId)
            syncHistory(targetId, true, committedHistoryRef)
          } else {
            committedHistoryRef.current = previous
            window.history.pushState({ pageId: previous.id }, '', previous.url)
          }
        } finally {
          popstateFlushRef.current = false
          isPopstateRef.current = false
          const pending = pendingPopstateRef.current
          if (pending !== null) {
            pendingPopstateRef.current = null
            isPopstateRef.current = true
            processPopState(pending.targetId)
          }
        }
      })()
    }
    const onPopState = (): void => {
      const targetId = new URLSearchParams(window.location.search).get('page') ?? null
      if (popstateFlushRef.current) {
        pendingPopstateRef.current = { targetId }
        return
      }
      isPopstateRef.current = true
      processPopState(targetId)
    }
    window.addEventListener('popstate', onPopState)
    return () => window.removeEventListener('popstate', onPopState)
  }, [controller, flushQuietly])

  const handleSelectPage = useCallback(
    async (id: string | null): Promise<boolean> => {
      if (!(await flushQuietly())) return false
      setEditorStatus(null)
      setFileNoteStatus(null)
      controller.selectPage(id)
      if (id !== null) {
        // Genuinely-opened tracking for the Ctrl+K finder.
        recordRecentPage(id)
      }
      debugLog('navigation', 'nav_active_page_changed', { pageId: id ?? undefined })
      setSettingsOpen(false)
      setCalendarOpen(false)
      setTrashOpen(false)
      syncHistory(id, isPopstateRef.current, committedHistoryRef)
      return true
    },
    [controller, flushQuietly]
  )

  /*
   * Quick Edit openers.
   *
   * Both flush the main workspace first (the opening contract in the plan):
   * while the popup is open the main tab is behind a focus trap and cannot be
   * edited, so a clean main tab cannot race the popup's saves. On failure the
   * popup does not open and the existing pending-flush error is shown.
   */
  const openQuickEdit = useCallback(
    async (id: string, backPageId?: string | null): Promise<void> => {
      if (!(await flushQuietly())) return
      setQuickEditStack(backPageId ? [backPageId, id] : [id])
    },
    [flushQuietly]
  )

  /** The popup's maximize: navigate the main tab and report success. */
  const handleQuickEditOpenInTab = useCallback(
    async (id: string): Promise<boolean> => handleSelectPage(id),
    [handleSelectPage]
  )

  /**
   * Phase 3 preview-before-confirm import.
   *
   * The picker no longer commits on selection. It runs the server's real
   * detection/conversion stage through `/api/import/preview`, which writes
   * nothing, and opens a review modal. Only the explicit Confirm action spends
   * the one-time preview id at `/api/import/confirm`; Cancel releases the
   * preview with a fire-and-forget DELETE so its bytes are not retained, but
   * makes no page or attachment write of any kind.
   *
   * A refusal arrives as an Error carrying the server's own message; the picker
   * reports it next to the control the user pressed, exactly as before.
   */
  const handleImportFile = useCallback(async (files: File[]): Promise<boolean> => {
    const preview = await previewImport(files)
    importFilesRef.current = files
    setImportPreview(preview)
    return true
  }, [])

  /**
   * Cancel clears local state and asks the server to drop the retained preview.
   * The discard is fire-and-forget and never creates a page or attachment.
   */
  const handleCancelImport = useCallback((): void => {
    if (importPreview) discardImportPreview(importPreview.previewId)
    importFilesRef.current = []
    setImportPreview(null)
    setImportConfirmError(null)
  }, [importPreview])

  /** Re-runs preview with the user's intent/target choices before confirm. */
  const handleRepreviewImport = useCallback(
    async (items: ImportItemFields[]): Promise<void> => {
      if (importPreview === null) return
      const files = importFilesRef.current
      if (files.length === 0) return
      setImportRepreviewing(true)
      setImportConfirmError(null)
      try {
        const next = await previewImport(files, { items })
        discardImportPreview(importPreview.previewId)
        setImportPreview(next)
      } catch (err) {
        notifications.show({
          title: UI_TEXT.importErrorTitle,
          message: err instanceof Error ? err.message : UI_TEXT.importPreviewConfirmFailed,
          color: 'red',
          autoClose: 8000
        })
      } finally {
        setImportRepreviewing(false)
      }
    },
    [importPreview]
  )

  /** Confirm commits every prepared page in one server-side transaction. */
  const handleConfirmImport = useCallback(
    async (items?: readonly ImportItemFields[]): Promise<void> => {
      if (importPreview === null) return
      setImportConfirming(true)
      setImportConfirmError(null)
      try {
        const baseItems: ImportItemFields[] =
          items !== undefined
            ? items.map((item) => ({ ...item }))
            : importPreview.pages.map((page) => ({
                intent: page.intent ?? (page.targetType === null ? 'attach' : 'convert'),
                ...(page.targetType !== null ? { targetType: page.targetType } : {})
              }))

        const needsRichConversion = baseItems.some((item, index) => {
          const target = item.targetType ?? importPreview.pages[index]?.targetType ?? null
          return target === 'rich' && item.content === undefined
        })

        let confirmItems: ImportItemFields[] = baseItems
        if (needsRichConversion) {
          // Loaded on demand only: `@blocknote/core` and the RTWiki schema
          // must stay out of the entry chunk (see
          // tests/code-highlighting-bundle.test.ts). A load failure lands in
          // the catch below like any other confirm failure.
          const [{ BlockNoteEditor, markdownToBlocks }, { rtwikiBlockSchema }] = await Promise.all([
            import('@blocknote/core'),
            import('./features/rich-editor/schema.js')
          ])
          const editor = BlockNoteEditor.create({ schema: rtwikiBlockSchema })
          try {
            confirmItems = baseItems.map((item, index) => {
              const target = item.targetType ?? importPreview.pages[index]?.targetType ?? null
              if (target !== 'rich' || item.content !== undefined) return item
              const markdown = importPreview.pages[index]?.markdown ?? ''
              const blocks = markdownToBlocks(markdown, editor.pmSchema)
              return { ...item, content: JSON.stringify(blocks) }
            })
          } finally {
            editor._tiptapEditor.destroy()
          }
        }

        const result = await confirmImport(importPreview.previewId, { items: confirmItems })
        setImportPreview(null)
        importFilesRef.current = []
        setImportConfirmError(null)
        // Surface every advisory warning: a skipped image or a lossy conversion
        // must never be silently dropped (AGENTS.md §4).
        for (const warning of result.warnings) {
          notifications.show({
            title: UI_TEXT.importWarningTitle,
            message: warning.message,
            color: 'yellow',
            autoClose: 8000
          })
        }
        // Insert committed pages locally before any async refetch so the
        // selection-sync effect never clears a selection that points at one of
        // these pages mid-flight, then select the first imported page.
        controller.insertPages(result.pages)
        const first = result.pages[0]
        if (first) void handleSelectPage(first.id)
      } catch (err) {
        setImportConfirmError(
          err instanceof Error ? err.message : UI_TEXT.importPreviewConfirmFailed
        )
      } finally {
        setImportConfirming(false)
      }
    },
    [importPreview, handleSelectPage, controller]
  )

  const handleExportPage = useCallback(
    (pageId: string): void => {
      const page = controller.pages.find((p) => p.id === pageId)
      if (page?.pageType !== 'markdown') return
      const parsed = parseMarkdownPageContent(page.content)
      const markdown = parsed.ok ? parsed.value.markdown : ''
      /*
       * The same name derivation the import boundary uses, called directly. An export is
       * not an import — there is no source to convert — so routing it through the converter
       * would be a fiction. What is genuinely shared is the answer to "what is this note
       * called", which is why that is a named function rather than a copy of a regex.
       */
      const title = markdownNoteTitle(page.title) || UI_TEXT.untitledPage
      downloadTextFile(`${sanitizeFileName(title)}.md`, markdown, 'text/markdown')
    },
    [controller]
  )

  const handleNewPage = (): void => {
    setNewDialogType('rich')
    setNewDialogOpen(true)
  }

  const handleSearchFocus = (): void => {
    searchInputRef.current?.focus()
  }

  const handleHome = async (): Promise<void> => {
    if (!(await flushQuietly())) return
    setSettingsOpen(false)
    setCalendarOpen(false)
    setTrashOpen(false)
    setEditorStatus(null)
    setFileNoteStatus(null)
    controller.selectPage(null)
    // The URL must follow the selection. Going Home without this left
    // `?page=<id>` in the address bar, and since a deep link is honoured on
    // load, reloading then brought the page you had left back again.
    syncHistory(null, isPopstateRef.current, committedHistoryRef)
  }

  // Resets persisted layout preferences and re-applies the defaults live.
  const handleLayoutReset = (): void => {
    const defaults = resetLayoutPreferences()
    setLayoutPrefs(defaults)
    setTreeWidth(defaults.treeWidth)
    setTreeOpen(!defaults.treeCollapsed)
  }

  // Lifted editor status for the global application status bar.
  const [pageSaveState, setPageSaveState] = useState<StatusSaveState>('saved')
  // True once the server is serving a newer build than this tab runs.
  const buildUpdateAvailable = useBuildUpdate()
  const [pageSaveError, setPageSaveError] = useState<string | null>(null)
  const [editorStatus, setEditorStatus] = useState<EditorStatus | null>(null)
  const [fileNoteStatus, setFileNoteStatus] = useState<FileNoteStatus | null>(null)

  // Global Ctrl+K page finder and ? Keyboard Shortcuts Modal listeners.
  const [finderOpen, setFinderOpen] = useState(false)
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.ctrlKey && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        setFinderOpen((open) => !open)
      } else if (event.key === '?' && !event.ctrlKey && !event.altKey && !event.metaKey) {
        const target = event.target as HTMLElement | null
        const isEditing =
          target &&
          (target.tagName === 'INPUT' ||
            target.tagName === 'TEXTAREA' ||
            target.isContentEditable ||
            target.closest('.bn-editor'))
        if (!isEditing) {
          event.preventDefault()
          setShortcutsOpen((open) => !open)
        }
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  // Mirrors for session persistence from render-free callbacks.
  const openTabsRef = useRef(openTabs)
  openTabsRef.current = openTabs
  const activeIdRef = useRef(selectedId)
  activeIdRef.current = selectedId

  /** Expansion writes persist immediately so a refresh after collapse/expand alone still restores. */
  const handleExpandedChange = useCallback((ids: ReadonlySet<string>): void => {
    expandedIdsRef.current = ids
    const storage = workspaceStorageRef.current
    if (!storage || !sessionReadyRef.current) return
    saveWorkspaceSession(storage, {
      version: 1,
      openPageIds: openTabsRef.current.map((tab) => tab.pageId),
      activePageId: activeIdRef.current,
      expandedTreeIds: [...ids]
    })
  }, [])

  // Persist workspace metadata after every meaningful navigation change.
  useEffect(() => {
    if (!sessionReadyRef.current || controller.loading) return
    const storage = workspaceStorageRef.current
    if (!storage) return
    saveWorkspaceSession(storage, {
      version: 1,
      openPageIds: openTabs.map((tab) => tab.pageId),
      activePageId: selectedId,
      expandedTreeIds: [...expandedIdsRef.current]
    })
    debugLog('navigation', 'nav_session_state_stored', { pageId: selectedId ?? undefined })
  }, [openTabs, selectedId, controller.loading])

  const handleCreatePage = async (
    title: string,
    pageType: PageType,
    template?: RichTemplateKey,
    templateId?: string
  ): Promise<void> => {
    // A user template is copied server-side verbatim (content, type, icon and
    // colour); built-in rich presets keep the client-side content path.
    const content =
      templateId === undefined && pageType === 'rich' && template && template !== 'blank'
        ? buildTemplateContent(template)
        : undefined
    // Let a refused create reject all the way to NewPageDialog's `try/catch`:
    // that is what keeps the dialog open, preserves the entered title and shows
    // the server message. Swallowing it here used to close the dialog on failure
    // and silently lose the title. The controller still records `mutationError`,
    // so the shell's error banner is unchanged.
    const page = await controller.createPage(title, pageType, content, templateId)
    if (page) void handleSelectPage(page.id)
  }

  /**
   * Blank Office creation (Track B): build the blank file client-side, then
   * run the existing import preview → confirm pipeline with intent
   * `file-note` so page + attachment commit atomically (no orphan page on
   * failure). The created page opens editable by construction (Track H).
   */
  const handleCreateBlank = useCallback(
    async (kind: BlankOfficeKind, title: string): Promise<void> => {
      try {
        const name = blankOfficeDisplayName(kind)
        const file = new File([buildBlankOfficeFile(kind)], name, {
          type: BLANK_OFFICE_MIME[kind]
        })
        const preview = await previewImport(file, {
          intent: 'file-note',
          ...(title.trim() !== '' ? { title: title.trim() } : {})
        })
        const result = await confirmImport(preview.previewId)
        const first = result.pages[0]
        if (!first) throw new Error(UI_TEXT.importPreviewConfirmFailed)
        controller.insertPages(result.pages)
        await handleSelectPage(first.id)
      } catch (err) {
        notifications.show({
          title: UI_TEXT.importErrorTitle,
          message: err instanceof Error ? err.message : UI_TEXT.importPreviewConfirmFailed,
          color: 'red',
          autoClose: 8000
        })
      }
    },
    [controller, handleSelectPage]
  )

  /**
   * One-step File Note upload (Track F): the same atomic preview → confirm
   * pipeline as {@link handleCreateBlank}, but errors reject to the dialog
   * (which renders them in place and stays open) instead of a notification.
   * Title: the dialog's trimmed title when non-empty, else the filename stem,
   * clamped to the 200-character page-title limit the dialog enforces.
   * Duplicate titles are allowed — there is no uniqueness pre-check.
   */
  const handleUploadFile = useCallback(
    async (file: File, title: string): Promise<void> => {
      const trimmed = title.trim()
      const resolvedTitle = (trimmed !== '' ? trimmed : importedNoteTitle(file.name)).slice(0, 200)
      const preview = await previewImport(file, { intent: 'file-note', title: resolvedTitle })
      const result = await confirmImport(preview.previewId)
      const first = result.pages[0]
      if (!first) throw new Error(UI_TEXT.importPreviewConfirmFailed)
      controller.insertPages(result.pages)
      await handleSelectPage(first.id)
    },
    [controller, handleSelectPage]
  )

  const handleDeleteRequest = (id: string): void => {
    const page = controller.pages.find((p) => p.id === id)
    if (page) {
      setDeleteTarget({ kind: 'one', id: page.id, title: page.title })
    }
  }

  /** Bulk counterpart of `handleDeleteRequest` (sidebar multi-selection). */
  const handleDeleteManyRequest = (ids: string[]): void => {
    if (ids.length === 0) return
    setDeleteTarget({ kind: 'many', ids: [...ids] })
  }

  const handleDeleteConfirm = async (): Promise<void> => {
    if (!deleteTarget || deleteConfirmingRef.current) return
    deleteConfirmingRef.current = true
    setDeleteConfirming(true)
    try {
      if (deleteTarget.kind === 'many') {
        const trashedIds = await controller.deletePages(deleteTarget.ids)
        if (trashedIds === null) {
          // No tab changes on failure: the pages were not (all) trashed, the
          // selection stays intact for a retry, and the controller's error
          // banner explains what happened.
          setDeleteTarget(null)
          return
        }
        // Close tabs for exactly the pages the server trashed — it may have
        // skipped a requested id (unknown/already trashed), and that page's
        // tab must stay open. `activeId` is the pre-delete open page (the
        // controller has already cleared its own selection if that page was
        // trashed); closeManyInTabs picks the neighbour only when the active
        // page is among the trashed ids.
        const activeId = controller.selectedPage?.id ?? null
        const tabResult = closeManyInTabs(openTabs, trashedIds, activeId)
        setOpenTabs(tabResult.tabs)
        if (tabResult.activatePageId !== activeId) {
          setEditorStatus(null)
          setFileNoteStatus(null)
          controller.selectPage(tabResult.activatePageId)
          // Trashing the open page must not leave the address bar naming it.
          syncHistory(tabResult.activatePageId, isPopstateRef.current, committedHistoryRef)
        }
        setDeleteTarget(null)
        return
      }
      await controller.deletePage(deleteTarget.id)
      const tabResult = closeInTabs(openTabs, deleteTarget.id, controller.selectedPage?.id ?? null)
      setOpenTabs(tabResult.tabs)
      if (tabResult.activatePageId !== (controller.selectedPage?.id ?? null)) {
        setEditorStatus(null)
        setFileNoteStatus(null)
        controller.selectPage(tabResult.activatePageId)
        // Deleting the open page must not leave the address bar naming it.
        syncHistory(tabResult.activatePageId, isPopstateRef.current, committedHistoryRef)
      }
      setDeleteTarget(null)
    } finally {
      deleteConfirmingRef.current = false
      setDeleteConfirming(false)
    }
  }

  const handleTabClose = async (pageId: string): Promise<void> => {
    const isActive = controller.selectedPage?.id === pageId
    if (isActive && !(await flushQuietly())) return
    debugLog('navigation', 'nav_tab_closed', { pageId })
    const result = closeInTabs(openTabs, pageId, controller.selectedPage?.id ?? null)
    setOpenTabs(result.tabs)
    if (isActive) {
      setEditorStatus(null)
      setFileNoteStatus(null)
      controller.selectPage(result.activatePageId)
      // Closing a tab is a navigation and the URL must follow it. Without
      // this, closing the last tab left `?page=<id>` in the address bar and a
      // reload brought the closed page straight back.
      syncHistory(result.activatePageId, isPopstateRef.current, committedHistoryRef)
    }
  }

  const handleDuplicate = async (id: string): Promise<void> => {
    await controller.duplicatePage(id)
  }

  const handleWorkspaceDuplicate = async (): Promise<void> => {
    if (!controller.selectedPage) return
    if (!(await flushQuietly())) return
    await controller.duplicatePage(controller.selectedPage.id)
  }

  const handleWorkspaceDelete = async (): Promise<void> => {
    if (!controller.selectedPage) return
    if (!(await flushQuietly())) return
    setDeleteTarget({
      kind: 'one',
      id: controller.selectedPage.id,
      title: controller.selectedPage.title
    })
  }

  /**
   * THE single rename handler, keyed by the real page id. Both the tree and
   * the page header bind into it (the header binds page.id at its call
   * site). The previous one-argument header handler was arity-compatible
   * with the tree's (id, title) contract, so a tree rename passed the row's
   * UUID in the title slot and renamed whichever page was open — the
   * reported ID-like title corruption. One shared signature makes that
   * mismatch unrepresentable.
   */
  const handleRenamePage = useCallback(
    async (id: string, title: string): Promise<boolean> => {
      const ok = await controller.renamePage(id, title)
      if (ok) {
        setOpenTabs((prev) => renameInTabs(prev, id, title, UI_TEXT.untitledPage))
      }
      return ok
    },
    [controller]
  )

  const handleWorkspaceClose = async (): Promise<void> => {
    // Back arrow navigates to the direct parent page, not the dashboard root.
    const parentId = controller.selectedPage?.parentId ?? null
    void handleSelectPage(parentId)
  }

  if (shutdownStatus === 'stopped') {
    return (
      <Stack align="center" justify="center" h="100vh">
        <IconCheck size={48} color="var(--mantine-color-green-filled)" />
        <Text size="lg" fw={600}>
          {UI_TEXT.stopSuccessMessage}
        </Text>
      </Stack>
    )
  }

  // Global application status bar, always visible at the viewport bottom. Shows
  // page type + save state on any open page, and caret/selection/format status
  // while editing code; on the dashboard it shows the app is ready.

  const globalStatusBar = controller.selectedPage ? (
    <StatusBar
      pageTypeLabel={pageTypeLabel(controller.selectedPage.pageType)}
      page={controller.selectedPage}
      breadcrumb={breadcrumbTrail}
      onHome={() => void handleSelectPage(null)}
      onOpenPage={(id) => void handleSelectPage(id)}
      saveState={pageSaveState}
      saveError={pageSaveState === 'error' ? pageSaveError : null}
      onRetry={() => void flushQuietly()}
    >
      {controller.selectedPage.pageType === 'file' ? (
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
  ) : (
    <StatusBar pageTypeLabel={UI_TEXT.appName} saveState="saved">
      <Text size="xs" c="dimmed" data-testid="status-ready">
        {UI_TEXT.ready}
      </Text>
    </StatusBar>
  )

  // The tab strip has one home per runtime: inside the desktop chrome band
  // (native) or at the top of the workspace (browser). `isNative` is static for
  // the page lifetime, so the branch is resolved outside the render path.
  const tabStripNode = (
    <TabStrip
      tabs={openTabs}
      activePageId={controller.selectedPage?.id ?? null}
      onSelect={(id) => {
        debugLog('ui', 'ui_tab_select', { tabId: id ?? undefined })
        void handleSelectPage(id)
      }}
      onClose={(id) => void handleTabClose(id)}
      onReorder={(orderedIds) => {
        debugLog('ui', 'ui_tab_reorder', { len: orderedIds.length })
        setOpenTabs((current) => reorderInTabs(current, orderedIds))
      }}
    />
  )

  return (
    <>
      <AppShellLayout
        treeOpen={treeOpen}
        treeWidth={treeWidth}
        onTreeWidthChange={setTreeWidth}
        onTreeWidthCommit={handleTreeWidthCommit}
        statusBar={globalStatusBar}
        chrome={isNative ? <WindowChrome tabStrip={tabStripNode} /> : undefined}
        // Browser mode renders no window caption buttons, so an empty tab strip
        // is a dead 40px band across the top of the dashboard. Only render it
        // when a tab actually exists. Native mode keeps the band unconditionally
        // because the caption buttons live in it.
        tabStrip={isNative ? undefined : openTabs.length > 0 ? tabStripNode : undefined}
        utilityRail={
          <UtilityRail
            activeHome={
              controller.selectedPage === null && !settingsOpen && !calendarOpen && !trashOpen
            }
            onHome={handleHome}
            onSearchFocus={handleSearchFocus}
            onNewPage={handleNewPage}
            onStop={handleStop}
            onOpenSettings={() => void handleOpenSettings()}
            settingsOpen={settingsOpen}
            onOpenCalendar={() => void handleOpenCalendar()}
            calendarOpen={calendarOpen}
            onOpenTrash={() => void handleOpenTrash()}
            trashOpen={trashOpen}
            onOpenShortcuts={() => setShortcutsOpen(true)}
            treeOpen={treeOpen}
            onToggleTree={handleToggleTree}
          />
        }
        navbar={
          <Sidebar
            pages={controller.pages}
            loading={controller.loading}
            error={controller.error}
            filter={controller.sidebarFilter}
            onFilterChange={controller.setSidebarFilter}
            selectedId={controller.selectedPage?.id ?? null}
            onSelect={handleSelectPage}
            searchInputRef={searchInputRef}
            onRename={handleRenamePage}
            onDuplicate={(id) => void controller.duplicatePage(id)}
            onToggleTemplate={(id, next) => void controller.savePageFlags(id, { isTemplate: next })}
            onToggleSnippet={(id, next) => void controller.savePageFlags(id, { isSnippet: next })}
            onDelete={handleDeleteRequest}
            onDeleteMany={handleDeleteManyRequest}
            busy={controller.mutationStatus === 'saving'}
            onCreateChild={(parentId) => void controller.createChild(parentId)}
            onCreateChildHtml={(parentId) => void controller.createChild(parentId, 'html')}
            onCreateChildOfType={(parentId, pageType) =>
              void controller.createChild(parentId, pageType)
            }
            onCreateAfterOfType={(pageId, pageType) =>
              void controller.createSiblingAfter(pageId, pageType)
            }
            onMoveTo={(id, newParentId) => controller.moveTo(id, newParentId)}
            onMoveRelative={(id, delta) => controller.moveRelative(id, delta)}
            onDropMove={controller.moveToPosition}
            onDropMoves={controller.movePagesBatch}
            onRefreshPages={controller.refreshPages}
            onCreateRoot={(pageType) => {
              void controller.createPage(UI_TEXT.untitledPage, pageType).catch(() => {
                // Reported by the shell's error banner; nothing to do here.
              })
            }}
            seedExpandedIds={seedExpandedIds}
            onExpandedChange={handleExpandedChange}
            followActive={layoutPrefs.followActiveTree}
            onFollowActiveChange={(next) =>
              persistLayoutPrefs({ ...prefsRef.current, followActiveTree: next })
            }
            treeSort={layoutPrefs.treeSort}
            onTreeSortChange={(next) => persistLayoutPrefs({ ...prefsRef.current, treeSort: next })}
            treeDensity={layoutPrefs.treeDensity}
            onTreeDensityChange={(next) =>
              persistLayoutPrefs({ ...prefsRef.current, treeDensity: next })
            }
            showBacklinkCounts={layoutPrefs.showBacklinkCounts}
            onShowBacklinkCountsChange={(next) =>
              persistLayoutPrefs({ ...prefsRef.current, showBacklinkCounts: next })
            }
            onImportFile={handleImportFile}
            onExportPage={handleExportPage}
            onQuickEdit={(id) => void openQuickEdit(id)}
          />
        }
      >
        {/* Layout pass-through only: fills .mainContent so the dashboard scroll
          region and page workspaces bind to a definite height. Never a
          scroll container — scrolling belongs to the dashboard region and
          the per-page-type editor surfaces. */}
        <Stack gap={0} flex={1} mih={0} miw={0}>
          {controller.mutationError ? (
            <Alert
              icon={<IconAlertCircle size={16} />}
              color="red"
              variant="light"
              title={UI_TEXT.errorTitle}
            >
              {controller.mutationError}
            </Alert>
          ) : null}

          {pendingFlushError ? (
            <Alert
              icon={<IconAlertCircle size={16} />}
              color="red"
              variant="light"
              title={UI_TEXT.errorTitle}
              withCloseButton
              onClose={() => setPendingFlushError(null)}
              data-testid="pending-flush-error"
            >
              {pendingFlushError}
            </Alert>
          ) : null}

          {shutdownStatus === 'stopping' ? (
            <Alert
              icon={<IconAlertCircle size={16} />}
              color="yellow"
              variant="light"
              title={UI_TEXT.stoppingTitle}
            >
              {UI_TEXT.stopConfirmMessage}
            </Alert>
          ) : null}

          {shutdownStatus === 'error' ? (
            <Alert
              icon={<IconAlertCircle size={16} />}
              color="red"
              variant="light"
              title={UI_TEXT.errorTitle}
            >
              {shutdownError ?? UI_TEXT.stopError}
            </Alert>
          ) : null}

          <RestoreStatusBanner
            operation={restoreOperation.operation}
            startupOutcome={restoreOperation.startupOutcome}
            startupRecovery={restoreOperation.startupRecovery}
            restoreReady={restoreOperation.restoreReady}
            statusUnavailable={restoreOperation.statusUnavailable}
            reconciling={restoreOperation.reconciling}
            onRetry={() => { void restoreOperation.retryReadOnlyStatus() }}
          />

          {settingsOpen ? (
            <SettingsWorkspace
              layoutPrefs={layoutPrefs}
              onLayoutReset={handleLayoutReset}
              onClose={handleCloseSettings}
            />
          ) : calendarOpen ? (
            <Calendar
              pages={controller.pages.map((p) => ({ id: p.id, title: p.title }))}
              onClose={handleCloseCalendar}
            />
          ) : trashOpen ? (
            <TrashView
              onRestorePages={() => {
                controller.refreshPages()
              }}
            />
          ) : controller.selectedPage ? (
            <PageWorkspace
              key={mainWorkspaceEpoch}
              page={controller.selectedPage}
              linkablePages={linkablePages}
              onOpenPageLink={(id) => void handleSelectPage(id)}
              onQuickEditPage={(id) =>
                // Entered from a link in the main tab: keep the source page
                // under the target so Back returns to it in the popup.
                void openQuickEdit(id, controller.selectedPage?.id ?? null)
              }
              onSaveContent={controller.savePageContent}
              onPageReplaced={controller.applyServerPage}
              onHistoryRestored={() => {
                const id = controller.selectedPage?.id
                if (id) controller.selectPage(id)
                controller.refreshPages()
              }}
              onBack={handleWorkspaceClose}
              onRenamePage={handleRenamePage}
              onSaveIdentity={controller.savePageIdentity}
              onDuplicate={handleWorkspaceDuplicate}
              onDelete={handleWorkspaceDelete}
              onFlushRef={(fn) => {
                flushRef.current = fn
              }}
              onSaveStateChange={(state) => {
                setPageSaveState(state.saveState)
                setPageSaveError(state.error ?? null)
              }}
              onEditorStatusChange={setEditorStatus}
              onFileNoteStatusChange={setFileNoteStatus}
              onCreatePage={async (title) => {
                const created = await controller.createPage(title, 'rich')
                return created ? { id: created.id } : null
              }}
            />
          ) : (
            <Dashboard
              pages={controller.pages}
              loading={controller.loading}
              error={controller.error}
              onOpen={handleSelectPage}
              onDuplicate={handleDuplicate}
              onDelete={handleDeleteRequest}
              onCreateRich={handleCreateRich}
              onCreateHtml={handleCreateHtml}
            />
          )}
        </Stack>
      </AppShellLayout>

      <NewPageDialog
        opened={newDialogOpen}
        onClose={() => setNewDialogOpen(false)}
        onCreate={handleCreatePage}
        onCreateBlank={handleCreateBlank}
        onUploadFile={handleUploadFile}
        initialType={newDialogType}
      />

      {/*
        Rendered BEFORE DeleteConfirmModal on purpose: the dialog's delete
        action opens that confirmation, and later Mantine portals stack above
        earlier ones, so the confirm must come last to sit above this popup.
      */}
      {quickEditStack !== null ? (
        <QuickEditDialog
          key={quickEditStack.join('>')}
          initialStack={quickEditStack}
          pages={controller.pages}
          linkablePages={linkablePages}
          onClose={() => setQuickEditStack(null)}
          onSaveContent={controller.savePageContent}
          onPageReplaced={controller.applyServerPage}
          onRenamePage={handleRenamePage}
          onSaveIdentity={controller.savePageIdentity}
          onDeleteRequest={handleDeleteRequest}
          onDuplicate={(id) => void handleDuplicate(id)}
          refreshPages={controller.refreshPages}
          mainPageId={controller.selectedPage?.id ?? null}
          onMainPageChanged={() => setMainWorkspaceEpoch((epoch) => epoch + 1)}
          onOpenInTab={handleQuickEditOpenInTab}
          onCreatePage={async (title) => {
            const created = await controller.createPage(title, 'rich')
            return created ? { id: created.id } : null
          }}
        />
      ) : null}

      <DeleteConfirmModal
        opened={deleteTarget !== null}
        pageTitle={deleteTarget?.kind === 'one' ? deleteTarget.title : UI_TEXT.untitledPage}
        count={deleteTarget?.kind === 'many' ? deleteTarget.ids.length : undefined}
        confirming={deleteConfirming}
        onClose={() => {
          if (!deleteConfirmingRef.current) setDeleteTarget(null)
        }}
        onConfirm={handleDeleteConfirm}
      />

      <ImportPreviewModal
        opened={importPreview !== null}
        preview={importPreview}
        confirming={importConfirming}
        repreviewing={importRepreviewing}
        error={importConfirmError}
        onConfirm={(items) => void handleConfirmImport(items)}
        onCancel={handleCancelImport}
        onRepreview={(items) => {
          void handleRepreviewImport(items)
        }}
        onDismissError={() => setImportConfirmError(null)}
      />

      <StopConfirmModal
        opened={stopDialogOpen}
        onClose={() => setStopDialogOpen(false)}
        onConfirm={handleStopConfirm}
      />

      <QuickFinder
        opened={finderOpen}
        onClose={() => setFinderOpen(false)}
        pages={controller.pages}
        onOpenPage={(id) => void handleSelectPage(id)}
      />

      <ShortcutHelpModal opened={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />

      <CloseDialog />

      <ScheduleNotifierHost />

      <BuildUpdateBanner visible={buildUpdateAvailable} />
    </>
  )
}
