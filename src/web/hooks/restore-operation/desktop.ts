import { parseBackendLifecycleSnapshot } from '@rtwiki/shared/schemas/backend-lifecycle.js'
import {
  parseRestoreStatusRead,
  parseStartupRecoveryPayload,
  type RestoreStatusRead,
  type StartupRecoveryPayload,
  withTimeout
} from '../../services/backup-api.js'
import {
  backendStopListenPromise,
  backendStopUnlisten,
  bumpListenerEpoch,
  desktopAdapter,
  listenerEpoch,
  listeners,
  now,
  setBackendStopListenPromise,
  setBackendStopUnlisten,
  timerAdapter
} from './store.js'

export async function ensureBackendStopListener(onStop: () => void): Promise<void> {
  if (
    !desktopAdapter.isNative() ||
    listeners.size === 0 ||
    backendStopUnlisten ||
    backendStopListenPromise
  )
    return
  const epoch = listenerEpoch
  setBackendStopListenPromise(
    (async () => {
      try {
        const unlisten = await desktopAdapter.listen('backend:lifecycle', (event) => {
          const parsed = parseBackendLifecycleSnapshot(event?.payload)
          if (parsed && parsed.state !== 'stopped' && parsed.state !== 'failed') {
            return
          }
          void onStop()
        })
        if (listeners.size === 0 || epoch !== listenerEpoch) {
          unlisten()
          return
        }
        setBackendStopUnlisten(unlisten)
      } catch {
        // ignore
      } finally {
        setBackendStopListenPromise(null)
        if (epoch !== listenerEpoch && listeners.size > 0 && !backendStopUnlisten) {
          void ensureBackendStopListener(onStop)
        }
      }
    })()
  )
  await backendStopListenPromise
}

export async function releaseBackendStopListener(): Promise<void> {
  bumpListenerEpoch()
  const unlisten = backendStopUnlisten
  setBackendStopUnlisten(null)
  if (unlisten) {
    try {
      unlisten()
    } catch {
      // ignore
    }
  }
}

async function invokeDesktop(command: string, args?: Record<string, unknown>): Promise<unknown> {
  return await desktopAdapter.invoke(command, args)
}

export async function readDesktopStartupRecovery(
  deadlineMs: number
): Promise<StartupRecoveryPayload | null> {
  try {
    const timeoutMs = deadlineMs - now()
    if (timeoutMs <= 0) return null
    const raw = await withTimeout(
      invokeDesktop('get_startup_recovery_status'),
      timeoutMs,
      timerAdapter
    )
    return parseStartupRecoveryPayload(raw)
  } catch {
    return null
  }
}

export async function readDesktopStatus(
  operationId: string | null,
  deadlineMs: number
): Promise<RestoreStatusRead | null> {
  try {
    const timeoutMs = deadlineMs - now()
    if (timeoutMs <= 0) return null
    const raw = await withTimeout(
      invokeDesktop('get_restore_status', operationId ? { operationId } : {}),
      timeoutMs,
      timerAdapter
    )
    return parseRestoreStatusRead(raw, operationId ?? undefined)
  } catch {
    return null
  }
}
