import { Center, Loader, Portal } from '@mantine/core'
import { type ComponentProps, lazy, Suspense } from 'react'

// Lightweight modals stay eager so Mantine's mounted `<Modal>` manages close
// animations, focus restoration (`useFocusReturn`), and state-reset effects
// natively without custom lazy-mount lifecycle workarounds.
export { QuickFinder } from './features/finder/quick-finder.js'
export { DeleteConfirmModal } from './features/pages/delete-confirm-modal.js'
export { ImportPreviewModal } from './features/pages/import-preview-modal.js'
export { NewPageDialog } from './features/pages/new-page-dialog.js'
export { ShortcutHelpModal } from './features/shortcuts/shortcut-help.js'
export { StopConfirmModal } from './features/shutdown/stop-confirm-modal.js'

const LazyCalendar = lazy(() =>
  import('./features/calendar/calendar.js').then((m) => ({ default: m.Calendar }))
)
const LazySettingsWorkspace = lazy(() =>
  import('./features/settings/settings-workspace.js').then((m) => ({
    default: m.SettingsWorkspace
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

export function Calendar(props: ComponentProps<typeof LazyCalendar>) {
  return (
    <Suspense fallback={<LazyViewFallback />}>
      <LazyCalendar {...props} />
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
