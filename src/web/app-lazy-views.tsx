import { type ComponentProps, lazy, Suspense } from 'react'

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

export function Calendar(props: ComponentProps<typeof LazyCalendar>) {
  return (
    <Suspense fallback={null}>
      <LazyCalendar {...props} />
    </Suspense>
  )
}

export function QuickFinder(props: ComponentProps<typeof LazyQuickFinder>) {
  if (!props.opened) return null
  return (
    <Suspense fallback={null}>
      <LazyQuickFinder {...props} />
    </Suspense>
  )
}

export function ImportPreviewModal(props: ComponentProps<typeof LazyImportPreviewModal>) {
  if (!props.opened) return null
  return (
    <Suspense fallback={null}>
      <LazyImportPreviewModal {...props} />
    </Suspense>
  )
}

export function NewPageDialog(props: ComponentProps<typeof LazyNewPageDialog>) {
  if (!props.opened) return null
  return (
    <Suspense fallback={null}>
      <LazyNewPageDialog {...props} />
    </Suspense>
  )
}

export function SettingsWorkspace(props: ComponentProps<typeof LazySettingsWorkspace>) {
  return (
    <Suspense fallback={null}>
      <LazySettingsWorkspace {...props} />
    </Suspense>
  )
}

export function ShortcutHelpModal(props: ComponentProps<typeof LazyShortcutHelpModal>) {
  if (!props.opened) return null
  return (
    <Suspense fallback={null}>
      <LazyShortcutHelpModal {...props} />
    </Suspense>
  )
}

export function StopConfirmModal(props: ComponentProps<typeof LazyStopConfirmModal>) {
  if (!props.opened) return null
  return (
    <Suspense fallback={null}>
      <LazyStopConfirmModal {...props} />
    </Suspense>
  )
}

export function TrashView(props: ComponentProps<typeof LazyTrashView>) {
  return (
    <Suspense fallback={null}>
      <LazyTrashView {...props} />
    </Suspense>
  )
}

export function QuickEditDialog(props: ComponentProps<typeof LazyQuickEditDialog>) {
  return (
    <Suspense fallback={null}>
      <LazyQuickEditDialog {...props} />
    </Suspense>
  )
}
