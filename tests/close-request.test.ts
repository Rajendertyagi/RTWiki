import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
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
import {
  type CloseRequestController,
  computeEditingLocked,
  resetCloseRequestAdapterForTests,
  setCloseRequestAdapterForTests,
  useCloseRequest
} from '../src/web/hooks/use-close-request.js'
import {
  type DualFlushResult,
  engageCloseQuiescence,
  isCloseQuiesced,
  registerCompositionProbe,
  registerQuiesceContainer,
  releaseCloseQuiescence,
  resetCloseQuiesceForTests,
  runDualSurfaceFlushAndVerify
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
          handle: {
            setPaused: () => {},
            waitForIdle: async () => {},
            acknowledgeOrDiscardRevision: () => true,
            getCurrentRevision: () => rev,
            getPendingSnapshot: () => pending
          }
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
      computeEditingLocked({ ...clean, snapshot: closeSnap({ shutdownAction: 'quit', shutdownSequence: 1 }) })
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
      pending: { requestId: 10, revision: 1, sources: ['window-close'], effectiveAction: 'minimize' }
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
            pending: { requestId: 9, revision: 1, sources: ['stop-server'], effectiveAction: 'stop-server' }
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
    expect(calls.some((c) => c.cmd === 'begin_close_request' && c.args?.source === 'stop-server')).toBe(
      true
    )

    await act(async () => {
      await captured?.forceQuit()
    })
    expect(calls.some((c) => c.cmd === 'quit_application')).toBe(true)
  })
})
