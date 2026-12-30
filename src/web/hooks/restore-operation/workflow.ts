import {
  type BackendRestoreOperation,
  fetchRestoreStatus,
  type RestoreOperation,
  type RestoreStatusResult,
  type StartupRecoveryPayload,
  type StartupResolution,
  type StoredRestoreOperation
} from '../../services/backup-api.js'
import {
  beginRestoreFence,
  completeRestoreFence,
  isRestoreBlocked
} from '../../services/lifecycle-fence.js'
import { readDesktopStartupRecovery, readDesktopStatus } from './desktop.js'
import {
  makeOutcomeUnknown,
  safeClearStoredOp,
  safeReadStoredOp,
  safeWriteStoredOp
} from './persistence.js'
import {
  activeAbort,
  cancellableSleep,
  clearPollTimer,
  commitState,
  desktopAdapter,
  generation,
  isActive,
  isStale,
  isTerminalState,
  now,
  POLL_INTERVAL_MS,
  RECONCILE_BACKOFF_MS,
  STARTUP_IPC_DEADLINE_MS,
  STATUS_TIMEOUT_MS,
  type StartupOutcome,
  schedulePoll,
  setActiveAbort,
  snapshot,
  timerAdapter
} from './store.js'
export function canAcceptAuthoritative(op: RestoreOperation): boolean {
  const current = snapshot.operation
  if (current === null) return true
  if (current.operationId !== op.operationId) return false
  // Never let synthetic outcome-unknown overwrite confirmed backend op.
  if (op.state === 'outcome-unknown' && current.state !== 'outcome-unknown') return false
  return true
}

export function adoptAuthoritative(
  op: BackendRestoreOperation,
  gen: number,
  opts?: {
    stopPolling?: boolean
    reconcile?: boolean
    restoreReady?: boolean
    bootId?: string | null
    startupOutcome?: StartupOutcome
    startupRecovery?: StartupRecoveryPayload | null
  }
): void {
  if (isStale(gen)) return
  if (!canAcceptAuthoritative(op)) return
  const terminal = isTerminalState(op.state)
  // B4: when IPC found omits bootId (e.g. during checking when snapshot.bootId is null), preserve stored bootId.
  const nextBootId =
    opts && 'bootId' in opts
      ? (opts.bootId ?? null)
      : (safeReadStoredOp()?.bootId ?? snapshot.bootId)
  safeWriteStoredOp(op, nextBootId)
  commitState({
    operation: op,
    reconciling: opts?.reconcile ?? false,
    statusUnavailable: false,
    startupOutcome: opts?.startupOutcome ?? 'ready',
    ...(opts && 'startupRecovery' in opts ? { startupRecovery: opts.startupRecovery ?? null } : {}),
    ...(opts && 'restoreReady' in opts ? { restoreReady: opts.restoreReady } : {}),
    bootId: nextBootId,
    error: op.state === 'failed' ? 'restore-failed' : null
  })
  if (terminal) {
    clearPollTimer()
    if (op.state === 'succeeded' || op.state === 'failed') {
      completeRestoreFence()
    }
  } else if (isActive(op)) {
    if (!isRestoreBlocked()) {
      beginRestoreFence()
    }
    if (!opts?.stopPolling) {
      schedulePoll(POLL_INTERVAL_MS, (g) => {
        void poll(g)
      })
    }
  }
}

export function adoptOutcomeUnknown(
  operationId: string,
  gen: number,
  detail: string | null,
  opts?: {
    reconcile?: boolean
    restoreReady?: boolean
    bootId?: string | null
    startupOutcome?: StartupOutcome
    error?: string | null
  }
): void {
  if (isStale(gen)) return
  const current = snapshot.operation
  if (current && current.operationId === operationId && current.state !== 'outcome-unknown') {
    // Never overwrite a confirmed backend op with synthetic outcome-unknown.
    return
  }
  const unknown = makeOutcomeUnknown(operationId, detail)
  // A1 + B1: preserve original stored bootId (including null) across unconfirmed reconciliation.
  const stored = safeReadStoredOp()
  const preservedBootId = stored !== null ? stored.bootId : snapshot.bootId
  safeWriteStoredOp(unknown, preservedBootId)
  commitState({
    operation: unknown,
    reconciling: opts?.reconcile ?? false,
    statusUnavailable: false,
    ...(opts?.startupOutcome !== undefined ? { startupOutcome: opts.startupOutcome } : {}),
    ...(opts?.restoreReady !== undefined ? { restoreReady: opts.restoreReady } : {}),
    ...(opts && 'bootId' in opts ? { bootId: opts.bootId ?? null } : {}),
    error: opts?.error ?? null
  })
}

/**
 * Single owner for applying a StartupResolution across checkOnStartup(),
 * definite-refusal refresh in start(), and manual fresh-boot recovery in retryReadOnlyStatus().
 */
export function applyResolution(
  resolution: StartupResolution,
  gen: number,
  stored: StoredRestoreOperation | null,
  opts?: { fallbackError?: string | null }
): void {
  if (isStale(gen)) return

  if (resolution.clearSessionStorage) {
    safeClearStoredOp()
  } else if (resolution.operation !== null) {
    // A1 + B1 + B5: only backend-confirmed ops may update stored bootId; unconfirmed ops preserve stored.bootId (including null).
    const persistedBootId = resolution.operationConfirmed
      ? (resolution.bootId ?? stored?.bootId ?? null)
      : stored !== null
        ? stored.bootId
        : resolution.bootId
    safeWriteStoredOp(resolution.operation, persistedBootId)
  }

  const nextError =
    resolution.operation?.state === 'failed'
      ? 'restore-failed'
      : resolution.operation === null
        ? (opts?.fallbackError ?? null)
        : null

  commitState({
    operation: resolution.operation,
    reconciling: resolution.shouldReconcileById,
    statusUnavailable: false,
    startupOutcome: resolution.startupOutcome,
    startupRecovery: resolution.startupRecovery,
    restoreReady: resolution.restoreReady,
    bootId: resolution.bootId,
    error: nextError
  })

  if (resolution.shouldReconcileById && resolution.operation) {
    if (!isRestoreBlocked()) {
      beginRestoreFence()
    }
    void reconcileById(resolution.operation.operationId, gen)
  } else if (
    resolution.startupOutcome === 'ready' &&
    resolution.operation &&
    isActive(resolution.operation)
  ) {
    if (!isRestoreBlocked()) {
      beginRestoreFence()
    }
    // B3: only schedule active polling when startup resolution is ready, never on blocked rehydrated storage.
    schedulePoll(POLL_INTERVAL_MS, (g) => {
      void poll(g)
    })
  } else {
    clearPollTimer()
    if (
      isRestoreBlocked() &&
      resolution.startupOutcome === 'ready' &&
      (resolution.operation === null ||
        resolution.operation.state === 'succeeded' ||
        resolution.operation.state === 'failed')
    ) {
      completeRestoreFence()
    }
  }
}

export async function fetchStatusBounded(
  operationId: string | undefined,
  gen: number,
  timeoutMs: number
): Promise<RestoreStatusResult | null> {
  if (isStale(gen)) return null
  const controller = new AbortController()
  setActiveAbort(controller)
  try {
    const result = await fetchRestoreStatus(operationId, {
      timeoutMs,
      signal: controller.signal,
      timer: timerAdapter
    })
    if (isStale(gen)) return null
    return result
  } finally {
    if (activeAbort === controller) setActiveAbort(null)
  }
}

export async function reconcileById(operationId: string, gen: number): Promise<void> {
  for (let attempt = 0; attempt < RECONCILE_BACKOFF_MS.length; attempt++) {
    if (isStale(gen)) return
    const delay = RECONCILE_BACKOFF_MS[attempt]
    await cancellableSleep(delay)
    if (isStale(gen)) return
    const result = await fetchStatusBounded(operationId, gen, STATUS_TIMEOUT_MS)
    if (isStale(gen) || result === null) return
    if (result.kind === 'found') {
      adoptAuthoritative(result.operation, gen, {
        restoreReady: result.restoreReady,
        bootId: result.bootId
      })
      return
    }
    if (result.kind === 'unknown') {
      const stored = safeReadStoredOp()
      const current = snapshot.operation
      const opId = current?.operationId ?? stored?.operationId ?? operationId
      if (current && current.state !== 'outcome-unknown') {
        // F3: never overwrite a confirmed backend operation with synthetic outcome-unknown.
        commitState({
          operation: current,
          reconciling: true,
          statusUnavailable: false,
          restoreReady: result.restoreReady,
          bootId: result.bootId,
          error: null
        })
        continue
      }
      // F4 + A1: do not clear on a single by-ID response, and preserve original stored bootId.
      adoptOutcomeUnknown(opId, gen, current?.detail ?? null, {
        reconcile: true,
        restoreReady: result.restoreReady,
        bootId: result.bootId
      })
      continue
    }
    if (result.kind === 'none') {
      commitState({ restoreReady: result.restoreReady, bootId: result.bootId })
      // keep trying; no-id none is ambiguous during reconcile
      continue
    }
    if (result.kind === 'invalid') {
      // invalid payload: stop reconciliation per spec
      break
    }
    if (result.kind === 'unavailable' || result.kind === 'unreachable') {
      if (result.kind === 'unreachable' && desktopAdapter.isNative()) {
        const ipcDeadline = now() + STARTUP_IPC_DEADLINE_MS
        const recovery = await readDesktopStartupRecovery(ipcDeadline)
        if (isStale(gen)) return
        if (recovery) {
          commitState({
            startupOutcome: 'blocked',
            startupRecovery: recovery,
            restoreReady: false,
            reconciling: false,
            statusUnavailable: false,
            error: null
          })
          return
        }
        const ipcStatus = await readDesktopStatus(operationId, ipcDeadline)
        if (isStale(gen)) return
        if (ipcStatus && ipcStatus.kind === 'found') {
          adoptAuthoritative(ipcStatus.operation, gen, {
            restoreReady: ipcStatus.restoreReady
          })
          return
        }
      }
    }
  }

  if (isStale(gen)) return
  const current = snapshot.operation
  if (current && current.state !== 'outcome-unknown') {
    // Preserve confirmed backend operation and surface statusUnavailable with Retry.
    commitState({
      operation: current,
      reconciling: false,
      statusUnavailable: true,
      restoreReady: false,
      error: null
    })
    return
  }
  commitState({
    operation: current ?? makeOutcomeUnknown(operationId, null),
    reconciling: false,
    statusUnavailable: false,
    error: null
  })
}

export async function poll(gen = generation): Promise<void> {
  if (isStale(gen)) return
  const op = snapshot.operation
  if (op === null || !isActive(op)) return
  const result = await fetchStatusBounded(op.operationId, gen, STATUS_TIMEOUT_MS)
  if (isStale(gen) || result === null) return
  if (result.kind === 'found') {
    // adoptAuthoritative schedules the next poll once when active.
    adoptAuthoritative(result.operation, gen, {
      restoreReady: result.restoreReady,
      bootId: result.bootId
    })
    return
  }
  if (result.kind === 'unknown' || result.kind === 'none') {
    // F3: preserve confirmed backend op while reconciling; never downgrade it to synthetic outcome-unknown.
    commitState({
      operation: op,
      reconciling: true,
      statusUnavailable: false,
      restoreReady: result.restoreReady,
      bootId: result.bootId,
      error: null
    })
    void reconcileById(op.operationId, gen)
    return
  }
  if (result.kind === 'unavailable' || result.kind === 'unreachable') {
    // Transient/unavailable: preserve confirmed op and run bounded backoff reconciliation.
    commitState({
      operation: op,
      reconciling: true,
      statusUnavailable: false,
      restoreReady: false,
      error: null
    })
    void reconcileById(op.operationId, gen)
    return
  }
  if (result.kind === 'invalid') {
    // Invalid payload: stop immediately, preserve confirmed op, surface statusUnavailable.
    commitState({
      operation: op,
      reconciling: false,
      statusUnavailable: true,
      restoreReady: false,
      error: null
    })
    return
  }
}
