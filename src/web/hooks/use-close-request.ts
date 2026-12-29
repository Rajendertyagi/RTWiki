import type { BackendLifecycleSnapshot } from '@rtwiki/shared/schemas/backend-lifecycle.js'
import {
  type CloseRequestSnapshot,
  type CloseResolveAction,
  mergeCloseRequestSnapshot
} from '@rtwiki/shared/schemas/close-request.js'
import { useCallback, useEffect, useRef, useState } from 'react'
import type { TimerAdapter } from '../services/backup-api.js'
import { releaseCloseQuiescence, setCloseQuiesceLocked } from '../services/close-quiesce.js'
import {
  CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS,
  CLOSE_REQUEST_HEADLESS_DELAY_MS,
  CLOSE_REQUEST_RETRY_DELAYS_MS,
  type CloseRequestController,
  type CloseRequestWakeupSubscription,
  computeEditingLocked,
  didTargetResolutionFail,
  errorMessageForFlush,
  fetchCloseAndLifecycle,
  formatCloseIpcError,
  getCloseRequestAdapter,
  invokeBeginCloseRequest,
  invokeCloseCommand,
  invokeResolveClose,
  isBackendLifecycleBlocking,
  isCloseSnapshotShutdownActive,
  pendingMatchesTarget,
  subscribeCloseRequestWakeups,
  type UseCloseRequestOptions
} from './close-request-adapter.js'

export {
  CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS, CLOSE_REQUEST_HEADLESS_DELAY_MS,
  CLOSE_REQUEST_IPC_TIMEOUT_MS, CLOSE_REQUEST_RETRY_DELAYS_MS,
  type CloseRequestAdapter, type CloseRequestController, computeEditingLocked,
  resetCloseRequestAdapterForTests, setCloseRequestAdapterForTests, type UseCloseRequestOptions
} from './close-request-adapter.js'

export function useCloseRequest(options: UseCloseRequestOptions): CloseRequestController {
  const flushAndVerifyRef = useRef(options.flushAndVerify)
  flushAndVerifyRef.current = options.flushAndVerify

  const [snapshot, setSnapshot] = useState<CloseRequestSnapshot | null>(null)
  const [backendLifecycle, setBackendLifecycle] = useState<BackendLifecycleSnapshot | null>(null)
  const [busy, setBusy] = useState(false)
  const [forceQuitting, setForceQuitting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [errorKind, setErrorKind] = useState<'flush' | 'ipc' | 'reconcile' | null>(null)
  const [showHeadlessSaving, setShowHeadlessSaving] = useState(false)
  const [pendingLostReplyReconcile, setPendingLostReplyReconcile] = useState(false)
  const [reconcileExhausted, setReconcileExhausted] = useState(false)
  const [lifecycleReconcileFailed, setLifecycleReconcileFailed] = useState(false)

  const mountedRef = useRef(true)
  const snapshotRef = useRef<CloseRequestSnapshot | null>(null)
  const lifecycleRef = useRef<BackendLifecycleSnapshot | null>(null)
  const localInFlightRef = useRef(false)
  const lostReplyTargetRef = useRef<{ requestId: number; revision: number } | null>(null)
  const pendingLostReplyRef = useRef(false)
  const autoFlushKeyRef = useRef<string | null>(null)

  const reconcileGenRef = useRef(0)
  const flushGenRef = useRef(0)
  const resolveGenRef = useRef(0)
  const quitGenRef = useRef(0)

  const reconcileInFlightRef = useRef(false)
  const reconcileDirtyRef = useRef(false)
  const retryIndexRef = useRef(0)
  const retryTimerRef = useRef<ReturnType<TimerAdapter['setTimeout']> | null>(null)
  const headlessTimerRef = useRef<ReturnType<TimerAdapter['setTimeout']> | null>(null)
  const quitResetTimerRef = useRef<ReturnType<TimerAdapter['setTimeout']> | null>(null)
  const wakeupsRef = useRef<CloseRequestWakeupSubscription | null>(null)
  const reconcileFnRef = useRef<() => Promise<void>>(async () => {})
  const syncQuiescenceLock = useCallback((): void => {
    const locked = computeEditingLocked({
      localInFlight: localInFlightRef.current,
      pendingLostReplyReconcile: pendingLostReplyRef.current,
      snapshot: snapshotRef.current,
      backendLifecycle: lifecycleRef.current
    })
    setCloseQuiesceLocked(locked)
  }, [])

  const applySnapshot = useCallback(
    (incoming: CloseRequestSnapshot): CloseRequestSnapshot => {
      const merged = mergeCloseRequestSnapshot(snapshotRef.current, incoming)
      snapshotRef.current = merged
      if (mountedRef.current) setSnapshot(merged)
      syncQuiescenceLock()
      return merged
    },
    [syncQuiescenceLock]
  )

  const applyBackendLifecycle = useCallback(
    (incoming: BackendLifecycleSnapshot): BackendLifecycleSnapshot => {
      const cur = lifecycleRef.current
      if (cur !== null && incoming.transitionId < cur.transitionId) return cur
      lifecycleRef.current = incoming
      if (mountedRef.current) setBackendLifecycle(incoming)
      syncQuiescenceLock()
      return incoming
    },
    [syncQuiescenceLock]
  )

  const clearTimer = useCallback((ref: { current: ReturnType<TimerAdapter['setTimeout']> | null }): void => {
    if (ref.current !== null) {
      getCloseRequestAdapter().timer.clearTimeout(ref.current)
      ref.current = null
    }
  }, [])

  const clearLostReply = useCallback(
    (clearErr: boolean): void => {
      lostReplyTargetRef.current = null
      pendingLostReplyRef.current = false
      retryIndexRef.current = 0
      if (mountedRef.current) {
        setPendingLostReplyReconcile(false)
        setReconcileExhausted(false)
        if (clearErr) {
          setError(null)
          setErrorKind(null)
        }
      }
      syncQuiescenceLock()
    },
    [syncQuiescenceLock]
  )

  const scheduleBoundedRetry = useCallback((): void => {
    const adapter = getCloseRequestAdapter()
    const delays = adapter.retryDelaysMs ?? CLOSE_REQUEST_RETRY_DELAYS_MS
    if (!mountedRef.current || retryTimerRef.current !== null) return
    if (retryIndexRef.current >= delays.length) {
      if (pendingLostReplyRef.current) {
        setReconcileExhausted(true)
        setError('Could not confirm whether the previous close action completed.')
        setErrorKind('reconcile')
      }
      return
    }
    const delay = delays[retryIndexRef.current] ?? 500
    retryIndexRef.current += 1
    retryTimerRef.current = adapter.timer.setTimeout(() => {
      retryTimerRef.current = null
      if (mountedRef.current) void reconcileFnRef.current()
    }, delay)
  }, [])

  const evaluateLostReplyAfterReconcile = useCallback(
    async (
      closeSnap: CloseRequestSnapshot,
      lifecycleSnap: BackendLifecycleSnapshot | null,
      gen: number
    ): Promise<void> => {
      const target = lostReplyTargetRef.current
      if (!pendingLostReplyRef.current || !target) return
      if (isCloseSnapshotShutdownActive(closeSnap)) {
        clearLostReply(false)
        return
      }
      if (closeSnap.resolving) {
        scheduleBoundedRetry()
        return
      }
      if (!pendingMatchesTarget(closeSnap, target)) {
        clearLostReply(!didTargetResolutionFail(closeSnap, target) && !isBackendLifecycleBlocking(lifecycleSnap))
        return
      }
      // D2: pending still matches (sentRequestId, sentRevision). Send 'cancel' invalidation
      // before unlocking so any delayed original resolve_close_request is rejected at Phase 1.
      const adapter = getCloseRequestAdapter()
      resolveGenRef.current += 1
      const myResolveGen = resolveGenRef.current
      localInFlightRef.current = true
      syncQuiescenceLock()
      try {
        const outcome = await invokeResolveClose(adapter, target.requestId, target.revision, 'cancel')
        if (!mountedRef.current || myResolveGen !== resolveGenRef.current || gen !== reconcileGenRef.current) {
          return
        }
        if (!outcome) {
          scheduleBoundedRetry()
          return
        }
        const merged = applySnapshot(outcome.snapshot)
        if (outcome.status === 'accepted') {
          clearLostReply(false)
          setError('Close action timed out and was cancelled safely. You may continue editing or retry.')
          setErrorKind('ipc')
        } else if (outcome.status === 'busy') {
          scheduleBoundedRetry()
        } else if (isCloseSnapshotShutdownActive(merged)) {
          clearLostReply(false)
        } else if (!merged.resolving && !pendingMatchesTarget(merged, target)) {
          clearLostReply(false)
        } else {
          scheduleBoundedRetry()
        }
      } catch {
        if (mountedRef.current) scheduleBoundedRetry()
      } finally {
        localInFlightRef.current = false
        syncQuiescenceLock()
      }
    },
    [applySnapshot, clearLostReply, scheduleBoundedRetry, syncQuiescenceLock]
  )

  const reconcile = useCallback(async (): Promise<void> => {
    const adapter = getCloseRequestAdapter()
    if (!mountedRef.current || !adapter.isNative()) return
    if (reconcileInFlightRef.current) {
      reconcileDirtyRef.current = true
      return
    }
    reconcileInFlightRef.current = true
    reconcileGenRef.current += 1
    const myGen = reconcileGenRef.current
    try {
      const wakeups = wakeupsRef.current
      if (wakeups) void wakeups.ensureListeners()
      const { close, closeOk, lifecycle, lifecycleOk } = await fetchCloseAndLifecycle(adapter)
      if (!mountedRef.current || myGen !== reconcileGenRef.current) return
      const listenersOk = wakeups ? wakeups.areListenersReady() : true
      const mergedClose = close ? applySnapshot(close) : snapshotRef.current
      const mergedLifecycle = lifecycle ? applyBackendLifecycle(lifecycle) : lifecycleRef.current
      setLifecycleReconcileFailed(!lifecycleOk)
      if (pendingLostReplyRef.current) {
        if (!closeOk || !lifecycleOk || !mergedClose) {
          scheduleBoundedRetry()
          return
        }
        await evaluateLostReplyAfterReconcile(mergedClose, mergedLifecycle, myGen)
        if (!listenersOk && !pendingLostReplyRef.current) scheduleBoundedRetry()
      } else if (!closeOk || !lifecycleOk || !listenersOk) {
        scheduleBoundedRetry()
      } else {
        retryIndexRef.current = 0
        clearTimer(retryTimerRef)
        setReconcileExhausted(false)
      }
    } catch {
      if (mountedRef.current) scheduleBoundedRetry()
    } finally {
      reconcileInFlightRef.current = false
      if (reconcileDirtyRef.current && mountedRef.current) {
        reconcileDirtyRef.current = false
        void reconcileFnRef.current()
      }
    }
  }, [applyBackendLifecycle, applySnapshot, clearTimer, evaluateLostReplyAfterReconcile, scheduleBoundedRetry])

  reconcileFnRef.current = reconcile

  useEffect(() => {
    mountedRef.current = true
    const adapter = getCloseRequestAdapter()
    if (!adapter.isNative()) {
      return () => {
        mountedRef.current = false
      }
    }
    const wakeups = subscribeCloseRequestWakeups(adapter, () => void reconcileFnRef.current())
    wakeupsRef.current = wakeups
    void reconcileFnRef.current()
    return () => {
      mountedRef.current = false
      wakeupsRef.current = null
      wakeups.dispose()
      clearTimer(retryTimerRef)
      clearTimer(headlessTimerRef)
      clearTimer(quitResetTimerRef)
      releaseCloseQuiescence()
    }
  }, [clearTimer])

  const executeResolve = useCallback(
    async (
      action: Exclude<CloseResolveAction, 'cancel'>,
      rememberChoice?: boolean,
      headless = false
    ): Promise<void> => {
      const adapter = getCloseRequestAdapter()
      const pending = snapshotRef.current?.pending
      if (!pending || localInFlightRef.current || snapshotRef.current?.resolving) return
      const targetRequestId = pending.requestId
      const targetRevision = pending.revision
      flushGenRef.current += 1
      const myFlushGen = flushGenRef.current
      localInFlightRef.current = true
      setBusy(true)
      setError(null)
      setErrorKind(null)
      setReconcileExhausted(false)
      if (headless) {
        clearTimer(headlessTimerRef)
        headlessTimerRef.current = adapter.timer.setTimeout(() => {
          headlessTimerRef.current = null
          if (mountedRef.current && localInFlightRef.current && flushGenRef.current === myFlushGen) {
            setShowHeadlessSaving(true)
          }
        }, adapter.headlessDelayMs ?? CLOSE_REQUEST_HEADLESS_DELAY_MS)
      }
      syncQuiescenceLock()
      try {
        let flushResult: Awaited<ReturnType<typeof flushAndVerifyRef.current>>
        try {
          flushResult = await flushAndVerifyRef.current()
        } catch {
          flushResult = { ok: false, reason: 'flush-failed' }
        }
        if (!mountedRef.current || flushGenRef.current !== myFlushGen) return
        if (!flushResult.ok) {
          setError(errorMessageForFlush(flushResult.reason))
          setErrorKind('flush')
          return
        }
        const livePending = snapshotRef.current?.pending
        if (!livePending || livePending.requestId !== targetRequestId || livePending.revision !== targetRevision) {
          return
        }
        resolveGenRef.current += 1
        const myResolveGen = resolveGenRef.current
        let outcome: Awaited<ReturnType<typeof invokeResolveClose>>
        const enterLostReply = (message: string): void => {
          lostReplyTargetRef.current = { requestId: targetRequestId, revision: targetRevision }
          pendingLostReplyRef.current = true
          retryIndexRef.current = 0
          clearTimer(retryTimerRef)
          setPendingLostReplyReconcile(true)
          setError(message)
          setErrorKind('reconcile')
          syncQuiescenceLock()
          void reconcileFnRef.current()
        }
        try {
          outcome = await invokeResolveClose(adapter, targetRequestId, targetRevision, action, rememberChoice)
        } catch (err) {
          if (!mountedRef.current || resolveGenRef.current !== myResolveGen) return
          enterLostReply(formatCloseIpcError(err, 'Close action timed out. Checking state…'))
          return
        }
        if (!mountedRef.current || resolveGenRef.current !== myResolveGen) return
        if (!outcome) {
          enterLostReply('Unexpected response from desktop shell. Checking state…')
          return
        }
        applySnapshot(outcome.snapshot)
        if (outcome.status === 'busy') {
          setError('Another close action is currently finishing.')
          setErrorKind('ipc')
        } else if (outcome.status === 'stale') {
          setError(null)
          setErrorKind(null)
        }
      } finally {
        clearTimer(headlessTimerRef)
        if (mountedRef.current) {
          setShowHeadlessSaving(false)
          setBusy(false)
        }
        if (flushGenRef.current === myFlushGen) {
          localInFlightRef.current = false
          syncQuiescenceLock()
        }
      }
    },
    [applySnapshot, clearTimer, syncQuiescenceLock]
  )

  useEffect(() => {
    const pending = snapshot?.pending
    if (!pending) {
      autoFlushKeyRef.current = null
      return
    }
    if (pending.effectiveAction === 'ask') return
    if (snapshot?.resolving || busy || pendingLostReplyReconcile || error !== null) return
    const key = `${pending.requestId}:${pending.revision}:${pending.effectiveAction}`
    if (autoFlushKeyRef.current === key) return
    autoFlushKeyRef.current = key
    void executeResolve(pending.effectiveAction, undefined, true)
  }, [snapshot, busy, pendingLostReplyReconcile, error, executeResolve])

  const beginStopServer = useCallback(async (): Promise<boolean> => {
    const adapter = getCloseRequestAdapter()
    if (!adapter.isNative()) return false
    setError(null)
    setErrorKind(null)
    try {
      const parsed = await invokeBeginCloseRequest(adapter, 'stop-server')
      if (!mountedRef.current) return false
      if (!parsed) {
        setError('Unexpected response from desktop shell. Checking state…')
        setErrorKind('reconcile')
        void reconcileFnRef.current()
        return false
      }
      applySnapshot(parsed)
      return true
    } catch (err) {
      if (mountedRef.current) {
        setError(formatCloseIpcError(err, 'Failed to start stop-server request.'))
        setErrorKind('ipc')
      }
      void reconcileFnRef.current()
      return false
    }
  }, [applySnapshot])

  const resolveChoice = useCallback(
    async (action: Exclude<CloseResolveAction, 'cancel'>, rememberChoice?: boolean): Promise<void> => {
      await executeResolve(action, rememberChoice, false)
    },
    [executeResolve]
  )

  const cancel = useCallback(async (): Promise<void> => {
    const adapter = getCloseRequestAdapter()
    const pending = snapshotRef.current?.pending
    if (!pending && !pendingLostReplyRef.current && !localInFlightRef.current) {
      setError(null)
      setErrorKind(null)
      return
    }
    if (!pending || localInFlightRef.current || snapshotRef.current?.resolving || pendingLostReplyRef.current) return
    resolveGenRef.current += 1
    const myResolveGen = resolveGenRef.current
    localInFlightRef.current = true
    setBusy(true)
    setError(null)
    setErrorKind(null)
    syncQuiescenceLock()
    try {
      const outcome = await invokeResolveClose(adapter, pending.requestId, pending.revision, 'cancel')
      if (!mountedRef.current || resolveGenRef.current !== myResolveGen) return
      if (!outcome) {
        setError('Unexpected response from desktop shell. Checking state…')
        setErrorKind('reconcile')
        void reconcileFnRef.current()
        return
      }
      applySnapshot(outcome.snapshot)
    } catch (err) {
      if (mountedRef.current) {
        setError(formatCloseIpcError(err, 'Failed to cancel close request.'))
        setErrorKind('ipc')
      }
      void reconcileFnRef.current()
    } finally {
      localInFlightRef.current = false
      if (mountedRef.current) setBusy(false)
      syncQuiescenceLock()
    }
  }, [applySnapshot, syncQuiescenceLock])

  const retry = useCallback(async (): Promise<void> => {
    if (pendingLostReplyRef.current) {
      retryIndexRef.current = 0
      clearTimer(retryTimerRef)
      setReconcileExhausted(false)
      setError(null)
      setErrorKind(null)
      await reconcileFnRef.current()
      return
    }
    const pending = snapshotRef.current?.pending
    if (!pending) return
    setError(null)
    setErrorKind(null)
    if (pending.effectiveAction !== 'ask') {
      autoFlushKeyRef.current = `${pending.requestId}:${pending.revision}:${pending.effectiveAction}`
      await executeResolve(pending.effectiveAction, undefined, false)
    }
  }, [clearTimer, executeResolve])

  const forceQuit = useCallback(async (): Promise<void> => {
    const adapter = getCloseRequestAdapter()
    if (!adapter.isNative()) return
    quitGenRef.current += 1
    const myQuitGen = quitGenRef.current
    clearTimer(quitResetTimerRef)
    setForceQuitting(true)
    try {
      await invokeCloseCommand(adapter, 'quit_application')
      if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
      quitResetTimerRef.current = adapter.timer.setTimeout(() => {
        quitResetTimerRef.current = null
        if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
        void reconcileFnRef.current().finally(() => {
          if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
          if (!isCloseSnapshotShutdownActive(snapshotRef.current)) setForceQuitting(false)
        })
      }, adapter.forceQuitReenableMs ?? CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS)
    } catch {
      if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
      setForceQuitting(false)
      setError('Could not quit RTWiki. Please close the window manually.')
      setErrorKind('ipc')
    }
  }, [clearTimer])

  const isEditingLocked = computeEditingLocked({
    localInFlight: localInFlightRef.current || busy,
    pendingLostReplyReconcile,
    snapshot,
    backendLifecycle
  })

  return {
    snapshot, backendLifecycle, busy, forceQuitting, error, errorKind, showHeadlessSaving,
    pendingLostReplyReconcile, reconcileExhausted, lifecycleReconcileFailed, isEditingLocked,
    beginStopServer, resolveChoice, cancel, retry, forceQuit
  }
}
