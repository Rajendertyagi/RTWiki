import { CLOSE_REQUEST_EVENT } from '@rtwiki/shared/constants'
import {
  type BackendLifecycleSnapshot,
  parseBackendLifecycleSnapshot
} from '@rtwiki/shared/schemas/backend-lifecycle.js'
import {
  type CloseRequestSnapshot,
  type CloseResolveAction,
  parseCloseRequestSnapshot,
  parseResolveCloseOutcome,
  type ResolveCloseOutcome
} from '@rtwiki/shared/schemas/close-request.js'
import { type TimerAdapter, withTimeout } from '../services/backup-api.js'
import type { DualFlushResult } from '../services/close-quiesce.js'
import { isNativeMode } from '../services/native-bridge.js'
import { BACKEND_LIFECYCLE_EVENT } from './use-backend-lifecycle.js'

export const CLOSE_REQUEST_IPC_TIMEOUT_MS = 5_000
export const CLOSE_REQUEST_RETRY_DELAYS_MS = [500, 1_500, 4_000] as const
export const CLOSE_REQUEST_HEADLESS_DELAY_MS = 150
export const CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS = 1_000

export interface CloseRequestAdapter {
  isNative: () => boolean
  invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
  listen: (event: string, handler: () => void) => Promise<() => void>
  timer: TimerAdapter
  timeoutMs: number
  retryDelaysMs?: readonly number[]
  headlessDelayMs?: number
  forceQuitReenableMs?: number
}

const defaultTimer: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

const defaultAdapter: CloseRequestAdapter = {
  isNative: isNativeMode,
  invoke: async (command, args) => {
    const { invoke } = await import('@tauri-apps/api/core')
    return await invoke(command, args)
  },
  listen: async (event, handler) => {
    const { listen } = await import('@tauri-apps/api/event')
    return await listen(event, () => handler())
  },
  timer: defaultTimer,
  timeoutMs: CLOSE_REQUEST_IPC_TIMEOUT_MS,
  retryDelaysMs: CLOSE_REQUEST_RETRY_DELAYS_MS,
  headlessDelayMs: CLOSE_REQUEST_HEADLESS_DELAY_MS,
  forceQuitReenableMs: CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS
}

let activeAdapter: CloseRequestAdapter = defaultAdapter

export function getCloseRequestAdapter(): CloseRequestAdapter {
  return activeAdapter
}

export function setCloseRequestAdapterForTests(patch: Partial<CloseRequestAdapter>): void {
  activeAdapter = { ...defaultAdapter, ...patch }
}

export function resetCloseRequestAdapterForTests(): void {
  activeAdapter = defaultAdapter
}

export interface UseCloseRequestOptions {
  readonly flushAndVerify: () => Promise<DualFlushResult>
}

export interface CloseRequestController {
  readonly snapshot: CloseRequestSnapshot | null
  readonly backendLifecycle: BackendLifecycleSnapshot | null
  readonly busy: boolean
  readonly forceQuitting: boolean
  readonly error: string | null
  readonly errorKind: 'flush' | 'ipc' | 'reconcile' | null
  readonly showHeadlessSaving: boolean
  readonly pendingLostReplyReconcile: boolean
  readonly reconcileExhausted: boolean
  readonly lifecycleReconcileFailed: boolean
  readonly isEditingLocked: boolean
  readonly beginStopServer: () => Promise<boolean>
  readonly resolveChoice: (
    action: Exclude<CloseResolveAction, 'cancel'>,
    rememberChoice?: boolean
  ) => Promise<void>
  readonly cancel: () => Promise<void>
  readonly retry: () => Promise<void>
  readonly forceQuit: () => Promise<void>
}

export function isBackendLifecycleBlocking(lifecycle: BackendLifecycleSnapshot | null): boolean {
  if (lifecycle === null) return false
  return lifecycle.state !== 'running' || lifecycle.effectiveAction !== null || lifecycle.fatal
}

export function isCloseSnapshotShutdownActive(snapshot: CloseRequestSnapshot | null): boolean {
  if (snapshot === null) return false
  return snapshot.shutdownAction !== null || snapshot.shutdownFatal
}

export function computeEditingLocked(params: {
  localInFlight: boolean
  pendingLostReplyReconcile: boolean
  snapshot: CloseRequestSnapshot | null
  backendLifecycle: BackendLifecycleSnapshot | null
}): boolean {
  return (
    params.localInFlight ||
    params.pendingLostReplyReconcile ||
    params.snapshot?.resolving === true ||
    isCloseSnapshotShutdownActive(params.snapshot) ||
    isBackendLifecycleBlocking(params.backendLifecycle)
  )
}

export function pendingMatchesTarget(
  snapshot: CloseRequestSnapshot,
  target: { requestId: number; revision: number }
): boolean {
  return (
    snapshot.pending !== null &&
    snapshot.pending.requestId === target.requestId &&
    snapshot.pending.revision === target.revision
  )
}

export function didTargetResolutionFail(
  snapshot: CloseRequestSnapshot,
  target: { requestId: number; revision: number }
): boolean {
  return (
    snapshot.lastResolution?.requestId === target.requestId &&
    snapshot.lastResolution.revision === target.revision &&
    snapshot.lastResolution.status === 'failed'
  )
}

export function clearTimerRef(ref: {
  current: ReturnType<TimerAdapter['setTimeout']> | null
}): void {
  if (ref.current !== null) {
    activeAdapter.timer.clearTimeout(ref.current)
    ref.current = null
  }
}

export function scheduleTimerRef(
  ref: { current: ReturnType<TimerAdapter['setTimeout']> | null },
  delayMs: number,
  cb: () => void
): void {
  clearTimerRef(ref)
  ref.current = activeAdapter.timer.setTimeout(() => {
    ref.current = null
    cb()
  }, delayMs)
}

export async function safeFlushForClose(
  fn: () => Promise<DualFlushResult>
): Promise<DualFlushResult> {
  try {
    return await fn()
  } catch {
    return { ok: false, reason: 'flush-failed' }
  }
}

export function decideLostReplyReconcile(
  closeSnap: CloseRequestSnapshot,
  lifecycleSnap: BackendLifecycleSnapshot | null,
  target: { requestId: number; revision: number }
): 'clear-keep-err' | 'clear-err' | 'retry' | 'send-cancel' {
  if (isCloseSnapshotShutdownActive(closeSnap)) return 'clear-keep-err'
  if (closeSnap.resolving) return 'retry'
  if (!pendingMatchesTarget(closeSnap, target)) {
    return !didTargetResolutionFail(closeSnap, target) && !isBackendLifecycleBlocking(lifecycleSnap)
      ? 'clear-err'
      : 'clear-keep-err'
  }
  return 'send-cancel'
}

export function decideLostReplyCancelOutcome(
  outcome: ResolveCloseOutcome,
  merged: CloseRequestSnapshot,
  target: { requestId: number; revision: number }
): 'cancelled' | 'clear-keep-err' | 'retry' {
  if (outcome.status === 'accepted') return 'cancelled'
  if (outcome.status === 'busy') return 'retry'
  if (isCloseSnapshotShutdownActive(merged)) return 'clear-keep-err'
  if (!merged.resolving && !pendingMatchesTarget(merged, target)) return 'clear-keep-err'
  return 'retry'
}

export function formatCloseIpcError(err: unknown, fallback: string): string {
  if (typeof err === 'string' && err.trim().length > 0) return err
  if (err instanceof Error && err.message.trim().length > 0) return err.message
  return fallback
}

export function errorMessageForFlush(
  reason: Exclude<DualFlushResult, { ok: true }>['reason']
): string {
  switch (reason) {
    case 'ime-timeout':
      return 'Text input composition did not finish in time. Finish typing or retry saving.'
    case 'attachment-commit-timeout':
    case 'attachment-upload-timeout':
      return 'An attachment upload is still finishing. Retry saving or quit without saving.'
    case 'flush-timeout':
      return 'Saving timed out before finishing. Retry saving, cancel, or quit without saving.'
    case 'cancelled':
      return 'Save was cancelled. Choose an action below or cancel.'
    default:
      return 'Your latest edits could not be saved. Retry saving, cancel, or quit without saving.'
  }
}

export async function invokeCloseCommand(
  adapter: CloseRequestAdapter,
  command: string,
  args?: Record<string, unknown>
): Promise<unknown> {
  return withTimeout(adapter.invoke(command, args), adapter.timeoutMs, adapter.timer)
}

export interface CloseAndLifecycleFetchResult {
  readonly close: CloseRequestSnapshot | null
  readonly closeOk: boolean
  readonly lifecycle: BackendLifecycleSnapshot | null
  readonly lifecycleOk: boolean
}

export async function fetchCloseAndLifecycle(
  adapter: CloseRequestAdapter
): Promise<CloseAndLifecycleFetchResult> {
  const [closeRaw, lifecycleRaw] = await Promise.all([
    invokeCloseCommand(adapter, 'get_close_request_state').catch(() => null),
    invokeCloseCommand(adapter, 'get_backend_lifecycle').catch(() => null)
  ])
  const close = closeRaw !== null ? parseCloseRequestSnapshot(closeRaw) : null
  const lifecycle = lifecycleRaw !== null ? parseBackendLifecycleSnapshot(lifecycleRaw) : null
  return {
    close,
    closeOk: close !== null,
    lifecycle,
    lifecycleOk: lifecycle !== null
  }
}

export async function invokeBeginCloseRequest(
  adapter: CloseRequestAdapter,
  source: 'stop-server'
): Promise<CloseRequestSnapshot | null> {
  const raw = await invokeCloseCommand(adapter, 'begin_close_request', { source })
  return parseCloseRequestSnapshot(raw)
}

export type CloseIpcOutcome<T> =
  | { readonly ok: true; readonly data: T }
  | { readonly ok: false; readonly error: string; readonly errorKind: 'ipc' | 'reconcile' }

export async function beginStopServerIpc(
  adapter: CloseRequestAdapter
): Promise<CloseIpcOutcome<CloseRequestSnapshot>> {
  try {
    const parsed = await invokeBeginCloseRequest(adapter, 'stop-server')
    if (!parsed) {
      return {
        ok: false,
        error: 'Unexpected response from desktop shell. Checking state…',
        errorKind: 'reconcile'
      }
    }
    return { ok: true, data: parsed }
  } catch (err) {
    return {
      ok: false,
      error: formatCloseIpcError(err, 'Failed to start stop-server request.'),
      errorKind: 'ipc'
    }
  }
}

export async function cancelCloseIpc(
  adapter: CloseRequestAdapter,
  requestId: number,
  revision: number
): Promise<CloseIpcOutcome<CloseRequestSnapshot>> {
  try {
    const outcome = await invokeResolveClose(adapter, requestId, revision, 'cancel')
    if (!outcome) {
      return {
        ok: false,
        error: 'Unexpected response from desktop shell. Checking state…',
        errorKind: 'reconcile'
      }
    }
    return { ok: true, data: outcome.snapshot }
  } catch (err) {
    return {
      ok: false,
      error: formatCloseIpcError(err, 'Failed to cancel close request.'),
      errorKind: 'ipc'
    }
  }
}

export async function resolveCloseChoiceIpc(
  adapter: CloseRequestAdapter,
  requestId: number,
  revision: number,
  action: Exclude<CloseResolveAction, 'cancel'>,
  rememberChoice?: boolean
): Promise<
  | { readonly ok: true; readonly outcome: ResolveCloseOutcome }
  | { readonly ok: false; readonly message: string }
> {
  try {
    const outcome = await invokeResolveClose(adapter, requestId, revision, action, rememberChoice)
    if (!outcome) {
      return { ok: false, message: 'Unexpected response from desktop shell. Checking state…' }
    }
    return { ok: true, outcome }
  } catch (err) {
    return {
      ok: false,
      message: formatCloseIpcError(err, 'Close action timed out. Checking state…')
    }
  }
}

export async function invokeResolveClose(
  adapter: CloseRequestAdapter,
  requestId: number,
  revision: number,
  action: CloseResolveAction,
  rememberChoice?: boolean
): Promise<ResolveCloseOutcome | null> {
  const args: Record<string, unknown> = { requestId, revision, action }
  if (rememberChoice !== undefined) args.rememberChoice = rememberChoice
  const raw = await invokeCloseCommand(adapter, 'resolve_close_request', args)
  return parseResolveCloseOutcome(raw)
}

export interface CloseRequestWakeupSubscription {
  readonly ensureListeners: () => Promise<boolean>
  readonly areListenersReady: () => boolean
  readonly dispose: () => void
}

export function subscribeCloseRequestWakeups(
  adapter: CloseRequestAdapter,
  onWake: () => void
): CloseRequestWakeupSubscription {
  let disposed = false
  let unlistenClose: (() => void) | null = null
  let unlistenLifecycle: (() => void) | null = null
  let closeGen = 0
  let lifecycleGen = 0
  let missedReadyCheck = false
  let attachInFlight: Promise<boolean> | null = null

  const wake = (): void => {
    if (!disposed) onWake()
  }

  const areListenersReady = (): boolean => {
    const ready = unlistenClose !== null && unlistenLifecycle !== null
    if (!ready) missedReadyCheck = true
    return ready
  }

  const attachChannel = (
    event: string,
    getGen: () => number,
    bumpGen: () => number,
    isAttached: () => boolean,
    setUnlisten: (fn: () => void) => void
  ): Promise<void> => {
    const myGen = bumpGen()
    let timedOut = false
    const raw = adapter.listen(event, wake).then(
      (fn) => {
        if (disposed || getGen() !== myGen || isAttached()) {
          fn()
          return
        }
        setUnlisten(fn)
        if (
          (timedOut || missedReadyCheck) &&
          unlistenClose !== null &&
          unlistenLifecycle !== null
        ) {
          missedReadyCheck = false
          wake()
        }
      },
      () => {
        // Rejection handled by bounded retry in reconcile().
      }
    )
    return withTimeout(raw, adapter.timeoutMs, adapter.timer).catch(() => {
      timedOut = true
    })
  }

  const ensureListeners = async (): Promise<boolean> => {
    if (disposed) return false
    if (unlistenClose !== null && unlistenLifecycle !== null) return true
    if (attachInFlight !== null) return attachInFlight
    const tasks: Array<Promise<void>> = []
    if (unlistenClose === null) {
      tasks.push(
        attachChannel(
          CLOSE_REQUEST_EVENT,
          () => closeGen,
          () => ++closeGen,
          () => unlistenClose !== null,
          (fn) => {
            unlistenClose = fn
          }
        )
      )
    }
    if (unlistenLifecycle === null) {
      tasks.push(
        attachChannel(
          BACKEND_LIFECYCLE_EVENT,
          () => lifecycleGen,
          () => ++lifecycleGen,
          () => unlistenLifecycle !== null,
          (fn) => {
            unlistenLifecycle = fn
          }
        )
      )
    }
    attachInFlight = Promise.allSettled(tasks)
      .then(() => !disposed && unlistenClose !== null && unlistenLifecycle !== null)
      .finally(() => {
        attachInFlight = null
      })
    return attachInFlight
  }

  const onFocus = (): void => wake()
  const onVisibility = (): void => {
    if (typeof document === 'undefined' || document.visibilityState === 'visible') wake()
  }
  if (typeof window !== 'undefined') window.addEventListener('focus', onFocus)
  if (typeof document !== 'undefined') document.addEventListener('visibilitychange', onVisibility)

  return {
    ensureListeners,
    areListenersReady,
    dispose: () => {
      disposed = true
      closeGen += 1
      lifecycleGen += 1
      unlistenClose?.()
      unlistenLifecycle?.()
      unlistenClose = null
      unlistenLifecycle = null
      if (typeof window !== 'undefined') window.removeEventListener('focus', onFocus)
      if (typeof document !== 'undefined')
        document.removeEventListener('visibilitychange', onVisibility)
    }
  }
}

export const CLOSE_REQUEST_MESSAGES = {
  reconcileExhausted: 'Could not confirm whether the previous close action completed.',
  lostReplyCancelled:
    'Close action timed out and was cancelled safely. You may continue editing or retry.',
  resolveBusy: 'Another close action is currently finishing.',
  forceQuitFailed: 'Could not quit RTWiki. Please close the window manually.'
} as const

export async function cancelLostReplyIpc(
  adapter: CloseRequestAdapter,
  target: { requestId: number; revision: number }
): Promise<ResolveCloseOutcome | null> {
  try {
    return await invokeResolveClose(adapter, target.requestId, target.revision, 'cancel')
  } catch {
    return null
  }
}

export async function quitApplicationIpc(adapter: CloseRequestAdapter): Promise<boolean> {
  try {
    await invokeCloseCommand(adapter, 'quit_application')
    return true
  } catch {
    return false
  }
}

export function shouldReenableForceQuit(params: {
  pendingAfterGen: number | null
  reconcileGen: number
  closeOk: boolean
  lifecycleOk: boolean
  mergedClose: CloseRequestSnapshot | null
}): boolean {
  return (
    params.pendingAfterGen !== null &&
    params.reconcileGen > params.pendingAfterGen &&
    params.closeOk &&
    params.lifecycleOk &&
    params.mergedClose !== null &&
    !isCloseSnapshotShutdownActive(params.mergedClose)
  )
}
