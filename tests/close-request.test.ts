import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import { CLOSE_REQUEST_EVENT } from '@rtwiki/shared/constants'
import React from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { BackendLifecycleSnapshot } from '../src/shared/schemas/backend-lifecycle.js'
import {
  type CloseRequestSnapshot,
  mergeCloseRequestSnapshot,
  parseCloseRequestSnapshot,
  parseResolveCloseOutcome
} from '../src/shared/schemas/close-request.js'
import {
  beginAttachmentMutation,
  endAttachmentMutation,
  hasPendingAttachmentMutations,
  markBlockNoteUploadCompleted,
  reconcileBlockNoteEditorChange,
  registerBlockNoteUploadToken,
  releaseBlockNoteEditorTokens,
  resetAttachmentMutationTrackerForTests,
  waitForPendingAttachmentMutations
} from '../src/web/features/rich-editor/blocks/attachment-upload.js'
import { BACKEND_LIFECYCLE_EVENT } from '../src/web/hooks/use-backend-lifecycle.js'
import {
  type CloseRequestController,
  computeEditingLocked,
  resetCloseRequestAdapterForTests,
  setCloseRequestAdapterForTests,
  useCloseRequest
} from '../src/web/hooks/use-close-request.js'
import {
  buildDualCloseSurfaces,
  type DualFlushResult,
  engageCloseQuiescence,
  type FlushableSurface,
  isCloseQuiesced,
  registerCompositionProbe,
  registerQuiesceContainer,
  releaseCloseQuiescence,
  resetCloseQuiesceForTests,
  runDualSurfaceFlushAndVerify,
  type SurfaceSettlementSnapshot
} from '../src/web/services/close-quiesce.js'
import { sharedDom } from './utils/dom-harness.js'

const globals = globalThis as unknown as Record<string, unknown>
const savedActEnv = globals.IS_REACT_ACT_ENVIRONMENT
let dom: ReturnType<typeof sharedDom>

beforeAll(() => {
  dom = sharedDom()
  globals.IS_REACT_ACT_ENVIRONMENT = true
})

afterAll(() => {
  globals.IS_REACT_ACT_ENVIRONMENT = savedActEnv
})

function closeSnap(overrides: Partial<CloseRequestSnapshot> = {}): CloseRequestSnapshot {
  return {
    snapshotVersion: 1,
    pending: null,
    resolving: false,
    lastRequestId: 0,
    lastResolution: null,
    shutdownAction: null,
    shutdownSequence: 0,
    shutdownFatal: false,
    ...overrides
  }
}

function lifecycleSnap(
  overrides: Partial<BackendLifecycleSnapshot> = {}
): BackendLifecycleSnapshot {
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

function deferred<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function flushMicrotasks(): Promise<void> {
  const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
  await act(async () => {
    await new Promise<void>((r) => setTimeout(r, 0))
  })
}

describe('P2-6 close-request schema & snapshot merging', () => {
  it('validates snapshots and outcomes and rejects malformed payloads', () => {
    const snap = closeSnap({
      snapshotVersion: 3,
      lastRequestId: 7,
      pending: { requestId: 7, revision: 2, sources: ['window-close'], effectiveAction: 'ask' }
    })
    expect(parseCloseRequestSnapshot(snap)).toEqual(snap)
    expect(parseCloseRequestSnapshot({ snapshotVersion: -1 })).toBeNull()
    expect(parseResolveCloseOutcome({ status: 'accepted', snapshot: snap })).toEqual({
      status: 'accepted',
      snapshot: snap
    })
    expect(parseResolveCloseOutcome({ status: 'bogus', snapshot: snap })).toBeNull()
  })

  it('merges snapshotVersion and shutdownSequence/shutdownFatal independently', () => {
    const current = closeSnap({
      snapshotVersion: 5,
      lastRequestId: 2,
      pending: { requestId: 2, revision: 1, sources: ['window-close'], effectiveAction: 'ask' },
      shutdownAction: null,
      shutdownSequence: 0,
      shutdownFatal: false
    })
    // Stale snapshotVersion (4 < 5) with newer shutdownSequence (1 > 0) keeps newer pending fields
    // while adopting the newer shutdown fields.
    const merged = mergeCloseRequestSnapshot(
      current,
      closeSnap({
        snapshotVersion: 4,
        pending: null,
        shutdownAction: 'stop-server',
        shutdownSequence: 1,
        shutdownFatal: true
      })
    )
    expect(merged.snapshotVersion).toBe(5)
    expect(merged.pending?.requestId).toBe(2)
    expect(merged.shutdownAction).toBe('stop-server')
    expect(merged.shutdownSequence).toBe(1)
    expect(merged.shutdownFatal).toBe(true)
  })
})

describe('P2-6 close-quiesce & attachment mutation tracker', () => {
  beforeEach(() => {
    resetCloseQuiesceForTests()
    resetAttachmentMutationTrackerForTests()
  })

  afterEach(() => {
    resetCloseQuiesceForTests()
    resetAttachmentMutationTrackerForTests()
  })

  it('waits for active IME composition before applying inert = true', async () => {
    const el = dom.window.document.createElement('div')
    registerQuiesceContainer('main', el)
    let composing = true
    const unregister = registerCompositionProbe('test-ime', () => composing)

    const engagePromise = engageCloseQuiescence(200)
    expect(isCloseQuiesced()).toBe(true)
    expect(Boolean(el.inert)).toBe(false)

    composing = false
    const result = await engagePromise
    expect(result).toEqual({ ok: true })
    expect(el.inert).toBe(true)

    releaseCloseQuiescence()
    expect(isCloseQuiesced()).toBe(false)
    expect(el.inert).toBe(false)
    unregister()
  })

  it('re-drains once when revision advances during flush and fails if still unsettled', async () => {
    let rev = 1
    let pending: { pageId: string; content: string; revision: number } | null = {
      pageId: 'p1',
      content: 'a',
      revision: 1
    }
    let flushCalls = 0
    const handle = {
      setPaused: () => {},
      waitForIdle: async () => {},
      acknowledgeOrDiscardRevision: () => true,
      getCurrentRevision: () => rev,
      getPendingSnapshot: () => pending
    }
    const result = await runDualSurfaceFlushAndVerify([
      {
        flush: async () => {
          flushCalls += 1
          if (flushCalls === 1) {
            rev = 2
            pending = { pageId: 'p1', content: 'b', revision: 2 }
          } else {
            pending = null
          }
          return true
        },
        getSettlementSnapshot: () => ({
          kind: 'autosave',
          pageId: 'p1',
          handle
        })
      }
    ])
    expect(result).toEqual({ ok: true })
    expect(flushCalls).toBe(2)
  })

  it('never evicts an unsettled BlockNote upload token on timeout; releases only on block reconcile or destroy', async () => {
    const editorId = 42
    const token = registerBlockNoteUploadToken(editorId, 'b1')
    const url = '/api/attachments/file-123.png'
    markBlockNoteUploadCompleted(token, url)

    // Timeout must fail the flush WITHOUT evicting the token.
    const timedOut = await waitForPendingAttachmentMutations(25, 20)
    expect(timedOut).toEqual({ settled: false, reason: 'attachment-commit-timeout' })
    expect(hasPendingAttachmentMutations()).toBe(true)

    // Reconciling editor change with matching URL clears the token.
    const docBlocks = [{ id: 'b1', type: 'image', props: { url } }]
    reconcileBlockNoteEditorChange(editorId, {
      document: docBlocks,
      getBlock: (id) => docBlocks.find((b) => b.id === id)
    })
    expect(hasPendingAttachmentMutations()).toBe(false)

    // A second unsettled token is released on editor destruction.
    const token2 = registerBlockNoteUploadToken(editorId, 'b2')
    markBlockNoteUploadCompleted(token2, '/api/attachments/file-456.png')
    expect(hasPendingAttachmentMutations()).toBe(true)
    releaseBlockNoteEditorTokens(editorId)
    expect(hasPendingAttachmentMutations()).toBe(false)

    // Manual attachment mutations also block settlement until endAttachmentMutation.
    const manual = beginAttachmentMutation()
    expect(hasPendingAttachmentMutations()).toBe(true)
    endAttachmentMutation(manual)
    expect(hasPendingAttachmentMutations()).toBe(false)
  })

  it('F1: enforces overall flush budget across stalled surface.flush() and waitForIdle()', async () => {
    const neverFlush = deferred<boolean>()
    const stalledFlushResult = await runDualSurfaceFlushAndVerify(
      [{ flush: () => neverFlush.promise }],
      30
    )
    expect(stalledFlushResult).toEqual({ ok: false, reason: 'flush-timeout' })

    const neverIdle = deferred<void>()
    const stalledIdleResult = await runDualSurfaceFlushAndVerify(
      [
        {
          flush: async () => true,
          getSettlementSnapshot: () => ({
            kind: 'autosave',
            pageId: 'p-idle',
            handle: {
              setPaused: () => {},
              waitForIdle: () => neverIdle.promise,
              acknowledgeOrDiscardRevision: () => true,
              getCurrentRevision: () => 1,
              getPendingSnapshot: () => null
            }
          })
        }
      ],
      30
    )
    expect(stalledIdleResult).toEqual({ ok: false, reason: 'flush-timeout' })

    let pass = 0
    const neverSecondFlush = deferred<boolean>()
    let rev = 1
    const stalledSecondPass = await runDualSurfaceFlushAndVerify(
      [
        {
          flush: () => {
            pass += 1
            if (pass === 1) {
              rev = 2
              return Promise.resolve(true)
            }
            return neverSecondFlush.promise
          },
          getSettlementSnapshot: () => ({
            kind: 'autosave',
            pageId: 'p-pass2',
            handle: {
              setPaused: () => {},
              waitForIdle: async () => {},
              acknowledgeOrDiscardRevision: () => true,
              getCurrentRevision: () => rev,
              getPendingSnapshot: () => null
            }
          })
        }
      ],
      30
    )
    expect(stalledSecondPass).toEqual({ ok: false, reason: 'flush-timeout' })
  })

  it('F4: bounds post-compositionend animation-frame wait within the IME settlement deadline', async () => {
    const el = dom.window.document.createElement('div')
    registerQuiesceContainer('main', el)
    let composing = true
    const unregister = registerCompositionProbe('test-ime-raf', () => composing)
    const origRaf = globalThis.requestAnimationFrame
    const origCancelRaf = globalThis.cancelAnimationFrame
    const cancelledIds: number[] = []
    globalThis.requestAnimationFrame = () => 777
    globalThis.cancelAnimationFrame = (id: number) => {
      cancelledIds.push(id)
    }
    try {
      const engagePromise = engageCloseQuiescence(35)
      composing = false
      const result = await engagePromise
      expect(result).toEqual({ ok: false, reason: 'ime-timeout' })
      expect(Boolean(el.inert)).toBe(false)
      expect(cancelledIds).toEqual([777])
    } finally {
      globalThis.requestAnimationFrame = origRaf
      globalThis.cancelAnimationFrame = origCancelRaf
      unregister()
    }
  })
})

function CloseRequestHarness({
  flushAndVerify,
  onCapture
}: {
  flushAndVerify: () => Promise<DualFlushResult>
  onCapture: (ctrl: CloseRequestController) => void
}): null {
  onCapture(useCloseRequest({ flushAndVerify }))
  return null
}

describe('P2-6 useCloseRequest hook & editing-lock invariants', () => {
  let root: Root | null = null
  let container: HTMLDivElement | null = null
  let captured: CloseRequestController | null = null

  beforeEach(() => {
    resetCloseRequestAdapterForTests()
    resetCloseQuiesceForTests()
    resetAttachmentMutationTrackerForTests()
    captured = null
  })

  afterEach(async () => {
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    if (root) {
      await act(async () => {
        root?.unmount()
      })
      root = null
    }
    container?.remove()
    container = null
    resetCloseRequestAdapterForTests()
    resetCloseQuiesceForTests()
    resetAttachmentMutationTrackerForTests()
  })

  async function mountHook(flushAndVerify: () => Promise<DualFlushResult>): Promise<void> {
    container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    root = createRoot(container)
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      root?.render(
        React.createElement(CloseRequestHarness, {
          flushAndVerify,
          onCapture: (ctrl) => {
            captured = ctrl
          }
        })
      )
    })
    await flushMicrotasks()
  }

  it('enforces the exact 5-condition editing-lock rule', () => {
    const clean = {
      localInFlight: false,
      pendingLostReplyReconcile: false,
      snapshot: closeSnap(),
      backendLifecycle: lifecycleSnap()
    }
    expect(computeEditingLocked(clean)).toBe(false)
    expect(computeEditingLocked({ ...clean, localInFlight: true })).toBe(true)
    expect(computeEditingLocked({ ...clean, pendingLostReplyReconcile: true })).toBe(true)
    expect(computeEditingLocked({ ...clean, snapshot: closeSnap({ resolving: true }) })).toBe(true)
    expect(
      computeEditingLocked({
        ...clean,
        snapshot: closeSnap({ shutdownAction: 'quit', shutdownSequence: 1 })
      })
    ).toBe(true)
    expect(
      computeEditingLocked({ ...clean, backendLifecycle: lifecycleSnap({ state: 'stopping' }) })
    ).toBe(true)
  })

  it('auto-flushes headless concrete actions and resolves with matching requestId/revision', async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    let state = closeSnap({
      snapshotVersion: 2,
      lastRequestId: 10,
      pending: {
        requestId: 10,
        revision: 1,
        sources: ['window-close'],
        effectiveAction: 'minimize'
      }
    })
    const flushGate = deferred<DualFlushResult>()
    setCloseRequestAdapterForTests({
      isNative: () => true,
      headlessDelayMs: 5,
      listen: async () => () => {},
      invoke: async (cmd, args) => {
        calls.push({ cmd, args })
        if (cmd === 'get_close_request_state') return state
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        if (cmd === 'resolve_close_request') {
          state = closeSnap({ snapshotVersion: 3, pending: null })
          return { status: 'accepted', snapshot: state }
        }
        return null
      }
    })

    await mountHook(() => flushGate.promise)
    expect(captured?.busy).toBe(true)
    expect(captured?.isEditingLocked).toBe(true)

    flushGate.resolve({ ok: true })
    await flushMicrotasks()

    const resolveCall = calls.find((c) => c.cmd === 'resolve_close_request')
    expect(resolveCall?.args).toEqual({ requestId: 10, revision: 1, action: 'minimize' })
    expect(captured?.snapshot?.pending).toBeNull()
    expect(captured?.isEditingLocked).toBe(false)
  })

  it('D2 lost-reply reconciliation keeps editing locked and sends cancel invalidation before unlocking', async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    let state = closeSnap({
      snapshotVersion: 2,
      lastRequestId: 3,
      pending: { requestId: 3, revision: 1, sources: ['window-close'], effectiveAction: 'ask' }
    })
    let failFirstResolve = true
    setCloseRequestAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [10, 20],
      listen: async () => () => {},
      invoke: async (cmd, args) => {
        calls.push({ cmd, args })
        if (cmd === 'get_close_request_state') return state
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        if (cmd === 'resolve_close_request') {
          if (failFirstResolve) {
            failFirstResolve = false
            throw new Error('IPC timed out')
          }
          state = closeSnap({ snapshotVersion: 3, pending: null })
          return { status: 'accepted', snapshot: state }
        }
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await captured?.resolveChoice('minimize', false)
    })
    await flushMicrotasks()

    const resolveCalls = calls.filter((c) => c.cmd === 'resolve_close_request')
    expect(resolveCalls.length).toBe(2)
    expect(resolveCalls[0]?.args).toEqual({
      requestId: 3,
      revision: 1,
      action: 'minimize',
      rememberChoice: false
    })
    expect(resolveCalls[1]?.args).toEqual({
      requestId: 3,
      revision: 1,
      action: 'cancel'
    })
    expect(captured?.pendingLostReplyReconcile).toBe(false)
    expect(captured?.isEditingLocked).toBe(false)
  })

  it('beginStopServer invokes begin_close_request and forceQuit calls quit_application', async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    const state = closeSnap({ snapshotVersion: 1, pending: null })
    setCloseRequestAdapterForTests({
      isNative: () => true,
      forceQuitReenableMs: 10,
      listen: async () => () => {},
      invoke: async (cmd, args) => {
        calls.push({ cmd, args })
        if (cmd === 'get_close_request_state') return state
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        if (cmd === 'begin_close_request') {
          return closeSnap({
            snapshotVersion: 2,
            lastRequestId: 9,
            pending: {
              requestId: 9,
              revision: 1,
              sources: ['stop-server'],
              effectiveAction: 'stop-server'
            }
          })
        }
        if (cmd === 'resolve_close_request') {
          return { status: 'accepted', snapshot: closeSnap({ snapshotVersion: 3, pending: null }) }
        }
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      const ok = await captured?.beginStopServer()
      expect(ok).toBe(true)
    })
    expect(
      calls.some((c) => c.cmd === 'begin_close_request' && c.args?.source === 'stop-server')
    ).toBe(true)

    await act(async () => {
      await captured?.forceQuit()
    })
    expect(calls.some((c) => c.cmd === 'quit_application')).toBe(true)
  })

  it('F2: treats malformed resolve_close_request response as lost reply and preserves editing lock until invalidation', async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    let state = closeSnap({
      snapshotVersion: 2,
      lastRequestId: 12,
      pending: { requestId: 12, revision: 1, sources: ['window-close'], effectiveAction: 'ask' }
    })
    const reconcileGate = deferred<CloseRequestSnapshot>()
    let firstResolve = true
    let blockReconcile = false
    setCloseRequestAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [10, 20],
      listen: async () => () => {},
      invoke: async (cmd, args) => {
        calls.push({ cmd, args })
        if (cmd === 'get_close_request_state') {
          if (blockReconcile) return reconcileGate.promise
          return state
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        if (cmd === 'resolve_close_request') {
          if (firstResolve) {
            firstResolve = false
            blockReconcile = true
            return { status: 'bogus-malformed' }
          }
          state = closeSnap({ snapshotVersion: 3, pending: null })
          return { status: 'accepted', snapshot: state }
        }
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await captured?.resolveChoice('minimize', false)
    })

    // While reconciliation is still pending, editing MUST remain locked (D2 invariant).
    expect(captured?.pendingLostReplyReconcile).toBe(true)
    expect(captured?.isEditingLocked).toBe(true)
    expect(isCloseQuiesced()).toBe(true)

    blockReconcile = false
    reconcileGate.resolve(state)
    await flushMicrotasks()

    const resolveCalls = calls.filter((c) => c.cmd === 'resolve_close_request')
    expect(resolveCalls.length).toBe(2)
    expect(resolveCalls[1]?.args).toEqual({ requestId: 12, revision: 1, action: 'cancel' })
    expect(captured?.pendingLostReplyReconcile).toBe(false)
    expect(captured?.isEditingLocked).toBe(false)
  })

  it('F3: tracks failed lifecycle reconciliation independently and retries instead of treating as healthy', async () => {
    let lifecycleCalls = 0
    setCloseRequestAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [15, 30],
      listen: async () => () => {},
      invoke: async (cmd) => {
        if (cmd === 'get_close_request_state') return closeSnap({ snapshotVersion: 2 })
        if (cmd === 'get_backend_lifecycle') {
          lifecycleCalls += 1
          if (lifecycleCalls === 1) throw new Error('lifecycle IPC unavailable')
          return lifecycleSnap({ transitionId: 2, state: 'running' })
        }
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    expect(lifecycleCalls).toBe(1)
    expect(captured?.lifecycleReconcileFailed).toBe(true)

    // Bounded retry should re-run reconciliation and recover lifecycle state.
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await new Promise<void>((r) => setTimeout(r, 40))
    })
    expect(lifecycleCalls).toBeGreaterThanOrEqual(2)
    expect(captured?.lifecycleReconcileFailed).toBe(false)
    expect(captured?.backendLifecycle?.transitionId).toBe(2)
  })

  it('F5: retries failed event-listener registration via bounded reconciliation and receives later wake-ups', async () => {
    const listenAttempts: Record<string, number> = {}
    const handlers = new Map<string, () => void>()
    let closeReads = 0
    setCloseRequestAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [15, 30],
      listen: async (event, handler) => {
        listenAttempts[event] = (listenAttempts[event] ?? 0) + 1
        if (event === CLOSE_REQUEST_EVENT && listenAttempts[event] === 1) {
          throw new Error('listen registration failed')
        }
        handlers.set(event, handler)
        return () => {
          handlers.delete(event)
        }
      },
      invoke: async (cmd) => {
        if (cmd === 'get_close_request_state') {
          closeReads += 1
          return closeSnap({ snapshotVersion: closeReads })
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    expect(listenAttempts[CLOSE_REQUEST_EVENT]).toBe(1)
    expect(listenAttempts[BACKEND_LIFECYCLE_EVENT]).toBe(1)

    // Wait for bounded retry to re-register only the failed listener.
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await new Promise<void>((r) => setTimeout(r, 45))
    })
    expect(listenAttempts[CLOSE_REQUEST_EVENT]).toBe(2)
    expect(listenAttempts[BACKEND_LIFECYCLE_EVENT]).toBe(1)

    const readsBeforePush = closeReads
    await act(async () => {
      handlers.get(CLOSE_REQUEST_EVENT)?.()
      await new Promise<void>((r) => setTimeout(r, 5))
    })
    expect(closeReads).toBeGreaterThan(readsBeforePush)
  })

  it('catches rejected surface.flush() and waitForIdle() as flush-failed instead of throwing', async () => {
    const flushErr = await runDualSurfaceFlushAndVerify(
      [{ flush: () => Promise.reject(new Error('network down')) }],
      1_000
    )
    expect(flushErr).toEqual({ ok: false, reason: 'flush-failed' })

    const idleErr = await runDualSurfaceFlushAndVerify(
      [
        {
          flush: () => Promise.resolve(true),
          getSettlementSnapshot: () => ({
            kind: 'autosave',
            pageId: 'p1',
            handle: {
              waitForIdle: () => Promise.reject(new Error('idle failure')),
              getPendingSnapshot: () => null,
              getCurrentRevision: () => 1
            } as unknown as import('../src/web/features/pages/use-workspace-conflict.js').AutosaveConflictHandle
          })
        }
      ],
      1_000
    )
    expect(idleErr).toEqual({ ok: false, reason: 'flush-failed' })
  })

  it('surfaces flush error cleanly if flushAndVerify throws unexpectedly', async () => {
    setCloseRequestAdapterForTests({
      isNative: () => true,
      listen: async () => () => {},
      invoke: async (cmd) => {
        if (cmd === 'get_close_request_state') {
          return closeSnap({
            snapshotVersion: 2,
            lastRequestId: 13,
            pending: {
              requestId: 13,
              revision: 1,
              sources: ['window-close'],
              effectiveAction: 'ask'
            }
          })
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        return null
      }
    })

    await mountHook(async () => {
      throw new Error('unexpected flush boom')
    })

    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await captured?.resolveChoice('quit', false)
    })
    expect(captured?.errorKind).toBe('flush')
    expect(captured?.error).toBeTruthy()
    expect(captured?.busy).toBe(false)
  })

  it('F5: stalled listen() never blocks snapshot reconciliation and cleans up late/duplicate unlisten', async () => {
    const stalledCloseListen = deferred<() => void>()
    let closeAttempts = 0
    let staleUnlistenCalls = 0
    let activeUnlistenCalls = 0
    const activeHandlers = new Map<string, () => void>()
    let closeReads = 0

    setCloseRequestAdapterForTests({
      isNative: () => true,
      timeoutMs: 25,
      retryDelaysMs: [40, 80],
      listen: async (event, handler) => {
        if (event === CLOSE_REQUEST_EVENT) {
          closeAttempts += 1
          if (closeAttempts === 1) return stalledCloseListen.promise
          activeHandlers.set(event, handler)
          return () => {
            activeUnlistenCalls += 1
            activeHandlers.delete(event)
          }
        }
        activeHandlers.set(event, handler)
        return () => {
          activeHandlers.delete(event)
        }
      },
      invoke: async (cmd) => {
        if (cmd === 'get_close_request_state') {
          closeReads += 1
          return closeSnap({
            snapshotVersion: closeReads,
            lastRequestId: 7,
            pending: {
              requestId: 7,
              revision: 1,
              sources: ['window-close'],
              effectiveAction: 'ask'
            }
          })
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        return null
      }
    })

    // Mount must complete immediately with authoritative snapshot even while listen() is stalled.
    await mountHook(async () => ({ ok: true }))
    expect(closeAttempts).toBe(1)
    expect(closeReads).toBe(1)
    expect(captured?.snapshot?.pending?.requestId).toBe(7)

    // After timeoutMs (25ms) + retryDelay (40ms), bounded retry re-attempts listen() and succeeds.
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await new Promise<void>((r) => setTimeout(r, 85))
    })
    expect(closeAttempts).toBe(2)
    expect(activeHandlers.has(CLOSE_REQUEST_EVENT)).toBe(true)

    // Late resolution of the stalled first listen() must immediately unlisten without replacing active handler.
    await act(async () => {
      stalledCloseListen.resolve(() => {
        staleUnlistenCalls += 1
      })
      await new Promise<void>((r) => setTimeout(r, 5))
    })
    expect(staleUnlistenCalls).toBe(1)
    expect(activeUnlistenCalls).toBe(0)
    expect(activeHandlers.has(CLOSE_REQUEST_EVENT)).toBe(true)
  })

  it('F5: late listen() resolution after unmount immediately cleans up its subscription', async () => {
    const lateCloseListen = deferred<() => void>()
    let lateUnlistenCalls = 0
    setCloseRequestAdapterForTests({
      isNative: () => true,
      timeoutMs: 200,
      listen: async (event) => {
        if (event === CLOSE_REQUEST_EVENT) return lateCloseListen.promise
        return () => {}
      },
      invoke: async (cmd) => {
        if (cmd === 'get_close_request_state') return closeSnap({ snapshotVersion: 2 })
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    expect(captured?.snapshot?.snapshotVersion).toBe(2)
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      root?.unmount()
    })
    root = null

    lateCloseListen.resolve(() => {
      lateUnlistenCalls += 1
    })
    await new Promise<void>((r) => setTimeout(r, 5))
    expect(lateUnlistenCalls).toBe(1)
  })

  it('F8: string-valued resolve_close_request rejection preserves editing lock until reconciliation and invalidation', async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    let state = closeSnap({
      snapshotVersion: 2,
      lastRequestId: 21,
      pending: { requestId: 21, revision: 1, sources: ['window-close'], effectiveAction: 'ask' }
    })
    const reconcileGate = deferred<CloseRequestSnapshot>()
    let firstResolve = true
    let blockReconcile = false
    setCloseRequestAdapterForTests({
      isNative: () => true,
      retryDelaysMs: [10, 20],
      listen: async () => () => {},
      invoke: async (cmd, args) => {
        calls.push({ cmd, args })
        if (cmd === 'get_close_request_state') {
          if (blockReconcile) return reconcileGate.promise
          return state
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        if (cmd === 'resolve_close_request') {
          if (firstResolve) {
            firstResolve = false
            blockReconcile = true
            throw 'IPC transport dropped'
          }
          state = closeSnap({ snapshotVersion: 3, pending: null })
          return { status: 'accepted', snapshot: state }
        }
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    await act(async () => {
      await captured?.resolveChoice('minimize', false)
    })

    // Must remain locked with pendingLostReplyReconcile until authoritative reconciliation finishes.
    expect(captured?.pendingLostReplyReconcile).toBe(true)
    expect(captured?.isEditingLocked).toBe(true)

    await act(async () => {
      blockReconcile = false
      reconcileGate.resolve(state)
      await new Promise<void>((r) => setTimeout(r, 15))
    })
    expect(
      calls.some((c) => c.cmd === 'resolve_close_request' && c.args?.action === 'cancel')
    ).toBe(true)
    expect(captured?.pendingLostReplyReconcile).toBe(false)
    expect(captured?.isEditingLocked).toBe(false)
  })

  it('F9 & F10: malformed begin_close_request returns false and malformed cancel triggers reconciliation', async () => {
    let closeReads = 0
    setCloseRequestAdapterForTests({
      isNative: () => true,
      listen: async () => () => {},
      invoke: async (cmd) => {
        if (cmd === 'get_close_request_state') {
          closeReads += 1
          return closeSnap({
            snapshotVersion: closeReads,
            lastRequestId: 30,
            pending: {
              requestId: 30,
              revision: 1,
              sources: ['window-close'],
              effectiveAction: 'ask'
            }
          })
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        if (cmd === 'begin_close_request') return { malformed: true }
        if (cmd === 'resolve_close_request') return { status: 'not-valid' }
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }
    const readsBeforeBegin = closeReads
    let started = true
    await act(async () => {
      started = (await captured?.beginStopServer()) ?? true
    })
    expect(started).toBe(false)
    expect(captured?.errorKind).toBe('reconcile')
    expect(closeReads).toBeGreaterThan(readsBeforeBegin)

    const readsBeforeCancel = closeReads
    await act(async () => {
      await captured?.cancel()
    })
    expect(captured?.errorKind).toBe('reconcile')
    expect(closeReads).toBeGreaterThan(readsBeforeCancel)
  })

  it('F14: forceQuit recovers after failed or overlapping reconciliation once a subsequent reconcile succeeds', async () => {
    let failCloseRead = false
    let blockCloseRead = false
    let closeGate = deferred<CloseRequestSnapshot>()
    let emitWakeup: (() => void) | null = null
    setCloseRequestAdapterForTests({
      isNative: () => true,
      forceQuitReenableMs: 10,
      retryDelaysMs: [20, 40],
      listen: async (event, handler) => {
        if (event === CLOSE_REQUEST_EVENT) {
          emitWakeup = () => handler()
        }
        return () => {}
      },
      invoke: async (cmd) => {
        if (cmd === 'quit_application') return null
        if (cmd === 'get_close_request_state') {
          if (failCloseRead) throw new Error('transient failure')
          if (blockCloseRead) return closeGate.promise
          return closeSnap({ snapshotVersion: 3, shutdownSequence: 0, pending: null })
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }

    // Case 1: Initial reconciliation fails after forceQuit reset timer; button stays disabled until retry succeeds.
    failCloseRead = true
    await act(async () => {
      await captured?.forceQuit()
    })
    expect(captured?.forceQuitting).toBe(true)

    await act(async () => {
      await new Promise((r) => setTimeout(r, 20))
      await flushMicrotasks()
    })
    expect(captured?.forceQuitting).toBe(true)

    failCloseRead = false
    await act(async () => {
      await new Promise((r) => setTimeout(r, 55))
      await flushMicrotasks()
    })
    expect(captured?.forceQuitting).toBe(false)

    // Case 2: Overlapping reconciliation when forceQuit reset timer fires; trailing reconcile recovers forceQuitting.
    blockCloseRead = true
    closeGate = deferred<CloseRequestSnapshot>()
    await act(async () => {
      emitWakeup?.()
      await flushMicrotasks()
    })
    await act(async () => {
      await captured?.forceQuit()
    })
    await act(async () => {
      await new Promise((r) => setTimeout(r, 20))
      await flushMicrotasks()
    })
    expect(captured?.forceQuitting).toBe(true)

    // Release the in-flight read; trailing reconcile completes cleanly with shutdown inactive.
    blockCloseRead = false
    await act(async () => {
      closeGate.resolve(closeSnap({ snapshotVersion: 4, shutdownSequence: 0, pending: null }))
      await new Promise((r) => setTimeout(r, 30))
      await flushMicrotasks()
    })
    expect(captured?.forceQuitting).toBe(false)
  })

  it('F14: stale in-flight reconciliation started before forceQuit cannot prematurely re-enable Force Quit', async () => {
    let closeReadCount = 0
    const staleCloseGate = deferred<CloseRequestSnapshot>()
    const postQuitCloseGate = deferred<CloseRequestSnapshot>()
    let emitWakeup: (() => void) | null = null
    setCloseRequestAdapterForTests({
      isNative: () => true,
      forceQuitReenableMs: 10,
      retryDelaysMs: [20, 40],
      listen: async (event, handler) => {
        if (event === CLOSE_REQUEST_EVENT) {
          emitWakeup = () => handler()
        }
        return () => {}
      },
      invoke: async (cmd) => {
        if (cmd === 'quit_application') return null
        if (cmd === 'get_close_request_state') {
          closeReadCount += 1
          // 1: initial mount reconcile; 2: stale pre-forceQuit reconcile; 3: trailing post-forceQuit reconcile.
          if (closeReadCount === 1) {
            return closeSnap({ snapshotVersion: 1, shutdownSequence: 0, pending: null })
          }
          if (closeReadCount === 2) return staleCloseGate.promise
          if (closeReadCount === 3) return postQuitCloseGate.promise
          return closeSnap({ snapshotVersion: 5, shutdownSequence: 0, pending: null })
        }
        if (cmd === 'get_backend_lifecycle') return lifecycleSnap()
        return null
      }
    })

    await mountHook(async () => ({ ok: true }))
    const { act } = React as unknown as { act: (cb: () => Promise<void> | void) => Promise<void> }

    // Start a reconcile BEFORE forceQuit() and hold it in flight.
    await act(async () => {
      emitWakeup?.()
      await flushMicrotasks()
    })
    expect(closeReadCount).toBe(2)

    // Invoke forceQuit() and let its reset timer fire while the stale pre-forceQuit reconcile is still in flight.
    await act(async () => {
      await captured?.forceQuit()
      await new Promise((r) => setTimeout(r, 25))
      await flushMicrotasks()
    })
    expect(captured?.forceQuitting).toBe(true)

    // Resolve the stale pre-forceQuit read with shutdownSequence: 0 while the post-forceQuit read is still pending.
    // Force Quit MUST remain disabled because this snapshot predates arming recovery.
    await act(async () => {
      staleCloseGate.resolve(closeSnap({ snapshotVersion: 2, shutdownSequence: 0, pending: null }))
      await flushMicrotasks()
    })
    expect(closeReadCount).toBe(3)
    expect(captured?.forceQuitting).toBe(true)

    // Now the trailing post-forceQuit read reports active shutdown -> Force Quit stays disabled.
    await act(async () => {
      postQuitCloseGate.resolve(
        closeSnap({
          snapshotVersion: 3,
          shutdownAction: 'quit',
          shutdownSequence: 1,
          pending: null
        })
      )
      await flushMicrotasks()
    })
    expect(captured?.forceQuitting).toBe(true)
  })
})

describe('F12 & F13 regressions', () => {
  beforeEach(() => {
    resetAttachmentMutationTrackerForTests()
    resetCloseQuiesceForTests()
  })

  afterEach(() => {
    resetAttachmentMutationTrackerForTests()
    resetCloseQuiesceForTests()
  })

  it('F12: blockId === null fails closed and only blockId-matched uploads settle on change', () => {
    type FakeBlock = { id: string; props?: { url?: string }; children?: FakeBlock[] }
    let doc: FakeBlock[] = [{ id: 'existing-1', props: { url: '/api/attachments/same' } }]
    const editor = {
      get document() {
        return doc
      },
      getBlock(id: string) {
        return doc.find((b) => b.id === id)
      }
    }

    const editorId = 1201
    const tokenNull = registerBlockNoteUploadToken(editorId, null)
    markBlockNoteUploadCompleted(tokenNull, '/api/attachments/same', 1000)

    // Pre-existing or newly added blocks must never settle a null-blockId token.
    reconcileBlockNoteEditorChange(editorId, editor)
    expect(hasPendingAttachmentMutations()).toBe(true)

    doc = [
      { id: 'existing-1', props: { url: '/api/attachments/same' } },
      { id: 'new-1', props: { url: '/api/attachments/same' } }
    ]
    reconcileBlockNoteEditorChange(editorId, editor)
    expect(hasPendingAttachmentMutations()).toBe(true)

    // Editor unmount releases remaining null-blockId tokens cleanly.
    releaseBlockNoteEditorTokens(editorId)
    expect(hasPendingAttachmentMutations()).toBe(false)

    // Normal blockId-scoped token settles only when its own block carries the expected URL
    // (another block with the same URL must not settle it while blk-1 still exists).
    const tokenWithId = registerBlockNoteUploadToken(editorId, 'blk-1')
    markBlockNoteUploadCompleted(tokenWithId, '/api/attachments/shared', 2000)

    doc = [
      { id: 'blk-1', props: {} },
      { id: 'other-1', props: { url: '/api/attachments/shared' } }
    ]
    reconcileBlockNoteEditorChange(editorId, editor)
    expect(hasPendingAttachmentMutations()).toBe(true)

    doc = [
      { id: 'other-1', props: { url: '/api/attachments/shared' } },
      { id: 'blk-1', props: { url: '/api/attachments/shared' } }
    ]
    reconcileBlockNoteEditorChange(editorId, editor)
    expect(hasPendingAttachmentMutations()).toBe(false)
  })

  it('F15: runDualSurfaceFlushAndVerify re-drains when editor identity changes during flush', async () => {
    const makeHandle = (rev: number) => ({
      setPaused: () => {},
      waitForIdle: async () => {},
      acknowledgeOrDiscardRevision: () => true,
      getCurrentRevision: () => rev,
      getPendingSnapshot: () => null
    })

    // Case 1: pageId changes during pass 1, then stays stable during pass 2 -> settles after re-drain.
    let activePageId = 'page-1'
    let activeHandle = makeHandle(1)
    let flushCount = 0
    const swapOnceSurface: FlushableSurface = {
      flush: async () => {
        flushCount += 1
        if (flushCount === 1) {
          activePageId = 'page-2'
          activeHandle = makeHandle(0)
        }
        return true
      },
      getSettlementSnapshot: () => ({
        kind: 'autosave',
        pageId: activePageId,
        handle: activeHandle
      })
    }
    const swapOnceResult = await runDualSurfaceFlushAndVerify([swapOnceSurface])
    expect(swapOnceResult).toEqual({ ok: true })
    expect(flushCount).toBe(2)

    // Case 2: pageId changes on both passes -> fails closed as unsettled.
    let thrashIdx = 0
    let thrashFlushes = 0
    const thrashSurface: FlushableSurface = {
      flush: async () => {
        thrashFlushes += 1
        thrashIdx += 1
        return true
      },
      getSettlementSnapshot: () => ({
        kind: 'autosave',
        pageId: `page-${thrashIdx}`,
        handle: makeHandle(0)
      })
    }
    const thrashResult = await runDualSurfaceFlushAndVerify([thrashSurface])
    expect(thrashResult).toEqual({ ok: false, reason: 'unsettled' })
    expect(thrashFlushes).toBe(2)
    expect(thrashIdx).toBe(2)

    // Case 3: same pageId, autosave handle replaced with EQUAL revision -> must re-drain.
    let samePageHandle = makeHandle(3)
    let equalRevFlushes = 0
    const equalRevResult = await runDualSurfaceFlushAndVerify([
      {
        flush: async () => {
          equalRevFlushes += 1
          if (equalRevFlushes === 1) samePageHandle = makeHandle(3)
          return true
        },
        getSettlementSnapshot: () => ({
          kind: 'autosave',
          pageId: 'same-page',
          handle: samePageHandle
        })
      }
    ])
    expect(equalRevResult).toEqual({ ok: true })
    expect(equalRevFlushes).toBe(2)

    // Case 4: same pageId, autosave handle replaced with LOWER revision -> must re-drain.
    let lowerRevHandle = makeHandle(5)
    let lowerRevFlushes = 0
    const lowerRevResult = await runDualSurfaceFlushAndVerify([
      {
        flush: async () => {
          lowerRevFlushes += 1
          if (lowerRevFlushes === 1) lowerRevHandle = makeHandle(1)
          return true
        },
        getSettlementSnapshot: () => ({
          kind: 'autosave',
          pageId: 'same-page',
          handle: lowerRevHandle
        })
      }
    ])
    expect(lowerRevResult).toEqual({ ok: true })
    expect(lowerRevFlushes).toBe(2)

    // Case 5: same pageId, handle replaced on BOTH passes with equal revision -> fails closed.
    let persistentFlushes = 0
    const persistentResult = await runDualSurfaceFlushAndVerify([
      {
        flush: async () => {
          persistentFlushes += 1
          return true
        },
        getSettlementSnapshot: () => ({
          kind: 'autosave',
          pageId: 'same-page',
          handle: makeHandle(2)
        })
      }
    ])
    expect(persistentResult).toEqual({ ok: false, reason: 'unsettled' })
    expect(persistentFlushes).toBe(2)
  })

  it('F13: buildDualCloseSurfaces reads updated editor refs live instead of capturing stale callbacks', async () => {
    const cleanSnap = (pageId: string): SurfaceSettlementSnapshot => ({
      kind: 'file',
      pageId,
      dirty: false,
      saving: false,
      converting: false,
      hasPendingRetry: false
    })
    const calls: string[] = []
    const quickEditRef: { current: FlushableSurface | null } = {
      current: {
        flush: async () => {
          calls.push('quick-v1-flush')
          return true
        },
        getSettlementSnapshot: () => {
          calls.push('quick-v1-snap')
          return cleanSnap('quick-1')
        }
      }
    }
    const mainFlushRef: { current: (() => Promise<boolean | 'cancelled'>) | null } = {
      current: async () => {
        calls.push('main-v1-flush')
        return true
      }
    }
    const mainSettlementRef: {
      current: (() => SurfaceSettlementSnapshot | null) | null
    } = {
      current: () => {
        calls.push('main-v1-snap')
        return cleanSnap('main-1')
      }
    }

    const surfaces = buildDualCloseSurfaces(quickEditRef, mainFlushRef, mainSettlementRef)

    // Swap all refs after buildDualCloseSurfaces() was called, before flush runs.
    quickEditRef.current = {
      flush: async () => {
        calls.push('quick-v2-flush')
        return true
      },
      getSettlementSnapshot: () => {
        calls.push('quick-v2-snap')
        return cleanSnap('quick-2')
      }
    }
    mainFlushRef.current = async () => {
      calls.push('main-v2-flush')
      return true
    }
    mainSettlementRef.current = () => {
      calls.push('main-v2-snap')
      return cleanSnap('main-2')
    }

    const result = await runDualSurfaceFlushAndVerify(surfaces)
    expect(result.ok).toBe(true)
    expect(calls).toContain('quick-v2-flush')
    expect(calls).toContain('quick-v2-snap')
    expect(calls).toContain('main-v2-flush')
    expect(calls).toContain('main-v2-snap')
    expect(calls.some((c) => c.includes('-v1-'))).toBe(false)

    // Refs starting as null at buildDualCloseSurfaces() time must still be flushed if mounted later.
    const lateCalls: string[] = []
    const lateQuickRef: { current: FlushableSurface | null } = { current: null }
    const lateMainFlushRef: { current: (() => Promise<boolean | 'cancelled'>) | null } = {
      current: null
    }
    const lateMainSnapRef: { current: (() => SurfaceSettlementSnapshot | null) | null } = {
      current: null
    }
    const lateSurfaces = buildDualCloseSurfaces(lateQuickRef, lateMainFlushRef, lateMainSnapRef)
    lateQuickRef.current = {
      flush: async () => {
        lateCalls.push('late-quick-flush')
        return true
      },
      getSettlementSnapshot: () => cleanSnap('late-quick')
    }
    lateMainFlushRef.current = async () => {
      lateCalls.push('late-main-flush')
      return true
    }
    lateMainSnapRef.current = () => cleanSnap('late-main')
    const lateResult = await runDualSurfaceFlushAndVerify(lateSurfaces)
    expect(lateResult.ok).toBe(true)
    expect(lateCalls).toEqual(['late-quick-flush', 'late-main-flush'])
  })
})
