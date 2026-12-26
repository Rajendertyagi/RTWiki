import {
  type RestoreOperation,
  type RestoreStatusRead,
  type RestoreStatusResult,
  rehydrateStoredOp,
  type StartupRecoveryPayload,
  type StoredRestoreOperation
} from './restore-contract.js'

export type StartupHttpResult = RestoreStatusResult

export type StartupIpcResult =
  | { kind: 'startup_recovery'; payload: StartupRecoveryPayload }
  | { kind: 'status'; status: RestoreStatusRead }
  | { kind: 'unavailable' }

export interface StartupResolution {
  startupOutcome: 'ready' | 'blocked'
  operation: RestoreOperation | null
  operationConfirmed: boolean
  startupRecovery: StartupRecoveryPayload | null
  restoreReady: boolean
  bootId: string | null
  clearSessionStorage: boolean
  shouldReconcileById: boolean
}

function toRestoreFromStatusRead(status: RestoreStatusRead): RestoreOperation | null {
  if (status.kind !== 'found') return null
  return status.operation
}

function resolveUnknownStatus(
  res: { restoreReady: boolean; bootId: string },
  storedOp: StoredRestoreOperation | null,
  noId?: { restoreReady: boolean; bootId: string }
): StartupResolution {
  if (storedOp === null) {
    return {
      startupOutcome: res.restoreReady ? 'ready' : 'blocked',
      operation: null,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: res.restoreReady,
      bootId: res.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  const isSettledStored = storedOp.state === 'succeeded' || storedOp.state === 'failed'
  if (isSettledStored) {
    return {
      startupOutcome: res.restoreReady ? 'ready' : 'blocked',
      operation: null,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: res.restoreReady,
      bootId: res.bootId,
      clearSessionStorage: res.restoreReady,
      shouldReconcileById: false
    }
  }
  const noIdConsistent = noId === undefined || (noId.restoreReady && noId.bootId === res.bootId)
  const isFreshBoot =
    res.restoreReady &&
    noIdConsistent &&
    storedOp.bootId !== null &&
    storedOp.bootId !== res.bootId &&
    storedOp.state !== 'needs_recovery'
  if (isFreshBoot) {
    return {
      startupOutcome: 'ready',
      operation: null,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: true,
      bootId: res.bootId,
      clearSessionStorage: true,
      shouldReconcileById: false
    }
  }
  if (storedOp.state === 'needs_recovery') {
    return {
      startupOutcome: 'ready',
      operation: rehydrateStoredOp(storedOp),
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: res.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  return {
    startupOutcome: 'ready',
    operation: {
      operationId: storedOp.operationId,
      stage: 'unknown',
      state: 'outcome-unknown',
      candidateFilename: null,
      preRestoreFilename: null,
      workerState: 'unknown',
      updatedAt: null,
      detail: storedOp.detail
    },
    operationConfirmed: false,
    startupRecovery: null,
    restoreReady: res.restoreReady,
    bootId: res.bootId,
    clearSessionStorage: false,
    shouldReconcileById: true
  }
}

export function resolveStartupState(
  httpResult: StartupHttpResult,
  storedOp: StoredRestoreOperation | null,
  ipcResult?: StartupIpcResult,
  byIdResult?: RestoreStatusResult
): StartupResolution {
  if (httpResult.kind === 'found') {
    return {
      startupOutcome: 'ready',
      operation: httpResult.operation,
      operationConfirmed: true,
      startupRecovery: null,
      restoreReady: httpResult.restoreReady,
      bootId: httpResult.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }

  if (httpResult.kind === 'none') {
    if (storedOp === null) {
      return {
        startupOutcome: httpResult.restoreReady ? 'ready' : 'blocked',
        operation: null,
        operationConfirmed: false,
        startupRecovery: null,
        restoreReady: httpResult.restoreReady,
        bootId: httpResult.bootId,
        clearSessionStorage: false,
        shouldReconcileById: false
      }
    }
    // Stored op exists: caller should pass byIdResult (by-id status lookup).
    const byId = byIdResult
    if (!byId) {
      // Caller did not perform by-id check yet; signal reconcile needed.
      return {
        startupOutcome: 'blocked',
        operation: rehydrateStoredOp(storedOp),
        operationConfirmed: false,
        startupRecovery: null,
        restoreReady: false,
        bootId: httpResult.bootId,
        clearSessionStorage: false,
        shouldReconcileById: true
      }
    }
    if (byId.kind === 'found') {
      const op = byId.operation
      const opReady = byId.restoreReady
      const terminal = op.state === 'succeeded' || op.state === 'failed'
      const isSettledStored = storedOp.state === 'succeeded' || storedOp.state === 'failed'
      if (terminal && isSettledStored) {
        // Already-settled stored op confirmed terminal by ID: clear only when opReady true.
        return {
          startupOutcome: opReady ? 'ready' : 'blocked',
          operation: null,
          operationConfirmed: false,
          startupRecovery: null,
          restoreReady: opReady,
          bootId: byId.bootId,
          clearSessionStorage: opReady,
          shouldReconcileById: false
        }
      }
      // Unresolved stored op resolved to terminal, or active/needs_recovery: adopt, do not clear.
      return {
        startupOutcome: 'ready',
        operation: op,
        operationConfirmed: true,
        startupRecovery: null,
        restoreReady: opReady,
        bootId: byId.bootId,
        clearSessionStorage: false,
        shouldReconcileById: false
      }
    }
    if (byId.kind === 'unknown') {
      return resolveUnknownStatus(byId, storedOp, httpResult)
    }
    // byId unavailable/unreachable/invalid
    return {
      startupOutcome: 'blocked',
      operation:
        storedOp.state === 'succeeded' || storedOp.state === 'failed'
          ? null
          : rehydrateStoredOp(storedOp),
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: httpResult.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }

  const unsettledStoredOp =
    storedOp !== null && storedOp.state !== 'succeeded' && storedOp.state !== 'failed'
      ? rehydrateStoredOp(storedOp)
      : null

  if (httpResult.kind === 'unavailable' || httpResult.kind === 'invalid') {
    return {
      startupOutcome: 'blocked',
      operation: unsettledStoredOp,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: storedOp?.bootId ?? null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }

  if (httpResult.kind === 'unknown') {
    return resolveUnknownStatus(httpResult, storedOp)
  }

  // unreachable
  if (ipcResult?.kind === 'startup_recovery') {
    return {
      startupOutcome: 'blocked',
      operation: null,
      operationConfirmed: false,
      startupRecovery: ipcResult.payload,
      restoreReady: false,
      bootId: null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  if (ipcResult?.kind === 'status' && ipcResult.status.kind === 'found') {
    return {
      startupOutcome: 'ready',
      operation: toRestoreFromStatusRead(ipcResult.status),
      operationConfirmed: true,
      startupRecovery: null,
      restoreReady: ipcResult.status.restoreReady,
      bootId: storedOp?.bootId ?? null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  if (ipcResult?.kind === 'status' || ipcResult?.kind === 'unavailable') {
    return {
      startupOutcome: 'blocked',
      operation: unsettledStoredOp,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: storedOp?.bootId ?? null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  // browser mode or no ipc
  return {
    startupOutcome: 'blocked',
    operation: storedOp ? rehydrateStoredOp(storedOp) : null,
    operationConfirmed: false,
    startupRecovery: null,
    restoreReady: false,
    bootId: storedOp?.bootId ?? null,
    clearSessionStorage: false,
    shouldReconcileById: false
  }
}
