import {
  type BackendLifecycleSnapshot,
  parseBackendLifecycleSnapshot
} from '@rtwiki/shared/schemas/backend-lifecycle.js'
import { useEffect, useState } from 'react'
import { type TimerAdapter, withTimeout } from '../services/backup-api.js'
import { isNativeMode } from '../services/native-bridge.js'

export const BACKEND_LIFECYCLE_EVENT = 'backend:lifecycle'
export const BACKEND_LIFECYCLE_IPC_TIMEOUT_MS = 5_000

export interface BackendLifecycleAdapter {
  isNative: () => boolean
  invoke: (command: string) => Promise<unknown>
  listen: (event: string, handler: () => void) => Promise<() => void>
  timer: TimerAdapter
  timeoutMs: number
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
  timeoutMs: BACKEND_LIFECYCLE_IPC_TIMEOUT_MS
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
 */
export function useBackendLifecycle(): BackendLifecycleSnapshot | null {
  const [snapshot, setSnapshot] = useState<BackendLifecycleSnapshot | null>(null)

  useEffect(() => {
    const adapter = activeAdapter
    if (!adapter.isNative()) return

    let disposed = false
    let unlisten: (() => void) | null = null
    let inFlight = false
    let dirty = false
    let lastAppliedId = -1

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
        if (parsed && parsed.transitionId > lastAppliedId) {
          lastAppliedId = parsed.transitionId
          setSnapshot(parsed)
        }
      } catch {
        // Bounded IPC timeout or transient bridge error; next event reconciles.
      } finally {
        inFlight = false
        if (!disposed && dirty) {
          dirty = false
          void reconcile()
        }
      }
    }

    void reconcile()

    void adapter
      .listen(BACKEND_LIFECYCLE_EVENT, () => {
        if (!disposed) void reconcile()
      })
      .then((fn) => {
        if (disposed) {
          fn()
          return
        }
        unlisten = fn
        // Catch any transition published between initial read and listen attach.
        void reconcile()
      })
      .catch(() => {
        // Ignore listener registration failure; initial read already ran.
      })

    return () => {
      disposed = true
      if (unlisten) {
        try {
          unlisten()
        } catch {
          // ignore
        }
      }
    }
  }, [])

  return snapshot
}
