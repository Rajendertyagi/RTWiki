import { Center, Loader, Portal } from '@mantine/core'
import { type ComponentProps, lazy, Suspense, useEffect, useRef, useState } from 'react'

export { DeleteConfirmModal } from './features/pages/delete-confirm-modal.js'

const LazyCalendar = lazy(() =>
  import('./features/calendar/calendar.js').then((m) => ({ default: m.Calendar }))
)
const LazyQuickFinder = lazy(() =>
  import('./features/finder/quick-finder.js').then((m) => ({ default: m.QuickFinder }))
)
const LazyImportPreviewModal = lazy(() =>
  import('./features/pages/import-preview-modal.js').then((m) => ({
    default: m.ImportPreviewModal
  }))
)
const LazyNewPageDialog = lazy(() =>
  import('./features/pages/new-page-dialog.js').then((m) => ({ default: m.NewPageDialog }))
)
const LazySettingsWorkspace = lazy(() =>
  import('./features/settings/settings-workspace.js').then((m) => ({
    default: m.SettingsWorkspace
  }))
)
const LazyShortcutHelpModal = lazy(() =>
  import('./features/shortcuts/shortcut-help.js').then((m) => ({ default: m.ShortcutHelpModal }))
)
const LazyStopConfirmModal = lazy(() =>
  import('./features/shutdown/stop-confirm-modal.js').then((m) => ({
    default: m.StopConfirmModal
  }))
)
const LazyTrashView = lazy(() =>
  import('./features/trash/trash-view.js').then((m) => ({ default: m.TrashView }))
)
const LazyQuickEditDialog = lazy(() =>
  import('./features/workspace/quick-edit-dialog.js').then((m) => ({
    default: m.QuickEditDialog
  }))
)

export function LazyViewFallback() {
  return (
    <Center h="100%" mih={160} p="md" role="status" aria-label="Loading view">
      <Loader size="sm" />
    </Center>
  )
}

function LazyModalFallback() {
  return (
    <Portal>
      <Center pos="fixed" inset={0} role="status" aria-label="Loading dialog">
        <Loader size="sm" />
      </Center>
    </Portal>
  )
}

/**
 * Defers chunk loading until the modal is first opened, then keeps the modal
 * mounted across close/reopen transitions so Mantine's close animations, focus
 * restoration, and internal state-reset effects match eager mounting.
 *
 * Mantine's `useFocusReturn` uses `useDidUpdate`, so a lazily mounted `<Modal>`
 * whose first render already has `opened={true}` skips capturing the trigger
 * element. Capture `document.activeElement` on the first open and restore it on
 * that first close; subsequent cycles are handled natively by `<Modal>`.
 */
function useLazyModal(opened: boolean): boolean {
  const [everOpened, setEverOpened] = useState(opened)
  const firstTriggerRef = useRef<HTMLElement | null>(null)
  const pendingFirstFocusRestoreRef = useRef(false)

  if (opened && !everOpened) {
    if (typeof document !== 'undefined' && document.activeElement instanceof HTMLElement) {
      firstTriggerRef.current = document.activeElement
      pendingFirstFocusRestoreRef.current = true
    }
    setEverOpened(true)
  }

  useEffect(() => {
    if (opened || !pendingFirstFocusRestoreRef.current) return
    pendingFirstFocusRestoreRef.current = false
    const target = firstTriggerRef.current
    firstTriggerRef.current = null
    if (!target) return

    const activeAtClose = document.activeElement
    let timeoutId = -1
    const cancelOnTab = (event: KeyboardEvent) => {
      if (event.key === 'Tab') window.clearTimeout(timeoutId)
    }
    document.addEventListener('keydown', cancelOnTab)
    timeoutId = window.setTimeout(() => {
      const current = document.activeElement
      if (
        target.isConnected &&
        (current === null || current === document.body || current === activeAtClose)
      ) {
        target.focus({ preventScroll: true })
      }
    }, 10)
    return () => {
      window.clearTimeout(timeoutId)
      document.removeEventListener('keydown', cancelOnTab)
    }
  }, [opened])

  return everOpened || opened
}

export function Calendar(props: ComponentProps<typeof LazyCalendar>) {
  return (
    <Suspense fallback={<LazyViewFallback />}>
      <LazyCalendar {...props} />
    </Suspense>
  )
}

export function QuickFinder(props: ComponentProps<typeof LazyQuickFinder>) {
  if (!useLazyModal(props.opened)) return null
  return (
    <Suspense fallback={<LazyModalFallback />}>
      <LazyQuickFinder {...props} />
    </Suspense>
  )
}

export function ImportPreviewModal(props: ComponentProps<typeof LazyImportPreviewModal>) {
  if (!useLazyModal(props.opened)) return null
  return (
    <Suspense fallback={<LazyModalFallback />}>
      <LazyImportPreviewModal {...props} />
    </Suspense>
  )
}

export function NewPageDialog(props: ComponentProps<typeof LazyNewPageDialog>) {
  if (!useLazyModal(props.opened)) return null
  return (
    <Suspense fallback={<LazyModalFallback />}>
      <LazyNewPageDialog {...props} />
    </Suspense>
  )
}

export function SettingsWorkspace(props: ComponentProps<typeof LazySettingsWorkspace>) {
  return (
    <Suspense fallback={<LazyViewFallback />}>
      <LazySettingsWorkspace {...props} />
    </Suspense>
  )
}

export function ShortcutHelpModal(props: ComponentProps<typeof LazyShortcutHelpModal>) {
  if (!useLazyModal(props.opened)) return null
  return (
    <Suspense fallback={<LazyModalFallback />}>
      <LazyShortcutHelpModal {...props} />
    </Suspense>
  )
}

export function StopConfirmModal(props: ComponentProps<typeof LazyStopConfirmModal>) {
  if (!useLazyModal(props.opened)) return null
  return (
    <Suspense fallback={<LazyModalFallback />}>
      <LazyStopConfirmModal {...props} />
    </Suspense>
  )
}

export function TrashView(props: ComponentProps<typeof LazyTrashView>) {
  return (
    <Suspense fallback={<LazyViewFallback />}>
      <LazyTrashView {...props} />
    </Suspense>
  )
}

export function QuickEditDialog(props: ComponentProps<typeof LazyQuickEditDialog>) {
  return (
    <Suspense fallback={<LazyModalFallback />}>
      <LazyQuickEditDialog {...props} />
    </Suspense>
  )
}
