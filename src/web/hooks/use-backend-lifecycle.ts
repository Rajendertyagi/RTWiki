import {
  type BackendLifecycleSnapshot,
  parseBackendLifecycleSnapshot
} from '@rtwiki/shared/schemas/backend-lifecycle.js'
import { QueryClientContext } from '@tanstack/react-query'
import { useContext, useEffect, useState } from 'react'
import { type TimerAdapter, withTimeout } from '../services/backup-api.js'
import { isCloseQuiesced } from '../services/close-quiesce.js'
import { isRestoreBlocked } from '../services/lifecycle-fence.js'
import { isNativeMode } from '../services/native-bridge.js'
import { appQueryClient } from '../services/query-client.js'
import { subscribeWindowWake } from '../util/window-wake.js'

export const BACKEND_LIFECYCLE_EVENT = 'backend:lifecycle'
export const BACKEND_LIFECYCLE_IPC_TIMEOUT_MS = 5_000
export const BACKEND_LIFECYCLE_RETRY_DELAYS_MS = [500, 1_500, 4_000] as const

export interface BackendLifecycleAdapter {
  isNative: () => boolean
  invoke: (command: string) => Promise<unknown>
  listen: (event: string, handler: () => void) => Promise<() => void>
  timer: TimerAdapter
  timeoutMs: number
  retryDelaysMs?: readonly number[]
}

const defaultTimer: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

const defaultAdapter: BackendLifecycleAdapter = {
  isNative: isNativeMode,
  invoke: async (command) => {
    const { invoke } = await import('@tauri-apps/api/core')
    return await invoke(command)
  },
  listen: async (event, handler) => {
    const { listen } = await import('@tauri-apps/api/event')
    return await listen(event, () => handler())
  },
  timer: defaultTimer,
  timeoutMs: BACKEND_LIFECYCLE_IPC_TIMEOUT_MS,
  retryDelaysMs: BACKEND_LIFECYCLE_RETRY_DELAYS_MS
}

let activeAdapter: BackendLifecycleAdapter = defaultAdapter

export function setBackendLifecycleAdapterForTests(patch: Partial<BackendLifecycleAdapter>): void {
  activeAdapter = { ...defaultAdapter, ...patch }
}

export function resetBackendLifecycleAdapterForTests(): void {
  activeAdapter = defaultAdapter
}

/**
 * Subscribes to the authoritative Rust backend lifecycle snapshot in native
 * desktop mode.
 *
 * Uses Tauri events strictly as wake-up notifications and always pulls the
 * latest validated snapshot via bounded `get_backend_lifecycle` IPC with
 * `inFlight` + `dirty` trailing reconciliation and monotonic `transitionId`
 * ordering so out-of-order or stale IPC responses can never regress UI state.
 * Transient listener-registration or initial IPC failures recover via bounded
 * backoff and user-return (`focus` / `visibilitychange`) reconciliation without
 * continuous background polling.
 */
export function useBackendLifecycle(): BackendLifecycleSnapshot | null {
  const queryClient = useContext(QueryClientContext) ?? appQueryClient
  const [snapshot, setSnapshot] = useState<BackendLifecycleSnapshot | null>(null)

  useEffect(() => {
    const adapter = activeAdapter
    if (!adapter.isNative()) return

    const retryDelays = adapter.retryDelaysMs ?? BACKEND_LIFECYCLE_RETRY_DELAYS_MS
    let disposed = false
    let unlisten: (() => void) | null = null
    let listenInFlight = false
    let inFlight = false
    let dirty = false
    let lastAppliedId = -1
    let wasUnavailable = false
    let lastRecoveryTransitionId = -1
    let lastReconcileFailed = false
    let retryIndex = 0
    let retryTimer: ReturnType<TimerAdapter['setTimeout']> | null = null

    const clearRetryTimer = (): void => {
      if (retryTimer !== null) {
        adapter.timer.clearTimeout(retryTimer)
        retryTimer = null
      }
    }

    const isDegraded = (): boolean => unlisten === null || lastAppliedId < 0 || lastReconcileFailed

    const scheduleBoundedRetry = (): void => {
      if (disposed || retryTimer !== null || !isDegraded() || retryIndex >= retryDelays.length) {
        return
      }
      const delay = retryDelays[retryIndex]
      retryIndex += 1
      retryTimer = adapter.timer.setTimeout(() => {
        retryTimer = null
        if (disposed) return
        if (!unlisten) attachListener()
        if (lastAppliedId < 0 || lastReconcileFailed) void reconcile()
      }, delay)
    }

    const reconcile = async (): Promise<void> => {
      if (disposed) return
      if (inFlight) {
        dirty = true
        return
      }
      inFlight = true
      try {
        const raw = await withTimeout(
          adapter.invoke('get_backend_lifecycle'),
          adapter.timeoutMs,
          adapter.timer
        )
        if (disposed) return
        const parsed = parseBackendLifecycleSnapshot(raw)
        if (parsed) {
          lastReconcileFailed = false
          if (parsed.transitionId > lastAppliedId) {
            lastAppliedId = parsed.transitionId
            const isAvailable = parsed.state === 'running' && parsed.serverAvailable
            if (!isAvailable) {
              wasUnavailable = true
            } else if (wasUnavailable && parsed.transitionId !== lastRecoveryTransitionId) {
              wasUnavailable = false
              lastRecoveryTransitionId = parsed.transitionId
              if (!isCloseQuiesced() && !isRestoreBlocked()) {
                void queryClient.invalidateQueries({ refetchType: 'active' })
              }
            }
            setSnapshot(parsed)
          }
          if (!isDegraded()) {
            retryIndex = 0
            clearRetryTimer()
          }
        } else {
          lastReconcileFailed = true
          scheduleBoundedRetry()
        }
      } catch {
        if (!disposed) {
          lastReconcileFailed = true
          scheduleBoundedRetry()
        }
      } finally {
        inFlight = false
        if (!disposed && dirty) {
          dirty = false
          void reconcile()
        }
      }
    }

    const attachListener = (): void => {
      if (disposed || unlisten || listenInFlight) return
      listenInFlight = true
      void adapter
        .listen(BACKEND_LIFECYCLE_EVENT, () => {
          if (!disposed) void reconcile()
        })
        .then((fn) => {
          listenInFlight = false
          if (disposed) {
            try {
              fn()
            } catch {
              // Ignore unlisten errors on disposed hook.
            }
            return
          }
          unlisten = fn
          if (!isDegraded()) {
            retryIndex = 0
            clearRetryTimer()
          }
          // Catch any transition published between initial read and listen attach.
          void reconcile()
        })
        .catch(() => {
          listenInFlight = false
          if (!disposed) {
            scheduleBoundedRetry()
          }
        })
    }

    const recoverOnUserReturn = (): void => {
      if (disposed || !isDegraded()) return
      retryIndex = 0
      clearRetryTimer()
      if (!unlisten) attachListener()
      void reconcile()
    }

    void reconcile()
    attachListener()

    const unsubscribeWake = subscribeWindowWake(recoverOnUserReturn)

    return () => {
      disposed = true
      clearRetryTimer()
      unsubscribeWake()
      if (unlisten) {
        try {
          unlisten()
        } catch {
          // ignore
        }
      }
    }
  }, [queryClient])

  return snapshot
}
