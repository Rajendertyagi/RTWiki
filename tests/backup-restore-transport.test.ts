import { afterEach, describe, expect, it } from 'bun:test'
import {
  fetchRestoreStatus,
  parseBackendRestoreOperation,
  parseRestoreStatusRead,
  parseStartupRecoveryPayload,
  rehydrateStoredOp,
  resolveStartupState,
  type StartupRecoveryPayload,
  type StoredRestoreOperation,
  startRestore,
  withTimeout
} from '../src/web/services/backup-api.js'

const originalFetch = globalThis.fetch
function mockFetch(fn: (...args: unknown[]) => unknown): void {
  globalThis.fetch = fn as unknown as typeof fetch
}
afterEach(() => {
  globalThis.fetch = originalFetch
})

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' }
  })
}

const backendOp = {
  operationId: 'op-1',
  stage: 'accepted',
  state: 'starting',
  candidateFilename: 'rtwiki-backup-daily',
  preRestoreFilename: null,
  workerState: 'open',
  updatedAt: null,
  detail: null
} as const

describe('backup restore transport (Slice 3)', () => {
  it('rejects backend sentinel/state-stage mismatches', () => {
    expect(parseBackendRestoreOperation(backendOp)).not.toBeNull()
    expect(parseBackendRestoreOperation({ ...backendOp, state: 'outcome-unknown' })).toBeNull()
    expect(parseBackendRestoreOperation({ ...backendOp, stage: 'unknown' })).toBeNull()
    expect(
      parseBackendRestoreOperation({ ...backendOp, stage: 'succeeded', state: 'starting' })
    ).toBeNull()
    expect(parseBackendRestoreOperation({ ...backendOp, workerState: 'bogus' })).toBeNull()
  })

  it('rehydrates stored op explicitly', () => {
    const unknown: StoredRestoreOperation = {
      operationId: 'op-u',
      state: 'outcome-unknown',
      stage: 'unknown',
      workerState: 'unknown',
      detail: 'd',
      bootId: 'b1'
    }
    expect(rehydrateStoredOp(unknown)).toEqual({
      operationId: 'op-u',
      stage: 'unknown',
      state: 'outcome-unknown',
      candidateFilename: null,
      preRestoreFilename: null,
      workerState: 'unknown',
      updatedAt: null,
      detail: 'd'
    })
    const active: StoredRestoreOperation = {
      operationId: 'op-a',
      state: 'running',
      stage: 'validating',
      workerState: 'open',
      detail: null,
      bootId: 'b1'
    }
    expect(rehydrateStoredOp(active)).toEqual({
      operationId: 'op-a',
      stage: 'validating',
      state: 'running',
      candidateFilename: null,
      preRestoreFilename: null,
      workerState: 'open',
      updatedAt: null,
      detail: null
    })
  })

  it('startRestore accepts only strict 202', async () => {
    mockFetch(async () =>
      jsonResponse({ ok: true, operationId: 'op-1', stage: 'accepted', state: 'starting' }, 202)
    )
    await expect(startRestore('rtwiki-backup-daily', 'tok', 'op-1')).resolves.toEqual({
      ok: true,
      operationId: 'op-1',
      stage: 'accepted',
      state: 'starting'
    })

    mockFetch(async () =>
      jsonResponse({ ok: true, operationId: 'other', stage: 'accepted', state: 'starting' }, 202)
    )
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'ambiguous-202' }
    })

    mockFetch(async () => jsonResponse({ ok: true }, 202))
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'ambiguous-202' }
    })
  })

  it('startRestore classifies 409 duplicate operation as spec requires', async () => {
    mockFetch(async () => jsonResponse({ ok: false, reason: { kind: 'duplicate-operation' } }, 409))
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      duplicate: true,
      reason: { kind: 'duplicate-operation', operationId: 'op-1' }
    })

    mockFetch(async () =>
      jsonResponse({ ok: false, reason: { kind: 'duplicate-operation', operationId: 'op-1' } }, 409)
    )
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      duplicate: true
    })

    mockFetch(async () =>
      jsonResponse(
        { ok: false, reason: { kind: 'duplicate-operation', operationId: 'op-other' } },
        409
      )
    )
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'mismatched-duplicate-operation-id' }
    })
  })

  it('startRestore treats definite refusals as refusals and unknown outcomes as unknown', async () => {
    mockFetch(async () =>
      jsonResponse({ ok: false, reason: { kind: 'invalid-shutdown-token' } }, 403)
    )
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      definite: true,
      reason: { kind: 'invalid-shutdown-token' }
    })

    // 413 and 415 with validated invalid-request refusal are definite pre-acceptance rejections.
    for (const [status, message] of [
      [413, 'Request body too large'],
      [415, 'Content-Type must be application/json']
    ] as const) {
      mockFetch(async () =>
        jsonResponse(
          { ok: false, error: message, reason: { kind: 'invalid-request', message } },
          status
        )
      )
      const result = await startRestore('f', 't', 'op-1')
      expect(result).toEqual({
        ok: false,
        definite: true,
        reason: { kind: 'invalid-request' }
      })
      expect('outcomeUnknown' in result).toBe(false)

      // Malformed body or unexpected refusal kind on 413/415 stays conservatively outcome-unknown.
      mockFetch(async () => jsonResponse({ error: message }, status))
      await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
        ok: false,
        outcomeUnknown: true,
        operationId: 'op-1',
        reason: { kind: 'invalid-response' },
        detail: `http-${status}`
      })

      mockFetch(async () =>
        jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, status)
      )
      await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
        ok: false,
        outcomeUnknown: true,
        operationId: 'op-1',
        reason: { kind: 'invalid-candidate' },
        detail: 'unknown-refusal-kind'
      })
    }

    // Unknown refusal kind must remain ambiguous (never definite refusal).
    mockFetch(async () => jsonResponse({ ok: false, reason: { kind: 'some-future-refusal' } }, 409))
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'some-future-refusal' }
    })

    // restore-in-progress conflicting with the submitted operationId must remain ambiguous
    mockFetch(async () =>
      jsonResponse({ ok: false, reason: { kind: 'restore-in-progress', operationId: 'op-1' } }, 409)
    )
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'restore-in-progress' }
    })

    // restore-in-progress for a different active operation is a definite pre-acceptance refusal
    mockFetch(async () =>
      jsonResponse(
        { ok: false, reason: { kind: 'restore-in-progress', operationId: 'op-other' } },
        409
      )
    )
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      definite: true,
      reason: { kind: 'restore-in-progress', operationId: 'op-other' }
    })

    mockFetch(async () => jsonResponse({ nope: true }, 503))
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'server-unavailable' }
    })

    mockFetch(async () => {
      throw new Error('offline')
    })
    await expect(startRestore('f', 't', 'op-1')).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      reason: { kind: 'network-error' }
    })
  })

  it('startRestore enforces timeout (outcome unknown)', async () => {
    mockFetch(async (...args: unknown[]) => {
      const init = (args[1] ?? {}) as RequestInit
      return await new Promise<Response>((_resolve, reject) => {
        init.signal?.addEventListener('abort', () => reject(new Error('aborted')), { once: true })
      })
    })
    const timers: Array<() => void> = []
    const timer = {
      setTimeout: (fn: () => void) => {
        timers.push(fn)
        return 1 as unknown as ReturnType<typeof setTimeout>
      },
      clearTimeout: () => {}
    }
    const pending = startRestore('f', 't', 'op-1', { timeoutMs: 10, timer })
    timers[0]?.()
    await expect(pending).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1'
    })
  })

  it('startRestore enforces timeout while response body stalls after headers', async () => {
    mockFetch(async (...args: unknown[]) => {
      const init = (args[1] ?? {}) as RequestInit
      return {
        status: 202,
        ok: true,
        json: () =>
          new Promise<unknown>((_resolve, reject) => {
            init.signal?.addEventListener('abort', () => reject(new Error('body aborted')), {
              once: true
            })
          })
      } as unknown as Response
    })
    const timers: Array<() => void> = []
    const timer = {
      setTimeout: (fn: () => void) => {
        timers.push(fn)
        return 1 as unknown as ReturnType<typeof setTimeout>
      },
      clearTimeout: () => {}
    }
    const pending = startRestore('f', 't', 'op-1', { timeoutMs: 10, timer })
    await Promise.resolve()
    timers[0]?.()
    await expect(pending).resolves.toMatchObject({
      ok: false,
      outcomeUnknown: true,
      operationId: 'op-1',
      detail: 'timeout'
    })
  })

  it('fetchRestoreStatus enforces timeout while response body stalls after headers', async () => {
    mockFetch(async (...args: unknown[]) => {
      const init = (args[1] ?? {}) as RequestInit
      return {
        status: 200,
        ok: true,
        json: () =>
          new Promise<unknown>((_resolve, reject) => {
            init.signal?.addEventListener('abort', () => reject(new Error('body aborted')), {
              once: true
            })
          })
      } as unknown as Response
    })
    const timers: Array<() => void> = []
    const timer = {
      setTimeout: (fn: () => void) => {
        timers.push(fn)
        return 1 as unknown as ReturnType<typeof setTimeout>
      },
      clearTimeout: () => {}
    }
    const pending = fetchRestoreStatus('op-1', { timeoutMs: 10, timer })
    await Promise.resolve()
    timers[0]?.()
    await expect(pending).resolves.toEqual({ kind: 'unreachable' })
  })

  it('fetchRestoreStatus maps statuses per spec', async () => {
    mockFetch(async () =>
      jsonResponse({ operation: backendOp, restoreReady: false, bootId: 'boot-1' }, 200)
    )
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({
      kind: 'found',
      operation: backendOp,
      restoreReady: false,
      bootId: 'boot-1'
    })

    mockFetch(async () =>
      jsonResponse({ operation: null, restoreReady: true, bootId: 'boot-1' }, 200)
    )
    await expect(fetchRestoreStatus()).resolves.toEqual({
      kind: 'none',
      restoreReady: true,
      bootId: 'boot-1'
    })

    // By-ID HTTP 200 with operation: null must be rejected as invalid
    mockFetch(async () =>
      jsonResponse({ operation: null, restoreReady: true, bootId: 'boot-1' }, 200)
    )
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () =>
      jsonResponse(
        { error: 'Unknown restore operation', restoreReady: true, bootId: 'boot-2' },
        404
      )
    )
    await expect(fetchRestoreStatus('op-missing')).resolves.toEqual({
      kind: 'unknown',
      restoreReady: true,
      bootId: 'boot-2'
    })

    mockFetch(async () =>
      jsonResponse(
        { error: 'Unknown restore operation', restoreReady: true, bootId: 'boot-2' },
        404
      )
    )
    await expect(fetchRestoreStatus()).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () =>
      jsonResponse({ error: 'Restore status is unavailable', detail: 'locked' }, 503)
    )
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({
      kind: 'unavailable',
      detail: 'locked'
    })

    mockFetch(async () => jsonResponse({ oops: true }, 500))
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({
      kind: 'unavailable',
      detail: 'http-500'
    })

    mockFetch(async () => {
      throw new Error('offline')
    })
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'unreachable' })
  })

  it('fetchRestoreStatus rejects invalid/mismatched/missing-field payloads', async () => {
    mockFetch(async () =>
      jsonResponse(
        { operation: { ...backendOp, state: 'outcome-unknown' }, restoreReady: true, bootId: 'b' },
        200
      )
    )
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () =>
      jsonResponse({ operation: backendOp, restoreReady: true, bootId: 'b' }, 200)
    )
    await expect(fetchRestoreStatus('op-other')).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () => jsonResponse({ operation: backendOp }, 200))
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () => jsonResponse({ operation: null }, 200))
    await expect(fetchRestoreStatus()).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () => jsonResponse({ error: 'Unknown restore operation' }, 404))
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () =>
      jsonResponse(
        { operation: { ...backendOp, workerState: undefined }, restoreReady: true, bootId: 'b' },
        200
      )
    )
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () => jsonResponse({ operation: null, restoreReady: 'yes', bootId: 'b' }, 200))
    await expect(fetchRestoreStatus()).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () => jsonResponse({ operation: null, restoreReady: true, bootId: '' }, 200))
    await expect(fetchRestoreStatus()).resolves.toEqual({ kind: 'invalid' })

    mockFetch(async () => jsonResponse({ restoreReady: true }, 404))
    await expect(fetchRestoreStatus('op-1')).resolves.toEqual({ kind: 'invalid' })
  })

  it('parses desktop IPC restore status and startup recovery payload', () => {
    expect(
      parseRestoreStatusRead({ kind: 'found', operation: backendOp, restoreReady: false }, 'op-1')
    ).not.toBeNull()
    expect(
      parseRestoreStatusRead(
        { kind: 'found', operation: backendOp, restoreReady: false },
        'op-other'
      )
    ).toBeNull()
    expect(parseRestoreStatusRead({ kind: 'not_found', restoreReady: true })).toEqual({
      kind: 'not_found',
      restoreReady: true
    })
    expect(parseRestoreStatusRead({ kind: 'unavailable', detail: 'busy' })).toEqual({
      kind: 'unavailable',
      detail: 'busy'
    })
    expect(
      parseRestoreStatusRead({ type: 'found', operation: backendOp, restoreReady: false })
    ).toBeNull()
    expect(
      parseRestoreStatusRead({
        kind: 'found',
        operation: { ...backendOp, state: 'outcome-unknown' },
        restoreReady: false
      })
    ).toBeNull()
    const payload: StartupRecoveryPayload = {
      kind: 'needs_recovery',
      detail: 'db needs recovery',
      dataDir: 'D:/data',
      preservedFilename: null
    }
    expect(parseStartupRecoveryPayload(payload)).toEqual(payload)
    expect(parseStartupRecoveryPayload({ ...payload, kind: 'bad' })).toBeNull()
  })

  it('withTimeout rejects on timer', async () => {
    const timers: Array<() => void> = []
    const timer = {
      setTimeout: (fn: () => void) => {
        timers.push(fn)
        return 1 as unknown as ReturnType<typeof setTimeout>
      },
      clearTimeout: () => {}
    }
    const pending = withTimeout(new Promise(() => {}), 10, timer)
    timers[0]?.()
    await expect(pending).rejects.toThrow('timeout')
  })
})

describe('resolveStartupState', () => {
  const stored = (overrides: Partial<StoredRestoreOperation> = {}): StoredRestoreOperation => ({
    operationId: 'op-1',
    state: 'starting',
    stage: 'accepted',
    workerState: 'open',
    detail: null,
    bootId: 'boot-old',
    ...overrides
  })

  it('handles found/none/invalid/unavailable rows', () => {
    expect(
      resolveStartupState(
        { kind: 'found', operation: backendOp, restoreReady: false, bootId: 'b' },
        null
      ).startupOutcome
    ).toBe('ready')
    expect(
      resolveStartupState({ kind: 'none', restoreReady: true, bootId: 'b' }, null)
    ).toMatchObject({ startupOutcome: 'ready', restoreReady: true, operation: null })
    expect(
      resolveStartupState({ kind: 'none', restoreReady: false, bootId: 'b' }, null)
    ).toMatchObject({ startupOutcome: 'blocked', restoreReady: false })
    expect(resolveStartupState({ kind: 'unavailable', detail: 'x' }, null)).toMatchObject({
      startupOutcome: 'blocked',
      restoreReady: false
    })
    expect(resolveStartupState({ kind: 'invalid' }, null)).toMatchObject({
      startupOutcome: 'blocked',
      restoreReady: false
    })
  })

  it('handles unknown by-id rows for settled and unresolved stored ops', () => {
    expect(
      resolveStartupState(
        { kind: 'unknown', restoreReady: true, bootId: 'boot-new' },
        stored({ state: 'succeeded', stage: 'succeeded' })
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      operation: null,
      clearSessionStorage: true,
      shouldReconcileById: false
    })
    expect(
      resolveStartupState(
        { kind: 'unknown', restoreReady: false, bootId: 'boot-new' },
        stored({ state: 'failed', stage: 'failed' })
      )
    ).toMatchObject({
      startupOutcome: 'blocked',
      clearSessionStorage: false
    })
    expect(
      resolveStartupState(
        { kind: 'unknown', restoreReady: true, bootId: 'boot-new' },
        stored({ state: 'starting' })
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      operation: null,
      clearSessionStorage: true,
      shouldReconcileById: false
    })
    expect(
      resolveStartupState(
        { kind: 'unknown', restoreReady: true, bootId: 'boot-old' },
        stored({ state: 'starting' })
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      clearSessionStorage: false,
      shouldReconcileById: true,
      operation: { operationId: 'op-1', state: 'outcome-unknown', stage: 'unknown' }
    })
    expect(
      resolveStartupState(
        { kind: 'unknown', restoreReady: false, bootId: 'boot-new' },
        stored({ state: 'needs_recovery', stage: 'needs_recovery' })
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      restoreReady: false,
      clearSessionStorage: false,
      shouldReconcileById: false,
      operation: { operationId: 'op-1', state: 'needs_recovery', stage: 'needs_recovery' }
    })
  })

  it('handles no-id none + stored op using byIdResult (spec table)', () => {
    // settled stored + by-id found terminal
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'succeeded', stage: 'succeeded' }),
        undefined,
        {
          kind: 'found',
          operation: { ...backendOp, state: 'succeeded', stage: 'succeeded' },
          restoreReady: true,
          bootId: 'b2'
        }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      operation: null,
      restoreReady: true,
      bootId: 'b2',
      clearSessionStorage: true,
      shouldReconcileById: false
    })
    // unresolved stored + by-id found terminal -> MUST adopt terminal op (do not clear) and propagate latest bootId
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'starting' }),
        undefined,
        {
          kind: 'found',
          operation: { ...backendOp, state: 'succeeded', stage: 'succeeded' },
          restoreReady: false,
          bootId: 'b2'
        }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      operation: { ...backendOp, state: 'succeeded', stage: 'succeeded' },
      restoreReady: false,
      bootId: 'b2',
      clearSessionStorage: false,
      shouldReconcileById: false
    })
    // settled stored + by-id unknown
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'failed', stage: 'failed' }),
        undefined,
        { kind: 'unknown', restoreReady: true, bootId: 'b2' }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      operation: null,
      restoreReady: true,
      bootId: 'b2',
      clearSessionStorage: true
    })
    // unsettled stored + by-id found active
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'starting' }),
        undefined,
        {
          kind: 'found',
          operation: { ...backendOp, state: 'running', stage: 'validating' },
          restoreReady: false,
          bootId: 'b2'
        }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      restoreReady: false,
      bootId: 'b2',
      clearSessionStorage: false,
      shouldReconcileById: false,
      operation: { state: 'running' }
    })
    // unresolved same-boot by-id unknown
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'starting', bootId: 'b1' }),
        undefined,
        { kind: 'unknown', restoreReady: true, bootId: 'b1' }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      bootId: 'b1',
      clearSessionStorage: false,
      shouldReconcileById: true,
      operation: { state: 'outcome-unknown' }
    })
    // unresolved null bootId by-id unknown -> never clear on 404 alone
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'starting', bootId: null }),
        undefined,
        { kind: 'unknown', restoreReady: true, bootId: 'b1' }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      bootId: 'b1',
      clearSessionStorage: false,
      shouldReconcileById: true,
      operation: { state: 'outcome-unknown' }
    })
    // fresh boot by-id unknown (consistent no-ID and by-ID ready + bootId)
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b2' },
        stored({ state: 'starting', bootId: 'old' }),
        undefined,
        { kind: 'unknown', restoreReady: true, bootId: 'b2' }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      bootId: 'b2',
      clearSessionStorage: true,
      shouldReconcileById: false,
      operation: null
    })
    // conflicting readiness (no-ID false, by-ID true, different bootId) -> MUST NOT clear unresolved op
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: false, bootId: 'b2' },
        stored({ state: 'starting', bootId: 'old' }),
        undefined,
        { kind: 'unknown', restoreReady: true, bootId: 'b2' }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      bootId: 'b2',
      clearSessionStorage: false,
      shouldReconcileById: true,
      operation: { state: 'outcome-unknown' }
    })
    // conflicting bootId between no-ID and by-ID -> MUST NOT clear unresolved op
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'starting', bootId: 'old' }),
        undefined,
        { kind: 'unknown', restoreReady: true, bootId: 'b2' }
      )
    ).toMatchObject({
      startupOutcome: 'ready',
      bootId: 'b2',
      clearSessionStorage: false,
      shouldReconcileById: true,
      operation: { state: 'outcome-unknown' }
    })
    // by-id unavailable
    expect(
      resolveStartupState(
        { kind: 'none', restoreReady: true, bootId: 'b1' },
        stored({ state: 'starting' }),
        undefined,
        { kind: 'unavailable', detail: 'x' }
      )
    ).toMatchObject({
      startupOutcome: 'blocked',
      restoreReady: false,
      bootId: 'b1',
      clearSessionStorage: false,
      shouldReconcileById: false
    })
  })

  it('fetchRestoreStatus short-circuits when timeoutMs <= 0 without calling fetch', async () => {
    let called = false
    mockFetch(async () => {
      called = true
      return jsonResponse({ operation: null, restoreReady: true, bootId: 'b' }, 200)
    })
    await expect(fetchRestoreStatus(undefined, { timeoutMs: 0 })).resolves.toEqual({
      kind: 'unreachable'
    })
    expect(called).toBe(false)
  })

  it('preserves unsettled stored operation on transient unavailable/invalid HTTP responses', () => {
    expect(resolveStartupState({ kind: 'unavailable', detail: 'locked' }, stored())).toMatchObject({
      startupOutcome: 'blocked',
      operation: { operationId: 'op-1', state: 'starting', stage: 'accepted' },
      restoreReady: false,
      bootId: 'boot-old',
      clearSessionStorage: false,
      shouldReconcileById: false
    })
    expect(
      resolveStartupState(
        { kind: 'invalid' },
        stored({ state: 'needs_recovery', stage: 'needs_recovery' })
      )
    ).toMatchObject({
      startupOutcome: 'blocked',
      operation: { operationId: 'op-1', state: 'needs_recovery', stage: 'needs_recovery' },
      restoreReady: false,
      bootId: 'boot-old'
    })
  })

  it('handles unreachable desktop/browser rows', () => {
    const payload: StartupRecoveryPayload = {
      kind: 'needs_recovery',
      detail: 'x',
      dataDir: 'D:/data',
      preservedFilename: null
    }
    expect(
      resolveStartupState({ kind: 'unreachable' }, stored(), { kind: 'startup_recovery', payload })
    ).toMatchObject({ startupOutcome: 'blocked', startupRecovery: payload, restoreReady: false })
    expect(
      resolveStartupState({ kind: 'unreachable' }, stored(), {
        kind: 'status',
        status: { kind: 'found', operation: backendOp, restoreReady: false }
      })
    ).toMatchObject({ startupOutcome: 'ready', operation: backendOp, restoreReady: false })
    expect(
      resolveStartupState({ kind: 'unreachable' }, stored(), {
        kind: 'status',
        status: { kind: 'not_found', restoreReady: true }
      })
    ).toMatchObject({
      startupOutcome: 'blocked',
      operation: { operationId: 'op-1', state: 'starting' },
      bootId: 'boot-old',
      restoreReady: false
    })
    expect(
      resolveStartupState({ kind: 'unreachable' }, stored(), { kind: 'unavailable' })
    ).toMatchObject({
      startupOutcome: 'blocked',
      operation: { operationId: 'op-1', state: 'starting' },
      bootId: 'boot-old',
      restoreReady: false
    })
    expect(resolveStartupState({ kind: 'unreachable' }, stored())).toMatchObject({
      startupOutcome: 'blocked',
      operation: { operationId: 'op-1', state: 'starting', stage: 'accepted' },
      restoreReady: false,
      clearSessionStorage: false,
      shouldReconcileById: false
    })
  })
})
