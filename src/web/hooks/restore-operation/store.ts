import type {
  RestoreOperation,
  StartupRecoveryPayload,
  TimerAdapter
} from '../../services/backup-api.js'
import { __resetLifecycleFenceForTests } from '../../services/lifecycle-fence.js'
import { isNativeMode } from '../../services/native-bridge.js'

export const STORAGE_KEY = 'rtwiki.restore.operation.v1'
export const POLL_INTERVAL_MS = 500
export const STATUS_TIMEOUT_MS = 5_000
export const STARTUP_HTTP_DEADLINE_MS = 5_000
export const STARTUP_IPC_DEADLINE_MS = 5_000
export const STARTUP_HTTP_ATTEMPT_TIMEOUT_MS = 2_500
export const RECONCILE_BACKOFF_MS = [500, 1000, 2000, 4000, 4000, 4000] as const

export type StartupOutcome = 'checking' | 'ready' | 'blocked'

export interface RestoreOperationStore {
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

export const INITIAL: RestoreOperationStore = {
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

export const defaultTimerAdapter: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

export function nowMs(): number {
  return typeof globalThis.performance?.now === 'function'
    ? globalThis.performance.now()
    : Date.now()
}

export interface DesktopBridgeAdapter {
  isNative: () => boolean
  listen: (event: string, handler: (event?: { payload?: unknown }) => void) => Promise<() => void>
  invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
}

export const defaultDesktopAdapter: DesktopBridgeAdapter = {
  isNative: isNativeMode,
  listen: async (event, handler) => {
    const { listen } = await import('@tauri-apps/api/event')
    return await listen(event, (tauriEvent) => handler(tauriEvent))
  },
  invoke: async <T>(command: string, args?: Record<string, unknown>) => {
    const { invoke } = await import('@tauri-apps/api/core')
    return await invoke<T>(command, args)
  }
}

export let timerAdapter: TimerAdapter = defaultTimerAdapter
export let now: () => number = nowMs
export let desktopAdapter: DesktopBridgeAdapter = defaultDesktopAdapter

export function setTimerAdapter(next: TimerAdapter): void {
  timerAdapter = next
}
export function setNow(next: () => number): void {
  now = next
}
export function setDesktopAdapter(next: DesktopBridgeAdapter): void {
  desktopAdapter = next
}

export let snapshot: RestoreOperationStore = INITIAL
export const listeners = new Set<() => void>()
export let generation = 0
export let listenerEpoch = 0
export let pollTimer: ReturnType<typeof globalThis.setTimeout> | null = null
export let cancelSleep: (() => void) | null = null
export let activeAbort: AbortController | null = null
export let startupChecked = false
export let startupCheckInFlight = false
export let startupCheckGen = 0
export let backendStopUnlisten: (() => void) | null = null
export let backendStopListenPromise: Promise<void> | null = null

export function setSnapshot(next: RestoreOperationStore): void {
  snapshot = next
}
export function setGeneration(next: number): void {
  generation = next
}
export function bumpGeneration(): number {
  generation += 1
  return generation
}
export function setListenerEpoch(next: number): void {
  listenerEpoch = next
}
export function bumpListenerEpoch(): number {
  listenerEpoch += 1
  return listenerEpoch
}
export function setPollTimer(next: ReturnType<typeof globalThis.setTimeout> | null): void {
  pollTimer = next
}
export function setCancelSleep(next: (() => void) | null): void {
  cancelSleep = next
}
export function setActiveAbort(next: AbortController | null): void {
  activeAbort = next
}
export function setStartupChecked(next: boolean): void {
  startupChecked = next
}
export function setStartupCheckInFlight(next: boolean): void {
  startupCheckInFlight = next
}
export function setStartupCheckGen(next: number): void {
  startupCheckGen = next
}
export function setBackendStopUnlisten(next: (() => void) | null): void {
  backendStopUnlisten = next
}
export function setBackendStopListenPromise(next: Promise<void> | null): void {
  backendStopListenPromise = next
}

function emit(): void {
  for (const listener of listeners) listener()
}

export function getSnapshot(): RestoreOperationStore {
  return snapshot
}

export function isActive(op: RestoreOperation | null): boolean {
  return op !== null && (op.state === 'starting' || op.state === 'running')
}

export function isTerminalState(state: string): boolean {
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

export function isUnresolved(op: RestoreOperation | null): boolean {
  if (op === null) return false
  return op.state !== 'succeeded' && op.state !== 'failed'
}

export function commitState(patch: Partial<Omit<RestoreOperationStore, 'unresolved'>>): void {
  const nextOp = 'operation' in patch ? (patch.operation ?? null) : snapshot.operation
  snapshot = {
    operation: nextOp,
    unresolved: isUnresolved(nextOp),
    reconciling: patch.reconciling ?? snapshot.reconciling,
    statusUnavailable: patch.statusUnavailable ?? snapshot.statusUnavailable,
    startupOutcome: patch.startupOutcome ?? snapshot.startupOutcome,
    startupRecovery:
      'startupRecovery' in patch ? (patch.startupRecovery ?? null) : snapshot.startupRecovery,
    restoreReady: patch.restoreReady ?? snapshot.restoreReady,
    bootId: 'bootId' in patch ? (patch.bootId ?? null) : snapshot.bootId,
    error: 'error' in patch ? (patch.error ?? null) : snapshot.error
  }
  emit()
}

export function clearPollTimer(): void {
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

export function cancellableSleep(ms: number): Promise<void> {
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

export function abortActive(): void {
  if (activeAbort) {
    activeAbort.abort()
    activeAbort = null
  }
}

export function nextGeneration(): number {
  generation += 1
  return generation
}

export function isStale(gen: number): boolean {
  return gen !== generation
}

export function schedulePoll(delayMs: number, onTick: (gen: number) => void): void {
  clearPollTimer()
  const gen = generation
  pollTimer = timerAdapter.setTimeout(() => {
    pollTimer = null
    onTick(gen)
  }, delayMs)
}

export function resetStoreState(): void {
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
  timerAdapter = defaultTimerAdapter
  now = nowMs
  desktopAdapter = defaultDesktopAdapter
  __resetLifecycleFenceForTests()
}
