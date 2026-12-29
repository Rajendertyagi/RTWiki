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
  beginStopServerIpc,
  CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS,
  CLOSE_REQUEST_HEADLESS_DELAY_MS,
  CLOSE_REQUEST_RETRY_DELAYS_MS,
  type CloseRequestController,
  type CloseRequestWakeupSubscription,
  cancelCloseIpc,
  clearTimerRef,
  computeEditingLocked,
  decideLostReplyCancelOutcome,
  decideLostReplyReconcile,
  errorMessageForFlush,
  fetchCloseAndLifecycle,
  getCloseRequestAdapter,
  invokeCloseCommand,
  invokeResolveClose,
  isCloseSnapshotShutdownActive,
  resolveCloseChoiceIpc,
  safeFlushForClose,
  scheduleTimerRef,
  subscribeCloseRequestWakeups,
  type UseCloseRequestOptions
} from './close-request-adapter.js'

export {
  CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS,
  CLOSE_REQUEST_HEADLESS_DELAY_MS,
  CLOSE_REQUEST_IPC_TIMEOUT_MS,
  CLOSE_REQUEST_RETRY_DELAYS_MS,
  type CloseRequestAdapter,
  type CloseRequestController,
  computeEditingLocked,
  resetCloseRequestAdapterForTests,
  setCloseRequestAdapterForTests,
  type UseCloseRequestOptions
} from './close-request-adapter.js'

export function useCloseRequest(options: UseCloseRequestOptions): CloseRequestController {
  const flushAndVerifyRef = useRef(options.flushAndVerify)
  flushAndVerifyRef.current = options.flushAndVerify

  const [snapshot, setSnapshot] = useState<CloseRequestSnapshot | null>(null)
  const [backendLifecycle, setBackendLifecycle] = useState<BackendLifecycleSnapshot | null>(null)
  const [busy, setBusy] = useState(false)
  const [forceQuitting, setForceQuitting] = useState(false)
  const [{ message: error, kind: errorKind }, setErr] = useState<{
    message: string | null
    kind: 'flush' | 'ipc' | 'reconcile' | null
  }>({ message: null, kind: null })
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
  const pendingForceQuitReenableAfterGenRef = useRef<number | null>(null)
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

  const clearLostReply = useCallback(
    (clearErr: boolean): void => {
      lostReplyTargetRef.current = null
      pendingLostReplyRef.current = false
      retryIndexRef.current = 0
      if (mountedRef.current) {
        setPendingLostReplyReconcile(false)
        setReconcileExhausted(false)
        if (clearErr) setErr({ message: null, kind: null })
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
        setErr({
          message: 'Could not confirm whether the previous close action completed.',
          kind: 'reconcile'
        })
      }
      return
    }
    const delay = delays[retryIndexRef.current] ?? 500
    retryIndexRef.current += 1
    scheduleTimerRef(retryTimerRef, delay, () => {
      if (mountedRef.current) void reconcileFnRef.current()
    })
  }, [])

  const evaluateLostReplyAfterReconcile = useCallback(
    async (
      closeSnap: CloseRequestSnapshot,
      lifecycleSnap: BackendLifecycleSnapshot | null,
      gen: number
    ): Promise<void> => {
      const target = lostReplyTargetRef.current
      if (!pendingLostReplyRef.current || !target) return
      const decision = decideLostReplyReconcile(closeSnap, lifecycleSnap, target)
      if (decision === 'clear-keep-err' || decision === 'clear-err') {
        clearLostReply(decision === 'clear-err')
        return
      }
      if (decision === 'retry') {
        scheduleBoundedRetry()
        return
      }
      const myResolveGen = ++resolveGenRef.current
      localInFlightRef.current = true
      syncQuiescenceLock()
      try {
        const outcome = await invokeResolveClose(
          getCloseRequestAdapter(),
          target.requestId,
          target.revision,
          'cancel'
        )
        if (
          !mountedRef.current ||
          myResolveGen !== resolveGenRef.current ||
          gen !== reconcileGenRef.current
        )
          return
        if (!outcome) {
          scheduleBoundedRetry()
          return
        }
        const cancelDecision = decideLostReplyCancelOutcome(
          outcome,
          applySnapshot(outcome.snapshot),
          target
        )
        if (cancelDecision === 'cancelled') {
          clearLostReply(false)
          setErr({
            message:
              'Close action timed out and was cancelled safely. You may continue editing or retry.',
            kind: 'ipc'
          })
        } else if (cancelDecision === 'clear-keep-err') {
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
        clearTimerRef(retryTimerRef)
        setReconcileExhausted(false)
      }
      if (
        pendingForceQuitReenableAfterGenRef.current !== null &&
        myGen > pendingForceQuitReenableAfterGenRef.current &&
        closeOk &&
        lifecycleOk &&
        mergedClose !== null &&
        !isCloseSnapshotShutdownActive(mergedClose)
      ) {
        pendingForceQuitReenableAfterGenRef.current = null
        setForceQuitting(false)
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
  }, [applyBackendLifecycle, applySnapshot, evaluateLostReplyAfterReconcile, scheduleBoundedRetry])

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
      pendingForceQuitReenableAfterGenRef.current = null
      wakeupsRef.current = null
      wakeups.dispose()
      clearTimerRef(retryTimerRef)
      clearTimerRef(headlessTimerRef)
      clearTimerRef(quitResetTimerRef)
      releaseCloseQuiescence()
    }
  }, [])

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
      setErr({ message: null, kind: null })
      setReconcileExhausted(false)
      if (headless) {
        scheduleTimerRef(
          headlessTimerRef,
          adapter.headlessDelayMs ?? CLOSE_REQUEST_HEADLESS_DELAY_MS,
          () => {
            if (
              mountedRef.current &&
              localInFlightRef.current &&
              flushGenRef.current === myFlushGen
            )
              setShowHeadlessSaving(true)
          }
        )
      }
      syncQuiescenceLock()
      try {
        const flushResult = await safeFlushForClose(flushAndVerifyRef.current)
        if (!mountedRef.current || flushGenRef.current !== myFlushGen) return
        if (!flushResult.ok) {
          setErr({ message: errorMessageForFlush(flushResult.reason), kind: 'flush' })
          return
        }
        const livePending = snapshotRef.current?.pending
        if (
          !livePending ||
          livePending.requestId !== targetRequestId ||
          livePending.revision !== targetRevision
        ) {
          return
        }
        resolveGenRef.current += 1
        const myResolveGen = resolveGenRef.current
        const res = await resolveCloseChoiceIpc(
          adapter,
          targetRequestId,
          targetRevision,
          action,
          rememberChoice
        )
        if (!mountedRef.current || resolveGenRef.current !== myResolveGen) return
        if (!res.ok) {
          lostReplyTargetRef.current = { requestId: targetRequestId, revision: targetRevision }
          pendingLostReplyRef.current = true
          retryIndexRef.current = 0
          clearTimerRef(retryTimerRef)
          setPendingLostReplyReconcile(true)
          setErr({ message: res.message, kind: 'reconcile' })
          syncQuiescenceLock()
          void reconcileFnRef.current()
          return
        }
        const { outcome } = res
        applySnapshot(outcome.snapshot)
        if (outcome.status === 'busy') {
          setErr({ message: 'Another close action is currently finishing.', kind: 'ipc' })
        } else if (outcome.status === 'stale') {
          setErr({ message: null, kind: null })
        }
      } finally {
        clearTimerRef(headlessTimerRef)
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
    [applySnapshot, syncQuiescenceLock]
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
    setErr({ message: null, kind: null })
    const res = await beginStopServerIpc(adapter)
    if (!mountedRef.current) return false
    if (!res.ok) {
      setErr({ message: res.error, kind: res.errorKind })
      void reconcileFnRef.current()
      return false
    }
    applySnapshot(res.data)
    return true
  }, [applySnapshot])

  const resolveChoice = useCallback(
    (action: Exclude<CloseResolveAction, 'cancel'>, rememberChoice?: boolean) =>
      executeResolve(action, rememberChoice, false),
    [executeResolve]
  )

  const cancel = useCallback(async (): Promise<void> => {
    const pending = snapshotRef.current?.pending
    if (!pending && !pendingLostReplyRef.current && !localInFlightRef.current) {
      setErr({ message: null, kind: null })
      return
    }
    if (
      !pending ||
      localInFlightRef.current ||
      snapshotRef.current?.resolving ||
      pendingLostReplyRef.current
    )
      return
    const myResolveGen = ++resolveGenRef.current
    localInFlightRef.current = true
    setBusy(true)
    setErr({ message: null, kind: null })
    syncQuiescenceLock()
    try {
      const res = await cancelCloseIpc(
        getCloseRequestAdapter(),
        pending.requestId,
        pending.revision
      )
      if (!mountedRef.current || resolveGenRef.current !== myResolveGen) return
      if (!res.ok) {
        setErr({ message: res.error, kind: res.errorKind })
        void reconcileFnRef.current()
        return
      }
      applySnapshot(res.data)
    } finally {
      localInFlightRef.current = false
      if (mountedRef.current) setBusy(false)
      syncQuiescenceLock()
    }
  }, [applySnapshot, syncQuiescenceLock])

  const retry = useCallback(async (): Promise<void> => {
    if (pendingLostReplyRef.current) {
      retryIndexRef.current = 0
      clearTimerRef(retryTimerRef)
      setReconcileExhausted(false)
      setErr({ message: null, kind: null })
      await reconcileFnRef.current()
      return
    }
    const pending = snapshotRef.current?.pending
    if (!pending) return
    setErr({ message: null, kind: null })
    if (pending.effectiveAction !== 'ask') {
      autoFlushKeyRef.current = `${pending.requestId}:${pending.revision}:${pending.effectiveAction}`
      await executeResolve(pending.effectiveAction, undefined, false)
    }
  }, [executeResolve])

  const forceQuit = useCallback(async (): Promise<void> => {
    const adapter = getCloseRequestAdapter()
    if (!adapter.isNative()) return
    const myQuitGen = ++quitGenRef.current
    pendingForceQuitReenableAfterGenRef.current = null
    clearTimerRef(quitResetTimerRef)
    setForceQuitting(true)
    try {
      await invokeCloseCommand(adapter, 'quit_application')
      if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
      scheduleTimerRef(
        quitResetTimerRef,
        adapter.forceQuitReenableMs ?? CLOSE_REQUEST_FORCE_QUIT_REENABLE_MS,
        () => {
          if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
          pendingForceQuitReenableAfterGenRef.current = reconcileGenRef.current
          void reconcileFnRef.current()
        }
      )
    } catch {
      if (!mountedRef.current || quitGenRef.current !== myQuitGen) return
      setErr({ message: 'Could not quit RTWiki. Please close the window manually.', kind: 'ipc' })
      pendingForceQuitReenableAfterGenRef.current = reconcileGenRef.current
      void reconcileFnRef.current()
    }
  }, [])

  const isEditingLocked = computeEditingLocked({
    localInFlight: localInFlightRef.current || busy,
    pendingLostReplyReconcile,
    snapshot,
    backendLifecycle
  })

  return {
    snapshot,
    backendLifecycle,
    busy,
    forceQuitting,
    error,
    errorKind,
    showHeadlessSaving,
    pendingLostReplyReconcile,
    reconcileExhausted,
    lifecycleReconcileFailed,
    isEditingLocked,
    beginStopServer,
    resolveChoice,
    cancel,
    retry,
    forceQuit
  }
}
