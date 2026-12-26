import { useCallback, useEffect, useSyncExternalStore } from 'react'
import {
  checkOnStartup,
  retryReadOnlyStatus,
  startRestoreFlow,
  subscribe
} from './restore-operation/lifecycle.js'
import {
  type DesktopBridgeAdapter,
  defaultDesktopAdapter,
  getSnapshot,
  isRecoverableOpenFailed as isRecoverableOpenFailedStore,
  type RestoreOperationStore,
  resetStoreState,
  type StartupOutcome,
  setDesktopAdapter,
  setNow,
  setSnapshot,
  setStartupChecked,
  setStartupCheckInFlight,
  setTimerAdapter
} from './restore-operation/store.js'

export type { DesktopBridgeAdapter, RestoreOperationStore, StartupOutcome }
export { isRecoverableOpenFailedStore as isRecoverableOpenFailed }

export interface RestoreOperationController {
  operation: RestoreOperationStore['operation']
  unresolved: boolean
  reconciling: boolean
  statusUnavailable: boolean
  startupOutcome: StartupOutcome
  startupRecovery: RestoreOperationStore['startupRecovery']
  restoreReady: boolean
  bootId: string | null
  error: string | null
  start: (filename: string, token: string) => Promise<string | null>
  retryReadOnlyStatus: () => Promise<void>
}

export function __resetRestoreOperationForTests(adapter?: {
  timer?: {
    setTimeout: (fn: () => void, ms: number) => ReturnType<typeof globalThis.setTimeout>
    clearTimeout: (id: ReturnType<typeof globalThis.setTimeout>) => void
  }
  now?: () => number
  desktop?: Partial<DesktopBridgeAdapter>
}): void {
  resetStoreState()
  if (adapter?.timer) setTimerAdapter(adapter.timer)
  if (adapter?.now) setNow(adapter.now)
  if (adapter?.desktop) setDesktopAdapter({ ...defaultDesktopAdapter, ...adapter.desktop })
}

export function __setRestoreStartupReadyForTests(bootId = 'test-boot'): void {
  setStartupChecked(true)
  setStartupCheckInFlight(false)
  setSnapshot({
    ...getSnapshot(),
    startupOutcome: 'ready',
    restoreReady: true,
    bootId,
    startupRecovery: null
  })
}

export function useRestoreOperation(): RestoreOperationController {
  const state = useSyncExternalStore(subscribe, getSnapshot, getSnapshot)

  useEffect(() => {
    void checkOnStartup()
  }, [])

  const start = useCallback(async (filename: string, token: string): Promise<string | null> => {
    return await startRestoreFlow(filename, token)
  }, [])

  return {
    operation: state.operation,
    unresolved: state.unresolved,
    reconciling: state.reconciling,
    statusUnavailable: state.statusUnavailable,
    startupOutcome: state.startupOutcome,
    startupRecovery: state.startupRecovery,
    restoreReady: state.restoreReady,
    bootId: state.bootId,
    error: state.error,
    start,
    retryReadOnlyStatus
  }
}
