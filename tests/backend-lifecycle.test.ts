import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import { MantineProvider } from '@mantine/core'
import React from 'react'
import {
  type BackendLifecycleSnapshot,
  parseBackendLifecycleSnapshot
} from '../src/shared/schemas/backend-lifecycle.js'
import {
  BackendLifecycleOverlay,
  canDismissBackendLifecycleOverlay,
  shouldShowBackendLifecycleOverlay
} from '../src/web/components/backend-lifecycle-overlay.js'
import { isRestoreStatusBannerVisible } from '../src/web/features/backup/restore-status-banner.js'
import {
  ensureBackendStopListener,
  releaseBackendStopListener
} from '../src/web/hooks/restore-operation/desktop.js'
import {
  resetStoreState as resetRestoreStore,
  listeners as restoreListeners,
  setDesktopAdapter as setRestoreDesktopAdapter
} from '../src/web/hooks/restore-operation/store.js'
import {
  BACKEND_LIFECYCLE_EVENT,
  resetBackendLifecycleAdapterForTests,
  setBackendLifecycleAdapterForTests,
  useBackendLifecycle
} from '../src/web/hooks/use-backend-lifecycle.js'
import { sharedDom } from './utils/dom-harness.js'

function snapshot(overrides: Partial<BackendLifecycleSnapshot> = {}): BackendLifecycleSnapshot {
  return {
    transitionId: 1,
    state: 'running',
    initiatingCause: null,
    effectiveAction: null,
    fatal: false,
    serverAvailable: true,
    resourcesSettled: false,
    message: null,
    failureReason: null,
    at: '2026-12-28T12:00:00.000Z',
    ...overrides
  }
}

function deferred<T>(): {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (err: unknown) => void
} {
  let resolve!: (value: T) => void
  let reject!: (err: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

describe('backend lifecycle schema & overlay policy', () => {
  it('validates authoritative Rust lifecycle payloads and rejects malformed ones', () => {
    const valid = snapshot({
      transitionId: 4,
      state: 'failed',
      initiatingCause: 'crash',
      effectiveAction: 'quit',
      fatal: true,
      serverAvailable: false,
      resourcesSettled: false,
      message: 'Coordinator failed',
      failureReason: 'coordinator panicked'
    })
    expect(parseBackendLifecycleSnapshot(valid)).toEqual(valid)
    expect(parseBackendLifecycleSnapshot({ transitionId: -1, state: 'running' })).toBeNull()
    expect(parseBackendLifecycleSnapshot({ state: 'unknown' })).toBeNull()
    expect(parseBackendLifecycleSnapshot(null)).toBeNull()
  })

  it('never allows dismissing fatal or unsettled failures even when serverAvailable is true', () => {
    expect(
      canDismissBackendLifecycleOverlay(
        snapshot({
          state: 'failed',
          fatal: true,
          resourcesSettled: true,
          serverAvailable: true
        })
      )
    ).toBe(false)

    expect(
      canDismissBackendLifecycleOverlay(
        snapshot({
          state: 'failed',
          fatal: false,
          resourcesSettled: false,
          serverAvailable: true
        })
      )
    ).toBe(false)

    expect(
      canDismissBackendLifecycleOverlay(
        snapshot({
          state: 'failed',
          fatal: false,
          resourcesSettled: true,
          serverAvailable: false
        })
      )
    ).toBe(false)

    expect(
      canDismissBackendLifecycleOverlay(
        snapshot({
          state: 'failed',
          fatal: false,
          resourcesSettled: true,
          serverAvailable: true
        })
      )
    ).toBe(true)
  })

  it('suppresses restore lifecycle overlay only when RestoreStatusBanner is actually visible', () => {
    const restoreStopped = snapshot({
      transitionId: 2,
      state: 'stopped',
      initiatingCause: 'restore',
      effectiveAction: 'stop-server',
      serverAvailable: false,
      resourcesSettled: true
    })

    const hiddenBannerVisible = isRestoreStatusBannerVisible({
      operation: null,
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: true,
      statusUnavailable: false,
      reconciling: false,
      retryReadOnlyStatus: async () => {}
    })
    expect(hiddenBannerVisible).toBe(false)
    expect(
      shouldShowBackendLifecycleOverlay(restoreStopped, {
        hasRestoreBanner: hiddenBannerVisible,
        hasStopScreen: false,
        dismissedTransitionId: null
      })
    ).toBe(true)

    const shownBannerVisible = isRestoreStatusBannerVisible({
      operation: {
        operationId: 'op-1',
        stage: 'succeeded',
        state: 'succeeded',
        candidateFilename: 'backup.db',
        preRestoreFilename: null,
        workerState: 'closed',
        updatedAt: '2026-12-28T12:00:00.000Z',
        detail: null
      },
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: false,
      statusUnavailable: false,
      reconciling: false,
      retryReadOnlyStatus: async () => {}
    })
    expect(shownBannerVisible).toBe(true)
    expect(
      shouldShowBackendLifecycleOverlay(restoreStopped, {
        hasRestoreBanner: shownBannerVisible,
        hasStopScreen: false,
        dismissedTransitionId: null
      })
    ).toBe(false)
  })

  it('keeps overlay visible on Stop Server screen if escalated to quit, restart, or failed', () => {
    const userStop = snapshot({
      transitionId: 2,
      state: 'stopped',
      initiatingCause: 'user-stop',
      effectiveAction: 'stop-server',
      serverAvailable: false,
      resourcesSettled: true
    })
    expect(
      shouldShowBackendLifecycleOverlay(userStop, {
        hasRestoreBanner: false,
        hasStopScreen: true,
        dismissedTransitionId: null
      })
    ).toBe(false)

    const escalatedQuit = snapshot({
      transitionId: 3,
      state: 'stopped',
      initiatingCause: 'user-stop',
      effectiveAction: 'quit',
      serverAvailable: false,
      resourcesSettled: true
    })
    expect(
      shouldShowBackendLifecycleOverlay(escalatedQuit, {
        hasRestoreBanner: false,
        hasStopScreen: true,
        dismissedTransitionId: null
      })
    ).toBe(true)
  })

  it('never suppresses fatal or unsettled lifecycle failures when RestoreStatusBanner or Stop Server screen exists', () => {
    const fatalRestoreFailure = snapshot({
      transitionId: 4,
      state: 'failed',
      initiatingCause: 'restore',
      effectiveAction: 'quit',
      fatal: true,
      serverAvailable: false,
      resourcesSettled: false
    })
    expect(
      shouldShowBackendLifecycleOverlay(fatalRestoreFailure, {
        hasRestoreBanner: true,
        hasStopScreen: false,
        dismissedTransitionId: null
      })
    ).toBe(true)

    const unsettledRestoreFailure = snapshot({
      transitionId: 5,
      state: 'failed',
      initiatingCause: 'restore',
      effectiveAction: 'stop-server',
      fatal: false,
      serverAvailable: true,
      resourcesSettled: false
    })
    expect(
      shouldShowBackendLifecycleOverlay(unsettledRestoreFailure, {
        hasRestoreBanner: true,
        hasStopScreen: false,
        dismissedTransitionId: null
      })
    ).toBe(true)

    const fatalRestoreStopped = snapshot({
      transitionId: 6,
      state: 'stopped',
      initiatingCause: 'restore',
      effectiveAction: 'stop-server',
      fatal: true,
      serverAvailable: false,
      resourcesSettled: true
    })
    expect(
      shouldShowBackendLifecycleOverlay(fatalRestoreStopped, {
        hasRestoreBanner: true,
        hasStopScreen: false,
        dismissedTransitionId: null
      })
    ).toBe(true)
  })

  it('enforces exact stop-screen suppression conditions (user-stop, non-fatal, settled)', () => {
    const nonUserStop = snapshot({
      transitionId: 2,
      state: 'stopped',
      initiatingCause: 'restore',
      effectiveAction: 'stop-server',
      fatal: false,
      serverAvailable: false,
      resourcesSettled: true
    })
    expect(
      shouldShowBackendLifecycleOverlay(nonUserStop, {
        hasRestoreBanner: false,
        hasStopScreen: true,
        dismissedTransitionId: null
      })
    ).toBe(true)

    const fatalUserStop = snapshot({
      transitionId: 3,
      state: 'stopped',
      initiatingCause: 'user-stop',
      effectiveAction: 'stop-server',
      fatal: true,
      serverAvailable: false,
      resourcesSettled: true
    })
    expect(
      shouldShowBackendLifecycleOverlay(fatalUserStop, {
        hasRestoreBanner: false,
        hasStopScreen: true,
        dismissedTransitionId: null
      })
    ).toBe(true)

    const unsettledUserStop = snapshot({
      transitionId: 4,
      state: 'stopped',
      initiatingCause: 'user-stop',
      effectiveAction: 'stop-server',
      fatal: false,
      serverAvailable: false,
      resourcesSettled: false
    })
    expect(
      shouldShowBackendLifecycleOverlay(unsettledUserStop, {
        hasRestoreBanner: false,
        hasStopScreen: true,
        dismissedTransitionId: null
      })
    ).toBe(true)
  })
})

describe('restore-operation backend:lifecycle wake-up filter', () => {
  afterEach(async () => {
    await releaseBackendStopListener()
    restoreListeners.clear()
    resetRestoreStore()
  })

  it('subscribes to backend:lifecycle and ignores non-terminal payloads', async () => {
    let subscribedEvent = ''
    const handlerRef: { current: ((event?: { payload?: unknown }) => void) | null } = {
      current: null
    }
    let stopCount = 0

    setRestoreDesktopAdapter({
      isNative: () => true,
      listen: async (event, cb) => {
        subscribedEvent = event
        handlerRef.current = cb
        return () => {}
      },
      invoke: async () => null
    })
    restoreListeners.add(() => {})

    await ensureBackendStopListener(() => {
      stopCount += 1
    })

    expect(subscribedEvent).toBe(BACKEND_LIFECYCLE_EVENT)
    expect(handlerRef.current).not.toBeNull()

    handlerRef.current?.({ payload: snapshot({ state: 'running', transitionId: 1 }) })
    handlerRef.current?.({ payload: snapshot({ state: 'stopping', transitionId: 2 }) })
    expect(stopCount).toBe(0)

    handlerRef.current?.({
      payload: snapshot({ state: 'stopped', transitionId: 3, serverAvailable: false })
    })
    expect(stopCount).toBe(1)

    handlerRef.current?.({ payload: snapshot({ state: 'failed', transitionId: 4, fatal: true }) })
    expect(stopCount).toBe(2)
  })
})

function LifecycleHarness({
  onSnapshot
}: {
  onSnapshot?: (next: BackendLifecycleSnapshot | null) => void
}): JSX.Element {
  const snap = useBackendLifecycle()
  onSnapshot?.(snap)
  return React.createElement('div')
}

describe('useBackendLifecycle hook', () => {
  let dom: ReturnType<typeof sharedDom>
  let createRoot: typeof import('react-dom/client').createRoot
  const act = React.act
  const globals = globalThis as unknown as Record<string, unknown>
  const realActEnv = globals.IS_REACT_ACT_ENVIRONMENT

  beforeAll(async () => {
    dom = sharedDom()
    globals.IS_REACT_ACT_ENVIRONMENT = true
    createRoot = (await import('react-dom/client')).createRoot
  })

  afterAll(() => {
    globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
  })

  beforeEach(() => {
    resetBackendLifecycleAdapterForTests()
  })

  afterEach(() => {
    resetBackendLifecycleAdapterForTests()
  })

  it('is a no-op in browser mode', async () => {
    let invoked = 0
    let listened = 0
    setBackendLifecycleAdapterForTests({
      isNative: () => false,
      invoke: async () => {
        invoked += 1
        return snapshot()
      },
      listen: async () => {
        listened += 1
        return () => {}
      }
    })

    let latest: BackendLifecycleSnapshot | null = null
    const container = dom.window.document.createElement('div')
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(LifecycleHarness, {
          onSnapshot: (next) => {
            latest = next
          }
        })
      )
    })

    expect(invoked).toBe(0)
    expect(listened).toBe(0)
    expect(latest).toBeNull()

    await act(async () => {
      root.unmount()
    })
  })

  it('performs trailing reconciliation when events arrive mid-read and rejects stale transitionIds', async () => {
    const first = deferred<BackendLifecycleSnapshot>()
    const second = deferred<BackendLifecycleSnapshot>()
    const third = deferred<BackendLifecycleSnapshot>()
    const queue = [first.promise, second.promise, third.promise]
    let invokeCalls = 0
    const emitRef: { current: (() => void) | null } = { current: null }

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      invoke: () => {
        invokeCalls += 1
        return queue.shift() ?? Promise.resolve(snapshot({ transitionId: 2, state: 'stopped' }))
      },
      listen: async (_event, handler) => {
        emitRef.current = handler
        return () => {}
      }
    })

    const latestRef: { current: BackendLifecycleSnapshot | null } = { current: null }
    const container = dom.window.document.createElement('div')
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(LifecycleHarness, {
          onSnapshot: (next) => {
            latestRef.current = next
          }
        })
      )
    })

    // First read is in-flight; triggering an event marks dirty and schedules one trailing read.
    expect(invokeCalls).toBe(1)
    await act(async () => {
      emitRef.current?.()
    })
    expect(invokeCalls).toBe(1)

    await act(async () => {
      first.resolve(snapshot({ transitionId: 5, state: 'stopping' }))
      await Promise.resolve()
    })
    expect(latestRef.current?.transitionId).toBe(5)
    expect(invokeCalls).toBe(2)

    // Out-of-order stale response (transitionId 3 < 5) must NOT regress state.
    await act(async () => {
      second.resolve(snapshot({ transitionId: 3, state: 'running' }))
      await Promise.resolve()
    })
    expect(latestRef.current?.transitionId).toBe(5)
    expect(latestRef.current?.state).toBe('stopping')

    // Newer snapshot advances state cleanly.
    await act(async () => {
      emitRef.current?.()
      third.resolve(snapshot({ transitionId: 6, state: 'stopped', serverAvailable: false }))
      await Promise.resolve()
    })
    expect(latestRef.current?.transitionId).toBe(6)
    expect(latestRef.current?.state).toBe('stopped')

    await act(async () => {
      root.unmount()
    })
  })

  it('bounds hung IPC reads with a timeout and cleans up late listen resolution on unmount', async () => {
    const listenPending = deferred<() => void>()
    let unlistenCalled = false
    let invokeCount = 0

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      timeoutMs: 20,
      invoke: () => {
        invokeCount += 1
        return new Promise(() => {
          // Intentionally never resolves to verify bounded timeout.
        })
      },
      listen: () => listenPending.promise
    })

    const container = dom.window.document.createElement('div')
    const root = createRoot(container)
    await act(async () => {
      root.render(React.createElement(LifecycleHarness))
    })

    expect(invokeCount).toBe(1)
    await new Promise((r) => setTimeout(r, 40))

    await act(async () => {
      root.unmount()
    })

    await act(async () => {
      listenPending.resolve(() => {
        unlistenCalled = true
      })
      await Promise.resolve()
    })
    expect(unlistenCalled).toBe(true)
  })

  it('recovers from failed listen registration via bounded backoff without continuous polling', async () => {
    let listenAttempts = 0
    let invokeAttempts = 0
    const emitRef: { current: (() => void) | null } = { current: null }
    let current = snapshot({ transitionId: 1, state: 'running' })

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [10, 20],
      invoke: async () => {
        invokeAttempts += 1
        return current
      },
      listen: async (_event, handler) => {
        listenAttempts += 1
        if (listenAttempts === 1) {
          throw new Error('transient event bridge failure')
        }
        emitRef.current = handler
        return () => {}
      }
    })

    const latestRef: { current: BackendLifecycleSnapshot | null } = { current: null }
    const container = dom.window.document.createElement('div')
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(LifecycleHarness, {
          onSnapshot: (next) => {
            latestRef.current = next
          }
        })
      )
    })

    expect(listenAttempts).toBe(1)
    expect(latestRef.current?.transitionId).toBe(1)

    // Bounded retry re-attaches listener and reconciles any missed transition.
    current = snapshot({ transitionId: 2, state: 'stopping', effectiveAction: 'quit' })
    await act(async () => {
      await new Promise((r) => setTimeout(r, 35))
    })

    expect(listenAttempts).toBe(2)
    expect(latestRef.current?.transitionId).toBe(2)
    expect(emitRef.current).not.toBeNull()

    // Once healthy, no further background retries or polls occur.
    const countAfterHealthy = invokeAttempts
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50))
    })
    expect(invokeAttempts).toBe(countAfterHealthy)

    await act(async () => {
      root.unmount()
    })
  })

  it('stops retrying after bounded backoff exhaustion and recovers on window focus', async () => {
    let listenAttempts = 0
    let invokeAttempts = 0
    let shouldFail = true

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [5, 5],
      invoke: async () => {
        invokeAttempts += 1
        if (shouldFail) throw new Error('ipc unavailable')
        return snapshot({ transitionId: 3, state: 'failed', fatal: true })
      },
      listen: async () => {
        listenAttempts += 1
        if (shouldFail) throw new Error('listen unavailable')
        return () => {}
      }
    })

    const latestRef: { current: BackendLifecycleSnapshot | null } = { current: null }
    const container = dom.window.document.createElement('div')
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(LifecycleHarness, {
          onSnapshot: (next) => {
            latestRef.current = next
          }
        })
      )
    })

    await act(async () => {
      await new Promise((r) => setTimeout(r, 40))
    })
    // Initial attempt + 2 bounded retries = 3 total attempts, then quiet (no polling).
    expect(listenAttempts).toBe(3)
    const quietInvokes = invokeAttempts
    await act(async () => {
      await new Promise((r) => setTimeout(r, 40))
    })
    expect(invokeAttempts).toBe(quietInvokes)

    // Returning to window triggers a single coalesced recovery when degraded.
    shouldFail = false
    await act(async () => {
      dom.window.dispatchEvent(new dom.window.Event('focus'))
      await new Promise((r) => setTimeout(r, 10))
    })
    expect(latestRef.current?.transitionId).toBe(3)
    expect(latestRef.current?.state).toBe('failed')

    await act(async () => {
      root.unmount()
    })
  })

  it('activates bounded recovery when IPC fails after an initial valid snapshot (F1)', async () => {
    let phase: 'initial' | 'fail' | 'recover' = 'initial'
    const emitRef: { current: (() => void) | null } = { current: null }

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [10, 10],
      invoke: async () => {
        if (phase === 'initial') {
          return snapshot({ transitionId: 1, state: 'running' })
        }
        if (phase === 'fail') {
          phase = 'recover'
          throw new Error('transient ipc failure')
        }
        return snapshot({ transitionId: 2, state: 'stopped', serverAvailable: false })
      },
      listen: async (_event, handler) => {
        emitRef.current = handler
        return () => {}
      }
    })

    const latestRef: { current: BackendLifecycleSnapshot | null } = { current: null }
    const container = dom.window.document.createElement('div')
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(LifecycleHarness, {
          onSnapshot: (next) => {
            latestRef.current = next
          }
        })
      )
    })
    expect(latestRef.current?.transitionId).toBe(1)

    // Subsequent event triggers a failing IPC read; bounded retry must recover to transitionId 2.
    phase = 'fail'
    await act(async () => {
      emitRef.current?.()
      await new Promise((r) => setTimeout(r, 40))
    })

    expect(latestRef.current?.transitionId).toBe(2)
    expect(latestRef.current?.state).toBe('stopped')

    await act(async () => {
      root.unmount()
    })
  })
})

describe('BackendLifecycleOverlay quit', () => {
  let dom: ReturnType<typeof sharedDom>
  let createRoot: typeof import('react-dom/client').createRoot
  const act = React.act
  const globals = globalThis as unknown as Record<string, unknown>
  let realActEnv: unknown
  let realRaf: typeof globalThis.requestAnimationFrame
  let realCancelRaf: typeof globalThis.cancelAnimationFrame

  beforeAll(async () => {
    dom = sharedDom()
    realActEnv = globals.IS_REACT_ACT_ENVIRONMENT
    realRaf = globalThis.requestAnimationFrame
    realCancelRaf = globalThis.cancelAnimationFrame
    globals.IS_REACT_ACT_ENVIRONMENT = true
    globalThis.requestAnimationFrame = ((cb: FrameRequestCallback) =>
      setTimeout(() => cb(Date.now()), 0) as unknown as number) as typeof requestAnimationFrame
    globalThis.cancelAnimationFrame = ((id: number) =>
      clearTimeout(id as unknown as ReturnType<typeof setTimeout>)) as typeof cancelAnimationFrame
    createRoot = (await import('react-dom/client')).createRoot
  })

  afterAll(() => {
    globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
    globalThis.requestAnimationFrame = realRaf
    globalThis.cancelAnimationFrame = realCancelRaf
  })

  afterEach(() => {
    dom.window.document.body.innerHTML = ''
  })

  it('re-enables Quit and shows an error when quit IPC never resolves (bounded timeout)', async () => {
    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(
          MantineProvider,
          null,
          React.createElement(BackendLifecycleOverlay, {
            hasRestoreBanner: false,
            hasStopScreen: false,
            snapshotOverride: snapshot({
              state: 'failed',
              transitionId: 7,
              fatal: false,
              serverAvailable: false
            }),
            onQuitOverride: () => new Promise<void>(() => {}),
            quitTimeoutMs: 20
          })
        )
      )
    })
    const quitBtn = Array.from(document.body.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Quit RTWiki')
    )
    if (!quitBtn) {
      throw new Error(
        `quit button not found; buttons=${JSON.stringify(Array.from(document.body.querySelectorAll('button')).map((b) => b.textContent))}`
      )
    }
    const view = document.defaultView
    if (!view) throw new Error('window missing')
    await act(async () => {
      quitBtn.dispatchEvent(new view.MouseEvent('click', { bubbles: true }))
    })
    await act(async () => {
      await new Promise((r) => setTimeout(r, 60))
    })
    const quitBtnAfter = Array.from(document.body.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Quit RTWiki')
    ) as HTMLButtonElement | undefined
    expect(quitBtnAfter?.disabled).toBe(false)
    expect(document.body.textContent).toContain('Could not quit RTWiki')
    await act(async () => {
      root.unmount()
    })
  })

  it('does not update state after unmount when quit IPC settles late', async () => {
    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)
    let resolveQuit: (() => void) | null = null
    const errors: unknown[] = []
    const realConsoleError = console.error
    console.error = (...args: unknown[]) => {
      errors.push(args[0])
    }
    try {
      await act(async () => {
        root.render(
          React.createElement(
            MantineProvider,
            null,
            React.createElement(BackendLifecycleOverlay, {
              hasRestoreBanner: false,
              hasStopScreen: false,
              snapshotOverride: snapshot({
                state: 'failed',
                transitionId: 9,
                fatal: false,
                serverAvailable: false
              }),
              onQuitOverride: () =>
                new Promise<void>((resolve) => {
                  resolveQuit = resolve
                }),
              quitTimeoutMs: 1000
            })
          )
        )
      })
      const quitBtn = Array.from(document.body.querySelectorAll('button')).find((b) =>
        b.textContent?.includes('Quit RTWiki')
      )
      if (!quitBtn) {
        throw new Error(
          `quit button not found; buttons=${JSON.stringify(Array.from(document.body.querySelectorAll('button')).map((b) => b.textContent))}`
        )
      }
      const view = document.defaultView
      if (!view) throw new Error('window missing')
      await act(async () => {
        quitBtn.dispatchEvent(new view.MouseEvent('click', { bubbles: true }))
      })
      await act(async () => {
        root.unmount()
      })
      await act(async () => {
        resolveQuit?.()
        await new Promise((r) => setTimeout(r, 30))
      })
      expect(container.innerHTML).toBe('')
      expect(
        errors.some(
          (e) => String(e).includes('unmounted component') || String(e).includes('not mounted')
        )
      ).toBe(false)
    } finally {
      console.error = realConsoleError
    }
  })

  it('recovers Quit after StrictMode effect remount when IPC never resolves', async () => {
    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)
    await act(async () => {
      root.render(
        React.createElement(
          React.StrictMode,
          null,
          React.createElement(
            MantineProvider,
            null,
            React.createElement(BackendLifecycleOverlay, {
              hasRestoreBanner: false,
              hasStopScreen: false,
              snapshotOverride: snapshot({
                state: 'failed',
                transitionId: 11,
                fatal: false,
                serverAvailable: false
              }),
              onQuitOverride: () => new Promise<void>(() => {}),
              quitTimeoutMs: 20
            })
          )
        )
      )
    })
    const quitBtn = Array.from(document.body.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Quit RTWiki')
    )
    if (!quitBtn) {
      throw new Error(
        `quit button not found; buttons=${JSON.stringify(Array.from(document.body.querySelectorAll('button')).map((b) => b.textContent))}`
      )
    }
    const view = document.defaultView
    if (!view) throw new Error('window missing')
    await act(async () => {
      quitBtn.dispatchEvent(new view.MouseEvent('click', { bubbles: true }))
    })
    await act(async () => {
      await new Promise((r) => setTimeout(r, 60))
    })
    const quitBtnAfter = Array.from(document.body.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Quit RTWiki')
    ) as HTMLButtonElement | undefined
    expect(quitBtnAfter?.disabled).toBe(false)
    expect(document.body.textContent).toContain('Could not quit RTWiki')
    await act(async () => {
      root.unmount()
    })
  })
})
