import { useCallback, useEffect, useSyncExternalStore } from 'react'
import { z } from 'zod'
import {
  fetchRestoreStatus,
  parseRestoreStatusRead,
  parseStartupRecoveryPayload,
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
  type StartupResolution,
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
  return typeof globalThis.performance?.now === 'function'
    ? globalThis.performance.now()
    : Date.now()
}

const defaultTimerAdapter: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

export interface DesktopBridgeAdapter {
  isNative: () => boolean
  listen: (event: string, handler: () => void) => Promise<() => void>
  invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
}

const defaultDesktopAdapter: DesktopBridgeAdapter = {
  isNative: isNativeMode,
  listen: async (event, handler) => {
    const { listen } = await import('@tauri-apps/api/event')
    return await listen(event, handler)
  },
  invoke: async (command, args) => {
    const { invoke } = await import('@tauri-apps/api/core')
    return await invoke<unknown>(command, args)
  }
}

let timerAdapter: TimerAdapter = defaultTimerAdapter
let now: () => number = nowMs
let desktopAdapter: DesktopBridgeAdapter = defaultDesktopAdapter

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

/**
 * Single atomic state commit path. Replaces paired update()/publishOperation() calls
 * so every transition emits once and respects explicit null clearing for nullable fields.
 */
function commitState(patch: Partial<Omit<RestoreOperationStore, 'unresolved'>>): void {
  const nextOp = 'operation' in patch ? patch.operation ?? null : snapshot.operation
  snapshot = {
    operation: nextOp,
    unresolved: isUnresolved(nextOp),
    reconciling: patch.reconciling ?? snapshot.reconciling,
    statusUnavailable: patch.statusUnavailable ?? snapshot.statusUnavailable,
    startupOutcome: patch.startupOutcome ?? snapshot.startupOutcome,
    startupRecovery: 'startupRecovery' in patch ? patch.startupRecovery ?? null : snapshot.startupRecovery,
    restoreReady: patch.restoreReady ?? snapshot.restoreReady,
    bootId: 'bootId' in patch ? patch.bootId ?? null : snapshot.bootId,
    error: 'error' in patch ? patch.error ?? null : snapshot.error
  }
  emit()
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

async function ensureBackendStopListener(): Promise<void> {
  if (!desktopAdapter.isNative() || listeners.size === 0 || backendStopUnlisten || backendStopListenPromise) return
  const epoch = listenerEpoch
  backendStopListenPromise = (async () => {
    try {
      if (listeners.size === 0 || epoch !== listenerEpoch) return
      const unlisten = await desktopAdapter.listen('backend:stopped', () => {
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

async function invokeDesktop(command: string, args?: Record<string, unknown>): Promise<unknown> {
  return await desktopAdapter.invoke(command, args)
}

async function readDesktopStartupRecovery(deadlineMs: number): Promise<StartupRecoveryPayload | null> {
  const remaining = Math.max(0, deadlineMs - now())
  if (remaining === 0) return null
  try {
    const raw = await withTimeout(invokeDesktop('get_startup_recovery_status'), remaining, timerAdapter)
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
      invokeDesktop('get_restore_status', { operationId }),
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
  } else if (!opts?.stopPolling && isActive(op)) {
    schedulePoll(POLL_INTERVAL_MS)
  }
}

function adoptOutcomeUnknown(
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
function applyResolution(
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
      : (stored !== null ? stored.bootId : resolution.bootId)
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
    void reconcileById(resolution.operation.operationId, gen)
  } else if (resolution.startupOutcome === 'ready' && resolution.operation && isActive(resolution.operation)) {
    // B3: only schedule active polling when startup resolution is ready, never on blocked rehydrated storage.
    schedulePoll(POLL_INTERVAL_MS)
  } else {
    clearPollTimer()
  }
}

async function fetchStatusBounded(
  operationId: string | undefined,
  gen: number,
  timeoutMs: number
): Promise<RestoreStatusResult | null> {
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
      continue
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

async function poll(gen = generation): Promise<void> {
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

async function onBackendStopped(): Promise<void> {
  const gen = nextGeneration()
  if (startupCheckGen < gen) {
    startupCheckInFlight = false
    startupChecked = false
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

async function checkOnStartup(options?: { allowExistingOperation?: boolean }): Promise<void> {
  if (startupChecked || startupCheckInFlight) return
  if (!options?.allowExistingOperation && snapshot.operation !== null) return
  const inMemoryOp = snapshot.operation
  const inMemoryBootId = snapshot.bootId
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
    httpResult = await fetchStatusBounded(undefined, gen, Math.min(remaining, STARTUP_HTTP_ATTEMPT_TIMEOUT_MS))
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

  if (startupCheckGen === gen) startupCheckInFlight = false
  applyResolution(resolution, gen, stored)
}

export async function retryReadOnlyStatus(): Promise<void> {
  // A4: reject concurrent Retry and startup-recovery blocks at controller level.
  if (startupCheckInFlight || snapshot.reconciling || snapshot.startupRecovery !== null) return
  // A3 + B2: route all manual Retry actions through full no-ID + by-ID resolution so
  // both synthetic outcome-unknown and exhausted confirmed ops can complete fresh-boot recovery.
  startupChecked = false
  startupCheckInFlight = false
  await checkOnStartup({ allowExistingOperation: true })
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

export function __resetRestoreOperationForTests(adapter?: {
  timer?: TimerAdapter
  now?: () => number
  desktop?: Partial<DesktopBridgeAdapter>
}): void {
  clearPollTimer()
  abortActive()
  generation += 1
  listenerEpoch += 1
  snapshot = INITIAL
  startupChecked = false
  startupCheckInFlight = false
  startupCheckGen = 0
  backendStopUnlisten = null
  backendStopListenPromise = null
  timerAdapter = adapter?.timer ?? defaultTimerAdapter
  now = adapter?.now ?? nowMs
  desktopAdapter = adapter?.desktop
    ? { ...defaultDesktopAdapter, ...adapter.desktop }
    : defaultDesktopAdapter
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
    if (
      startupCheckInFlight ||
      current.startupOutcome !== 'ready' ||
      current.statusUnavailable
    ) {
      return 'restore-not-ready'
    }
    if (current.operation?.state === 'outcome-unknown') {
      return 'restore-in-progress'
    }
    if (current.reconciling || !current.restoreReady) {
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
    const unknown = makeOutcomeUnknown(operationId, ('detail' in result ? result.detail : null) ?? result.reason.kind)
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
