import { useCallback, useEffect, useSyncExternalStore } from 'react'
import { z } from 'zod'
import {
  fetchRestoreStatus,
  parseRestoreStatusRead,
  parseStartupRecoveryPayload,
  rehydrateStoredOp,
  resolveStartupState,
  STAGE_STATE_ALLOWED,
  startRestore,
  withTimeout,
  type BackendRestoreOperation,
  type OutcomeUnknownOperation,
  type RestoreOperation,
  type RestoreStatusRead,
  type RestoreStatusResult,
  type StartupRecoveryPayload,
  type StoredRestoreOperation,
  type TimerAdapter
} from '../services/backup-api.js'
import { isNativeMode } from '../services/native-bridge.js'

const STORAGE_KEY = 'rtwiki.restore.operation.v1'
const POLL_INTERVAL_MS = 500
const STATUS_TIMEOUT_MS = 5_000
const STARTUP_HTTP_DEADLINE_MS = 5_000
const STARTUP_IPC_DEADLINE_MS = 5_000
const STARTUP_HTTP_ATTEMPT_TIMEOUT_MS = 2_500
const RECONCILE_BACKOFF_MS = [500, 1000, 2000, 4000, 4000, 4000] as const

type StartupOutcome = 'checking' | 'ready' | 'blocked'

interface RestoreOperationStore {
  operation: RestoreOperation | null
  unresolved: boolean
  reconciling: boolean
  statusUnavailable: boolean
  startupOutcome: StartupOutcome
  startupRecovery: StartupRecoveryPayload | null
  restoreReady: boolean
  bootId: string | null
  error: string | null
}

const INITIAL: RestoreOperationStore = {
  operation: null,
  unresolved: false,
  reconciling: false,
  statusUnavailable: false,
  startupOutcome: 'checking',
  startupRecovery: null,
  restoreReady: false,
  bootId: null,
  error: null
}

const StoredRestoreOperationSchema = z
  .strictObject({
    operationId: z.string().min(1),
    state: z.enum(['starting', 'running', 'succeeded', 'failed', 'needs_recovery', 'outcome-unknown']),
    stage: z.enum([
      'accepted',
      'validating',
      'waiting_for_backup',
      'closing_database',
      'preserving_live_database',
      'copying_candidate',
      'committing',
      'succeeded',
      'rolling_back',
      'failed',
      'needs_recovery',
      'unknown'
    ]),
    workerState: z.enum(['open', 'closed', 'reopened', 'unknown']),
    detail: z.string().nullable(),
    bootId: z.string().min(1).nullable()
  })
  .refine(
    (value) => {
      if (value.state === 'outcome-unknown' || value.stage === 'unknown') {
        return value.state === 'outcome-unknown' && value.stage === 'unknown'
      }
      return STAGE_STATE_ALLOWED[value.stage].includes(value.state)
    },
    { message: 'stored restore stage/state mismatch' }
  )

function nowMs(): number {
  return Date.now()
}

const defaultTimerAdapter: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

let timerAdapter: TimerAdapter = defaultTimerAdapter
let now: () => number = nowMs

let snapshot: RestoreOperationStore = INITIAL
const listeners = new Set<() => void>()
let generation = 0
let listenerEpoch = 0
let pollTimer: ReturnType<typeof globalThis.setTimeout> | null = null
let cancelSleep: (() => void) | null = null
let activeAbort: AbortController | null = null
let startupChecked = false
let startupCheckInFlight = false
let startupCheckGen = 0
let backendStopUnlisten: (() => void) | null = null
let backendStopListenPromise: Promise<void> | null = null

function emit(): void {
  for (const listener of listeners) listener()
}

function publish(next: RestoreOperationStore): void {
  snapshot = next
  emit()
}

function update(patch: Partial<RestoreOperationStore>): void {
  snapshot = { ...snapshot, ...patch }
  emit()
}

function getSnapshot(): RestoreOperationStore {
  return snapshot
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  void ensureBackendStopListener()
  return () => {
    listeners.delete(listener)
    if (listeners.size === 0) {
      void releaseBackendStopListener()
    }
  }
}

function isActive(op: RestoreOperation | null): boolean {
  return op !== null && (op.state === 'starting' || op.state === 'running')
}

function isTerminalState(state: string): boolean {
  return state === 'succeeded' || state === 'failed' || state === 'needs_recovery'
}

export function isRestoreActive(operation: RestoreOperation | null): boolean {
  return isActive(operation)
}

export function isRecoverableOpenFailed(
  operation: RestoreOperation | null,
  restoreReady: boolean
): boolean {
  return (
    operation !== null &&
    operation.state === 'failed' &&
    (operation.workerState === 'open' || operation.workerState === 'reopened') &&
    restoreReady === true
  )
}

function isUnresolved(op: RestoreOperation | null): boolean {
  if (op === null) return false
  return op.state !== 'succeeded' && op.state !== 'failed'
}

function clearPollTimer(): void {
  if (pollTimer !== null) {
    timerAdapter.clearTimeout(pollTimer)
    pollTimer = null
  }
  if (cancelSleep !== null) {
    const resolve = cancelSleep
    cancelSleep = null
    resolve()
  }
}

function cancellableSleep(ms: number): Promise<void> {
  clearPollTimer()
  return new Promise<void>((resolve) => {
    cancelSleep = resolve
    pollTimer = timerAdapter.setTimeout(() => {
      pollTimer = null
      if (cancelSleep === resolve) cancelSleep = null
      resolve()
    }, ms)
  })
}

function abortActive(): void {
  if (activeAbort) {
    activeAbort.abort()
    activeAbort = null
  }
}

function safeReadStoredOp(): StoredRestoreOperation | null {
  try {
    const raw = globalThis.sessionStorage?.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = StoredRestoreOperationSchema.safeParse(JSON.parse(raw))
    if (!parsed.success) {
      globalThis.sessionStorage?.removeItem(STORAGE_KEY)
      return null
    }
    return parsed.data
  } catch {
    try {
      globalThis.sessionStorage?.removeItem(STORAGE_KEY)
    } catch {
      // ignore
    }
    return null
  }
}

function toStored(op: RestoreOperation, bootId: string | null): StoredRestoreOperation {
  return {
    operationId: op.operationId,
    state: op.state,
    stage: op.stage,
    workerState: op.workerState,
    detail: op.detail,
    bootId
  }
}

function safeWriteStoredOp(op: RestoreOperation, bootId: string | null): void {
  try {
    globalThis.sessionStorage?.setItem(STORAGE_KEY, JSON.stringify(toStored(op, bootId)))
  } catch {
    // degrade gracefully
  }
}

function safeClearStoredOp(): void {
  try {
    globalThis.sessionStorage?.removeItem(STORAGE_KEY)
  } catch {
    // degrade gracefully
  }
}

function makeOutcomeUnknown(operationId: string, detail: string | null): OutcomeUnknownOperation {
  return {
    operationId,
    stage: 'unknown',
    state: 'outcome-unknown',
    candidateFilename: null,
    preRestoreFilename: null,
    workerState: 'unknown',
    updatedAt: null,
    detail
  }
}

function nextGeneration(): number {
  generation += 1
  return generation
}

function isStale(gen: number): boolean {
  return gen !== generation
}

function publishOperation(
  op: RestoreOperation | null,
  patch: Partial<RestoreOperationStore> = {}
): void {
  const unresolved = isUnresolved(op)
  publish({
    ...snapshot,
    operation: op,
    unresolved,
    reconciling: patch.reconciling ?? snapshot.reconciling,
    statusUnavailable: patch.statusUnavailable ?? snapshot.statusUnavailable,
    startupOutcome: patch.startupOutcome ?? snapshot.startupOutcome,
    startupRecovery: 'startupRecovery' in patch ? patch.startupRecovery ?? null : snapshot.startupRecovery,
    restoreReady: patch.restoreReady ?? snapshot.restoreReady,
    bootId: 'bootId' in patch ? patch.bootId ?? null : snapshot.bootId,
    error: patch.error ?? null
  })
}

async function ensureBackendStopListener(): Promise<void> {
  if (!isNativeMode() || listeners.size === 0 || backendStopUnlisten || backendStopListenPromise) return
  const epoch = listenerEpoch
  backendStopListenPromise = (async () => {
    try {
      const { listen } = await import('@tauri-apps/api/event')
      if (listeners.size === 0 || epoch !== listenerEpoch) return
      const unlisten = await listen('backend:stopped', () => {
        void onBackendStopped()
      })
      if (listeners.size === 0 || epoch !== listenerEpoch) {
        unlisten()
        return
      }
      backendStopUnlisten = unlisten
    } catch {
      // ignore
    } finally {
      backendStopListenPromise = null
      if (epoch !== listenerEpoch && listeners.size > 0 && !backendStopUnlisten) {
        void ensureBackendStopListener()
      }
    }
  })()
  await backendStopListenPromise
}

async function releaseBackendStopListener(): Promise<void> {
  listenerEpoch += 1
  const unlisten = backendStopUnlisten
  backendStopUnlisten = null
  if (unlisten) {
    try {
      unlisten()
    } catch {
      // ignore
    }
  }
}

async function invokeDesktop<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core')
  return await invoke<T>(command, args)
}

async function readDesktopStartupRecovery(deadlineMs: number): Promise<StartupRecoveryPayload | null> {
  const remaining = Math.max(0, deadlineMs - now())
  if (remaining === 0) return null
  try {
    const raw = await withTimeout(invokeDesktop<unknown>('get_startup_recovery_status'), remaining, timerAdapter)
    return parseStartupRecoveryPayload(raw)
  } catch {
    return null
  }
}

async function readDesktopStatus(
  operationId: string | null,
  deadlineMs: number
): Promise<RestoreStatusRead | null> {
  const remaining = Math.max(0, deadlineMs - now())
  if (remaining === 0) return null
  try {
    const raw = await withTimeout(
      invokeDesktop<unknown>('get_restore_status', { operationId }),
      remaining,
      timerAdapter
    )
    return parseRestoreStatusRead(raw, operationId ?? undefined)
  } catch {
    return null
  }
}

function schedulePoll(delayMs: number): void {
  clearPollTimer()
  pollTimer = timerAdapter.setTimeout(() => {
    pollTimer = null
    void poll()
  }, delayMs)
}

function canAcceptAuthoritative(op: RestoreOperation): boolean {
  const current = snapshot.operation
  if (current === null) return true
  if (current.operationId !== op.operationId) return false
  // Never let synthetic outcome-unknown overwrite confirmed backend op.
  if (op.state === 'outcome-unknown' && current.state !== 'outcome-unknown') return false
  return true
}

function adoptAuthoritative(
  op: BackendRestoreOperation,
  gen: number,
  opts?: { stopPolling?: boolean; reconcile?: boolean; bootId?: string | null }
): void {
  if (isStale(gen)) return
  if (!canAcceptAuthoritative(op)) return
  const terminal = isTerminalState(op.state)
  const bootId = opts?.bootId ?? snapshot.bootId
  if (opts?.bootId !== undefined) update({ bootId: opts.bootId })
  safeWriteStoredOp(op, bootId)
  publishOperation(op, {
    reconciling: opts?.reconcile ?? false,
    statusUnavailable: false,
    startupOutcome: 'ready',
    error: op.state === 'failed' ? 'restore-failed' : null
  })
  if (!opts?.stopPolling && isActive(op)) schedulePoll(POLL_INTERVAL_MS)
  if (terminal) clearPollTimer()
}

function adoptOutcomeUnknown(operationId: string, gen: number, detail: string | null, opts?: { reconcile?: boolean; error?: string | null }): void {
  if (isStale(gen)) return
  const current = snapshot.operation
  if (current && current.operationId === operationId && current.state !== 'outcome-unknown') {
    // do not overwrite confirmed backend op
    return
  }
  const unknown = makeOutcomeUnknown(operationId, detail)
  safeWriteStoredOp(unknown, snapshot.bootId)
  publishOperation(unknown, {
    reconciling: opts?.reconcile ?? false,
    statusUnavailable: false,
    error: opts?.error ?? null
  })
}

async function fetchStatusBounded(operationId: string | undefined, gen: number, timeoutMs: number): Promise<RestoreStatusResult | null> {
  if (isStale(gen)) return null
  const controller = new AbortController()
  activeAbort = controller
  try {
    const result = await fetchRestoreStatus(operationId, { timeoutMs, signal: controller.signal, timer: timerAdapter })
    if (isStale(gen)) return null
    return result
  } finally {
    if (activeAbort === controller) activeAbort = null
  }
}

async function reconcileById(operationId: string, gen: number): Promise<void> {
  for (let attempt = 0; attempt < RECONCILE_BACKOFF_MS.length; attempt++) {
    if (isStale(gen)) return
    const delay = RECONCILE_BACKOFF_MS[attempt]
    await cancellableSleep(delay)
    if (isStale(gen)) return
    const result = await fetchStatusBounded(operationId, gen, STATUS_TIMEOUT_MS)
    if (isStale(gen) || result === null) return
    if (result.kind === 'found') {
      update({ restoreReady: result.restoreReady, bootId: result.bootId })
      adoptAuthoritative(result.operation, gen)
      return
    }
    if (result.kind === 'unknown') {
      const stored = safeReadStoredOp()
      const current = snapshot.operation
      const opId = current?.operationId ?? stored?.operationId ?? operationId
      update({ restoreReady: result.restoreReady, bootId: result.bootId })
      if (current && current.state !== 'outcome-unknown') {
        // F3: never overwrite a confirmed backend operation with synthetic outcome-unknown.
        publishOperation(current, { reconciling: true, statusUnavailable: false, restoreReady: result.restoreReady, bootId: result.bootId })
        continue
      }
      // F4: do not clear on a single by-ID response; keep reconciling until consistent no-ID + by-ID check.
      adoptOutcomeUnknown(opId, gen, current?.detail ?? null, { reconcile: true })
      continue
    }
    if (result.kind === 'none') {
      update({ restoreReady: result.restoreReady, bootId: result.bootId })
      // keep trying; no-id none is ambiguous during reconcile
      continue
    }
    if (result.kind === 'invalid') {
      // invalid payload: stop reconciliation per spec
      break
    }
    if (result.kind === 'unavailable' || result.kind === 'unreachable') {
      if (result.kind === 'unreachable' && isNativeMode()) {
        const ipcDeadline = now() + STARTUP_IPC_DEADLINE_MS
        const recovery = await readDesktopStartupRecovery(ipcDeadline)
        if (isStale(gen)) return
        if (recovery) {
          publishOperation(snapshot.operation, {
            startupOutcome: 'blocked',
            startupRecovery: recovery,
            restoreReady: false,
            reconciling: false,
            statusUnavailable: false
          })
          return
        }
        const ipcStatus = await readDesktopStatus(operationId, ipcDeadline)
        if (isStale(gen)) return
        if (ipcStatus && ipcStatus.kind === 'found') {
          update({ restoreReady: ipcStatus.restoreReady })
          adoptAuthoritative(ipcStatus.operation, gen)
          return
        }
      }
      continue
    }
  }

  if (isStale(gen)) return
  const current = snapshot.operation
  if (current && current.state !== 'outcome-unknown') {
    // preserve confirmed backend operation
    publishOperation(current, { reconciling: false, statusUnavailable: true, restoreReady: false, error: null })
    return
  }
  publishOperation(current ?? makeOutcomeUnknown(operationId, null), { reconciling: false, statusUnavailable: false, restoreReady: snapshot.restoreReady, error: null })
}

async function poll(gen = generation): Promise<void> {
  if (isStale(gen)) return
  const op = snapshot.operation
  if (op === null || !isActive(op)) return
  const result = await fetchStatusBounded(op.operationId, gen, STATUS_TIMEOUT_MS)
  if (isStale(gen) || result === null) return
  if (result.kind === 'found') {
    update({ restoreReady: result.restoreReady, bootId: result.bootId })
    adoptAuthoritative(result.operation, gen)
    if (isActive(result.operation)) schedulePoll(POLL_INTERVAL_MS)
    return
  }
  if (result.kind === 'unknown' || result.kind === 'none') {
    update({ restoreReady: result.restoreReady, bootId: result.bootId })
    // F3: preserve confirmed backend op while reconciling; never downgrade it to synthetic outcome-unknown.
    publishOperation(op, { reconciling: true, statusUnavailable: false, restoreReady: result.restoreReady, bootId: result.bootId })
    void reconcileById(op.operationId, gen)
    return
  }
  if (result.kind === 'unavailable' || result.kind === 'unreachable') {
    // Transient/unavailable: preserve confirmed op and run bounded backoff reconciliation.
    publishOperation(op, { reconciling: true, statusUnavailable: false, restoreReady: false, error: null })
    void reconcileById(op.operationId, gen)
    return
  }
  if (result.kind === 'invalid') {
    // Invalid payload: stop immediately, preserve confirmed op, surface statusUnavailable.
    publishOperation(op, { reconciling: false, statusUnavailable: true, restoreReady: false, error: null })
    return
  }
}

async function onBackendStopped(): Promise<void> {
  const gen = nextGeneration()
  clearPollTimer()
  abortActive()
  update({ restoreReady: false })
  const op = snapshot.operation
  const stored = safeReadStoredOp()
  const operationId = op?.operationId ?? stored?.operationId ?? null

  // F8: preserve a 202-accepted confirmed backend op (starting/accepted); only mark reconciling.
  if (op && op.state === 'starting' && op.stage === 'accepted') {
    safeWriteStoredOp(op, snapshot.bootId)
    publishOperation(op, { reconciling: true, statusUnavailable: false, restoreReady: false })
  }

  if (!isNativeMode()) return

  if (snapshot.startupOutcome === 'checking') {
    const ipcDeadline = now() + STARTUP_IPC_DEADLINE_MS
    const startupRecovery = await readDesktopStartupRecovery(ipcDeadline)
    if (isStale(gen)) return
    if (startupRecovery) {
      publishOperation(snapshot.operation, { startupOutcome: 'blocked', startupRecovery, restoreReady: false, reconciling: false })
      return
    }
    const status = await readDesktopStatus(operationId, ipcDeadline)
    if (isStale(gen)) return
    if (status && status.kind === 'found') {
      update({ startupOutcome: 'ready', startupRecovery: null, restoreReady: status.restoreReady, reconciling: false, statusUnavailable: false })
      adoptAuthoritative(status.operation, gen)
      return
    }
    publishOperation(snapshot.operation, { startupOutcome: 'blocked', startupRecovery: null, restoreReady: false, reconciling: false })
    return
  }

  const ipcDeadline = now() + STARTUP_IPC_DEADLINE_MS
  const status = await readDesktopStatus(operationId, ipcDeadline)
  if (isStale(gen)) return
  if (status && status.kind === 'found') {
    update({ restoreReady: status.restoreReady, reconciling: false, statusUnavailable: false })
    adoptAuthoritative(status.operation, gen)
    return
  }
  publishOperation(snapshot.operation, {
    reconciling: false,
    statusUnavailable: true,
    restoreReady: status?.kind === 'not_found' ? status.restoreReady : false
  })
}


async function checkOnStartup(options?: { allowExistingOperation?: boolean }): Promise<void> {
  if (startupChecked || startupCheckInFlight) return
  if (!options?.allowExistingOperation && snapshot.operation !== null) return
  startupCheckInFlight = true
  startupChecked = true
  const gen = nextGeneration()
  startupCheckGen = gen
  const abortStartupStale = (): void => {
    if (startupCheckGen !== gen) return
    startupCheckInFlight = false
    startupChecked = false
  }
  clearPollTimer()
  abortActive()
  update({ startupOutcome: 'checking', startupRecovery: null, restoreReady: false, bootId: null, statusUnavailable: false, reconciling: false, error: null })

  const stored = safeReadStoredOp()
  const storedOp = stored ? rehydrateStoredOp(stored) : null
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
    httpResult = await fetchStatusBounded(undefined, gen, Math.min(remaining, STARTUP_HTTP_ATTEMPT_TIMEOUT_MS))
    if (isStale(gen) || httpResult === null) { abortStartupStale(); return }
    if (httpResult.kind !== 'unreachable') break
    const wait = backoffs[Math.min(attempt, backoffs.length - 1)]
    attempt += 1
    const sleepMs = Math.min(wait, Math.max(0, httpDeadline - now()))
    if (sleepMs <= 0) break
    await cancellableSleep(sleepMs)
  }
  if (isStale(gen)) { abortStartupStale(); return }
  if (httpResult === null) httpResult = { kind: 'unreachable' }

  let byIdResult: RestoreStatusResult | undefined
  let ipcResult: { kind: 'startup_recovery'; payload: StartupRecoveryPayload } | { kind: 'status'; status: RestoreStatusRead } | { kind: 'unavailable' } | undefined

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

  if (httpResult.kind === 'unreachable' && isNativeMode()) {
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

  if (resolution.clearSessionStorage) {
    safeClearStoredOp()
  } else if (resolution.operation !== null) {
    // F2: persist every adopted startup operation (no-ID found, by-ID found, recovery, etc.)
    safeWriteStoredOp(resolution.operation, resolution.bootId)
  }

  if (startupCheckGen === gen) startupCheckInFlight = false
  publish({
    operation: resolution.operation,
    unresolved: isUnresolved(resolution.operation),
    reconciling: resolution.shouldReconcileById,
    statusUnavailable: false,
    startupOutcome: resolution.startupOutcome,
    startupRecovery: resolution.startupRecovery,
    restoreReady: resolution.restoreReady,
    bootId: resolution.bootId,
    error: resolution.operation?.state === 'failed' ? 'restore-failed' : null
  })

  if (resolution.shouldReconcileById && resolution.operation) {
    void reconcileById(resolution.operation.operationId, gen)
  } else if (resolution.operation && isActive(resolution.operation)) {
    schedulePoll(POLL_INTERVAL_MS)
  }
}

export async function retryReadOnlyStatus(): Promise<void> {
  const op = snapshot.operation
  if (snapshot.startupOutcome === 'blocked' && snapshot.startupRecovery === null) {
    startupChecked = false
    startupCheckInFlight = false
    await checkOnStartup({ allowExistingOperation: true })
    return
  }
  if (!op) {
    startupChecked = false
    startupCheckInFlight = false
    await checkOnStartup()
    return
  }
  const gen = nextGeneration()
  clearPollTimer()
  abortActive()
  update({ reconciling: true, statusUnavailable: false, error: null })
  void reconcileById(op.operationId, gen)
}

export interface RestoreOperationController {
  operation: RestoreOperation | null
  unresolved: boolean
  reconciling: boolean
  statusUnavailable: boolean
  startupOutcome: StartupOutcome
  startupRecovery: StartupRecoveryPayload | null
  restoreReady: boolean
  bootId: string | null
  error: string | null
  start: (filename: string, token: string) => Promise<string | null>
  retryReadOnlyStatus: () => Promise<void>
}

export function __resetRestoreOperationForTests(adapter?: { timer?: TimerAdapter; now?: () => number }): void {
  clearPollTimer()
  abortActive()
  generation += 1
  listenerEpoch += 1
  snapshot = INITIAL
  startupChecked = false
  startupCheckInFlight = false
  backendStopUnlisten = null
  backendStopListenPromise = null
  timerAdapter = adapter?.timer ?? defaultTimerAdapter
  now = adapter?.now ?? nowMs
}

export function __setRestoreOperationTestAdapter(adapter: { timer?: TimerAdapter; now?: () => number }): void {
  if (adapter.timer) timerAdapter = adapter.timer
  if (adapter.now) now = adapter.now
}

export function __setRestoreStartupReadyForTests(bootId = 'test-boot'): void {
  startupChecked = true
  startupCheckInFlight = false
  snapshot = { ...snapshot, startupOutcome: 'ready', restoreReady: true, bootId, startupRecovery: null }
}

export function useRestoreOperation(): RestoreOperationController {
  const state = useSyncExternalStore(subscribe, getSnapshot, getSnapshot)

  useEffect(() => {
    void checkOnStartup()
  }, [])

  const start = useCallback(async (filename: string, token: string): Promise<string | null> => {
    const current = snapshot
    if (current.startupOutcome !== 'ready' || current.statusUnavailable || !current.restoreReady) {
      return 'restore-not-ready'
    }
    if (current.operation !== null && !isRecoverableOpenFailed(current.operation, current.restoreReady)) {
      return 'restore-in-progress'
    }

    const operationId = crypto.randomUUID()
    const gen = nextGeneration()
    clearPollTimer()
    abortActive()

    // Synchronous pre-POST overwrite with OutcomeUnknownOperation + current bootId.
    const pending = makeOutcomeUnknown(operationId, null)
    safeWriteStoredOp(pending, snapshot.bootId)
    publishOperation(pending, {
      reconciling: false,
      statusUnavailable: false,
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: snapshot.restoreReady,
      bootId: snapshot.bootId,
      error: null
    })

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
      safeWriteStoredOp(op, snapshot.bootId)
      adoptAuthoritative(op, gen)
      return null
    }

    if (result.ok === false && 'duplicate' in result && result.duplicate) {
      const unknown = makeOutcomeUnknown(operationId, 'duplicate-operation')
      safeWriteStoredOp(unknown, snapshot.bootId)
      publishOperation(unknown, { reconciling: true, statusUnavailable: false, error: null, startupOutcome: 'ready' })
      void reconcileById(operationId, gen)
      return 'duplicate-operation'
    }

    if (result.ok === false && 'definite' in result && result.definite) {
      safeClearStoredOp()
      // F5: hold restoreReady false until the read-only refresh confirms readiness.
      publishOperation(null, { reconciling: false, statusUnavailable: false, restoreReady: false, error: result.reason.kind, startupOutcome: snapshot.startupOutcome })
      // Read-only status refresh routed through resolveStartupState() (no POST retry).
      void (async () => {
        const refreshGen = nextGeneration()
        const status = await fetchStatusBounded(undefined, refreshGen, STATUS_TIMEOUT_MS)
        if (isStale(refreshGen) || !status) return
        const resolution = resolveStartupState(status, safeReadStoredOp())
        if (isStale(refreshGen)) return
        if (resolution.clearSessionStorage) {
          safeClearStoredOp()
        } else if (resolution.operation !== null) {
          safeWriteStoredOp(resolution.operation, resolution.bootId)
        }
        publish({
          operation: resolution.operation,
          unresolved: isUnresolved(resolution.operation),
          reconciling: resolution.shouldReconcileById,
          statusUnavailable: false,
          startupOutcome: resolution.startupOutcome,
          startupRecovery: resolution.startupRecovery,
          restoreReady: resolution.restoreReady,
          bootId: resolution.bootId,
          error: resolution.operation?.state === 'failed' ? 'restore-failed' : null
        })
        if (resolution.shouldReconcileById && resolution.operation) {
          void reconcileById(resolution.operation.operationId, refreshGen)
        } else if (resolution.operation && isActive(resolution.operation)) {
          schedulePoll(POLL_INTERVAL_MS)
        }
      })()
      return result.reason.kind
    }

    // outcomeUnknown (network/timeout/ambiguous 202/503/5xx/invalid/mismatched duplicate id)
    const unknown = makeOutcomeUnknown(operationId, ('detail' in result ? result.detail : null) ?? result.reason.kind)
    safeWriteStoredOp(unknown, snapshot.bootId)
    publishOperation(unknown, { reconciling: true, statusUnavailable: false, error: null, startupOutcome: 'ready' })
    void reconcileById(operationId, gen)
    return null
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


