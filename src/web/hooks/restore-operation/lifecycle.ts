import {
  type BackendRestoreOperation,
  type RestoreStatusRead,
  type RestoreStatusResult,
  resolveStartupState,
  type StartupRecoveryPayload,
  startRestore
} from '../../services/backup-api.js'
import { beginRestoreFence, releaseRestoreBlock } from '../../services/lifecycle-fence.js'
import {
  ensureBackendStopListener,
  readDesktopStartupRecovery,
  readDesktopStatus,
  releaseBackendStopListener
} from './desktop.js'
import {
  makeOutcomeUnknown,
  safeClearStoredOp,
  safeReadStoredOp,
  safeWriteStoredOp,
  toStored
} from './persistence.js'
import {
  abortActive,
  cancellableSleep,
  clearPollTimer,
  commitState,
  desktopAdapter,
  isRecoverableOpenFailed,
  isStale,
  listeners,
  nextGeneration,
  now,
  STARTUP_HTTP_ATTEMPT_TIMEOUT_MS,
  STARTUP_HTTP_DEADLINE_MS,
  STARTUP_IPC_DEADLINE_MS,
  STATUS_TIMEOUT_MS,
  setStartupChecked,
  setStartupCheckGen,
  setStartupCheckInFlight,
  snapshot,
  startupChecked,
  startupCheckGen,
  startupCheckInFlight,
  timerAdapter
} from './store.js'
import {
  adoptAuthoritative,
  applyResolution,
  fetchStatusBounded,
  reconcileById
} from './workflow.js'

let onBackendStoppedRef: () => Promise<void> = async () => {}

export function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  void ensureBackendStopListener(() => {
    void onBackendStoppedRef()
  })
  return () => {
    listeners.delete(listener)
    if (listeners.size === 0) void releaseBackendStopListener()
  }
}

export async function onBackendStopped(): Promise<void> {
  const gen = nextGeneration()
  if (startupCheckGen < gen) {
    setStartupCheckInFlight(false)
    setStartupChecked(false)
  }
  clearPollTimer()
  abortActive()

  const wasChecking = snapshot.startupOutcome === 'checking'
  const op = snapshot.operation
  const stored = safeReadStoredOp()
  const operationId = op?.operationId ?? stored?.operationId ?? null

  // F8: preserve a 202-accepted confirmed backend op (starting/accepted); only mark reconciling.
  if (op && op.state === 'starting' && op.stage === 'accepted') {
    safeWriteStoredOp(op, stored?.bootId ?? snapshot.bootId)
    commitState({
      operation: op,
      reconciling: true,
      statusUnavailable: false,
      restoreReady: false,
      error: null
    })
  } else {
    commitState({ restoreReady: false })
  }

  if (!desktopAdapter.isNative()) return

  const ipcDeadline = now() + STARTUP_IPC_DEADLINE_MS
  const startupRecovery = await readDesktopStartupRecovery(ipcDeadline)
  if (isStale(gen)) return
  if (startupRecovery) {
    commitState({
      startupOutcome: 'blocked',
      startupRecovery,
      restoreReady: false,
      reconciling: false,
      statusUnavailable: false,
      error: null
    })
    return
  }

  const status = await readDesktopStatus(operationId, ipcDeadline)
  if (isStale(gen)) return
  if (status && status.kind === 'found') {
    adoptAuthoritative(status.operation, gen, {
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: status.restoreReady,
      reconcile: false
    })
    return
  }

  if (snapshot.operation === null) {
    // A2: never leave an idle shutdown in ready + restoreReady:false with no banner or Retry.
    if (status?.kind === 'not_found' && status.restoreReady) {
      commitState({
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: true,
        reconciling: false,
        statusUnavailable: false,
        error: null
      })
    } else {
      commitState({
        startupOutcome: 'blocked',
        startupRecovery: null,
        restoreReady: false,
        reconciling: false,
        statusUnavailable: false,
        error: null
      })
    }
    return
  }

  if (wasChecking) {
    commitState({
      startupOutcome: 'blocked',
      startupRecovery: null,
      restoreReady: false,
      reconciling: false,
      error: null
    })
    return
  }

  // B6: do not pollute statusUnavailable on already-settled succeeded/needs_recovery ops.
  const currentOp = snapshot.operation
  if (currentOp && (currentOp.state === 'succeeded' || currentOp.state === 'needs_recovery')) {
    commitState({
      reconciling: false,
      statusUnavailable: false,
      restoreReady: false,
      error: null
    })
    return
  }

  // F14: ensure an unsuccessful IPC lookup does not leave a tracked op permanently stalled.
  commitState({
    reconciling: false,
    statusUnavailable: true,
    restoreReady: status?.kind === 'not_found' ? status.restoreReady : false,
    error: null
  })
}

onBackendStoppedRef = onBackendStopped

export async function checkOnStartup(options?: {
  allowExistingOperation?: boolean
}): Promise<void> {
  if (startupChecked || startupCheckInFlight) return
  if (!options?.allowExistingOperation && snapshot.operation !== null) return
  const inMemoryOp = snapshot.operation
  const inMemoryBootId = snapshot.bootId
  setStartupCheckInFlight(true)
  setStartupChecked(true)
  const gen = nextGeneration()
  setStartupCheckGen(gen)
  const abortStartupStale = (): void => {
    if (startupCheckGen !== gen) return
    setStartupCheckInFlight(false)
    setStartupChecked(false)
  }
  clearPollTimer()
  abortActive()
  commitState({
    startupOutcome: 'checking',
    startupRecovery: null,
    restoreReady: false,
    bootId: null,
    statusUnavailable: false,
    reconciling: false,
    error: null
  })

  const stored =
    safeReadStoredOp() ??
    (options?.allowExistingOperation && inMemoryOp ? toStored(inMemoryOp, inMemoryBootId) : null)
  const httpDeadline = now() + STARTUP_HTTP_DEADLINE_MS
  const backoffs = [500, 1000]
  let httpResult: RestoreStatusResult | null = null
  let attempt = 0
  while (!isStale(gen)) {
    const remaining = httpDeadline - now()
    if (remaining <= 0) {
      httpResult = { kind: 'unreachable' }
      break
    }
    httpResult = await fetchStatusBounded(
      undefined,
      gen,
      Math.min(remaining, STARTUP_HTTP_ATTEMPT_TIMEOUT_MS)
    )
    if (isStale(gen) || httpResult === null) {
      abortStartupStale()
      return
    }
    if (httpResult.kind !== 'unreachable') break
    const wait = backoffs[Math.min(attempt, backoffs.length - 1)]
    attempt += 1
    const sleepMs = Math.min(wait, Math.max(0, httpDeadline - now()))
    if (sleepMs <= 0) break
    await cancellableSleep(sleepMs)
  }
  if (isStale(gen)) {
    abortStartupStale()
    return
  }
  if (httpResult === null) httpResult = { kind: 'unreachable' }

  let byIdResult: RestoreStatusResult | undefined
  let ipcResult:
    | { kind: 'startup_recovery'; payload: StartupRecoveryPayload }
    | { kind: 'status'; status: RestoreStatusRead }
    | { kind: 'unavailable' }
    | undefined

  // If no-id says none and we have stored op, do by-id HTTP lookup bounded by remaining HTTP startup deadline.
  if (httpResult.kind === 'none' && stored) {
    const remaining = httpDeadline - now()
    if (remaining <= 0) {
      byIdResult = { kind: 'unreachable' }
    } else {
      byIdResult =
        (await fetchStatusBounded(
          stored.operationId,
          gen,
          Math.min(remaining, STARTUP_HTTP_ATTEMPT_TIMEOUT_MS)
        )) ?? undefined
      if (isStale(gen)) {
        abortStartupStale()
        return
      }
    }
  }

  if (httpResult.kind === 'unreachable' && desktopAdapter.isNative()) {
    const ipcDeadline = now() + STARTUP_IPC_DEADLINE_MS
    const startupRecovery = await readDesktopStartupRecovery(ipcDeadline)
    if (isStale(gen)) {
      abortStartupStale()
      return
    }
    if (startupRecovery) {
      ipcResult = { kind: 'startup_recovery', payload: startupRecovery }
    } else {
      const opId = stored?.operationId ?? null
      const status = await readDesktopStatus(opId, ipcDeadline)
      if (isStale(gen)) {
        abortStartupStale()
        return
      }
      if (status) ipcResult = { kind: 'status', status }
      else ipcResult = { kind: 'unavailable' }
    }
  }

  const resolution = resolveStartupState(httpResult, stored, ipcResult, byIdResult)
  if (isStale(gen)) {
    abortStartupStale()
    return
  }

  if (startupCheckGen === gen) setStartupCheckInFlight(false)
  applyResolution(resolution, gen, stored)
}

export async function retryReadOnlyStatus(): Promise<void> {
  // A4: reject concurrent Retry and startup-recovery blocks at controller level.
  if (startupCheckInFlight || snapshot.reconciling || snapshot.startupRecovery !== null) return
  // A3 + B2: route all manual Retry actions through full no-ID + by-ID resolution so
  // both synthetic outcome-unknown and exhausted confirmed ops can complete fresh-boot recovery.
  setStartupChecked(false)
  setStartupCheckInFlight(false)
  await checkOnStartup({ allowExistingOperation: true })
}

export async function startRestoreFlow(filename: string, token: string): Promise<string | null> {
  const current = snapshot
  if (startupCheckInFlight || current.startupOutcome !== 'ready' || current.statusUnavailable) {
    return 'restore-not-ready'
  }
  if (current.operation?.state === 'outcome-unknown') {
    return 'restore-in-progress'
  }
  if (current.reconciling || !current.restoreReady) {
    return 'restore-not-ready'
  }
  if (
    current.operation !== null &&
    !isRecoverableOpenFailed(current.operation, current.restoreReady)
  ) {
    return 'restore-in-progress'
  }

  const operationId = crypto.randomUUID()
  const gen = nextGeneration()
  clearPollTimer()
  abortActive()

  // Synchronous pre-POST overwrite with OutcomeUnknownOperation + current bootId.
  const pending = makeOutcomeUnknown(operationId, null)
  const startBootId = snapshot.bootId
  safeWriteStoredOp(pending, startBootId)
  commitState({
    operation: pending,
    reconciling: false,
    statusUnavailable: false,
    startupOutcome: 'ready',
    startupRecovery: null,
    restoreReady: false,
    bootId: startBootId,
    error: null
  })

  // Engage the lifecycle fence synchronously BEFORE sending the restore POST so
  // no new reads or writes can start and any in-flight responses are fenced.
  beginRestoreFence()

  const result = await startRestore(filename, token, operationId, { timer: timerAdapter })
  if (isStale(gen)) return 'superseded'

  if (result.ok === true) {
    const op: BackendRestoreOperation = {
      operationId: result.operationId,
      stage: result.stage,
      state: result.state,
      candidateFilename: filename,
      preRestoreFilename: null,
      workerState: 'open',
      updatedAt: null,
      detail: null
    }
    adoptAuthoritative(op, gen)
    return null
  }

  if (result.ok === false && 'duplicate' in result && result.duplicate) {
    const unknown = makeOutcomeUnknown(operationId, 'duplicate-operation')
    safeWriteStoredOp(unknown, startBootId)
    commitState({
      operation: unknown,
      reconciling: true,
      statusUnavailable: false,
      startupOutcome: 'ready',
      error: null
    })
    void reconcileById(operationId, gen)
    return 'duplicate-operation'
  }

  if (result.ok === false && 'definite' in result && result.definite) {
    releaseRestoreBlock()
    safeClearStoredOp()
    const refreshGen = nextGeneration()
    // F5: hold restoreReady false until the read-only refresh confirms readiness.
    commitState({
      operation: null,
      reconciling: false,
      statusUnavailable: false,
      restoreReady: false,
      error: result.reason.kind
    })
    // Read-only status refresh routed through resolveStartupState() + applyResolution().
    void (async () => {
      const status = await fetchStatusBounded(undefined, refreshGen, STATUS_TIMEOUT_MS)
      if (isStale(refreshGen) || !status) return
      const resolution = resolveStartupState(status, null)
      applyResolution(resolution, refreshGen, null, { fallbackError: result.reason.kind })
    })()
    return result.reason.kind
  }

  // outcomeUnknown (network/timeout/ambiguous 202/503/5xx/invalid/mismatched duplicate id)
  const unknown = makeOutcomeUnknown(
    operationId,
    ('detail' in result ? result.detail : null) ?? result.reason.kind
  )
  safeWriteStoredOp(unknown, startBootId)
  commitState({
    operation: unknown,
    reconciling: true,
    statusUnavailable: false,
    startupOutcome: 'ready',
    error: null
  })
  void reconcileById(operationId, gen)
  return null
}
