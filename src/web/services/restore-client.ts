import { SHUTDOWN_TOKEN_HEADER } from '@rtwiki/shared/constants'
import { z } from 'zod'
import { readJson } from './backup-management-api.js'
import {
  RestoreStatusFoundSchema,
  RestoreStatusNoneSchema,
  type RestoreStatusResult,
  RestoreStatusUnknownSchema
} from './restore-contract.js'

export interface TimerAdapter {
  setTimeout: (fn: () => void, ms: number) => ReturnType<typeof globalThis.setTimeout>
  clearTimeout: (id: ReturnType<typeof globalThis.setTimeout>) => void
}

const defaultTimerAdapter: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

export function withTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
  timerAdapter: TimerAdapter = defaultTimerAdapter
): Promise<T> {
  if (timeoutMs <= 0) {
    return Promise.reject(new Error('timeout'))
  }
  return new Promise<T>((resolve, reject) => {
    let settled = false
    const timer = timerAdapter.setTimeout(() => {
      if (settled) return
      settled = true
      reject(new Error('timeout'))
    }, timeoutMs)
    promise.then(
      (value) => {
        if (settled) return
        settled = true
        timerAdapter.clearTimeout(timer)
        resolve(value)
      },
      (error) => {
        if (settled) return
        settled = true
        timerAdapter.clearTimeout(timer)
        reject(error)
      }
    )
  })
}

async function fetchJsonWithTimeout(
  input: string,
  init: RequestInit,
  timeoutMs: number,
  timerAdapter: TimerAdapter = defaultTimerAdapter,
  externalSignal?: AbortSignal
): Promise<{ res: Response; body: unknown }> {
  if (timeoutMs <= 0) throw new Error('timeout')
  const controller = new AbortController()
  let timedOut = false
  const onAbort = () => controller.abort()
  if (externalSignal) {
    if (externalSignal.aborted) controller.abort()
    else externalSignal.addEventListener('abort', onAbort, { once: true })
  }
  const timer = timerAdapter.setTimeout(() => {
    timedOut = true
    controller.abort()
  }, timeoutMs)
  try {
    const res = await fetch(input, { ...init, signal: controller.signal })
    const body = await readJson(res, controller.signal)
    if (timedOut) throw new Error('timeout')
    return { res, body }
  } catch (error) {
    if (timedOut) throw new Error('timeout')
    throw error
  } finally {
    timerAdapter.clearTimeout(timer)
    if (externalSignal) externalSignal.removeEventListener('abort', onAbort)
  }
}

const RestoreRefusalReasonSchema = z.object({
  kind: z.string().min(1),
  operationId: z.string().min(1).optional()
})

const RestoreRefusalSchema = z.object({
  ok: z.literal(false),
  reason: RestoreRefusalReasonSchema
})

const RestoreAcceptedSchema = z.object({
  ok: z.literal(true),
  operationId: z.string().min(1),
  stage: z.literal('accepted'),
  state: z.literal('starting')
})

export type RestoreStartResult =
  | { ok: true; operationId: string; stage: 'accepted'; state: 'starting' }
  | { ok: false; reason: { kind: string; operationId?: string }; definite?: true; duplicate?: true }
  | {
      ok: false
      outcomeUnknown: true
      operationId: string
      reason: { kind: string }
      detail: string
    }

export async function startRestore(
  filename: string,
  token: string,
  operationId: string,
  options?: { timeoutMs?: number; timer?: TimerAdapter }
): Promise<RestoreStartResult> {
  const timeoutMs = options?.timeoutMs ?? 10_000
  const timer = options?.timer ?? defaultTimerAdapter
  let res: Response
  let body: unknown
  try {
    const fetched = await fetchJsonWithTimeout(
      '/api/backup/restore',
      {
        method: 'POST',
        headers: { 'content-type': 'application/json', [SHUTDOWN_TOKEN_HEADER]: token },
        body: JSON.stringify({ file: filename, operationId })
      },
      timeoutMs,
      timer
    )
    res = fetched.res
    body = fetched.body
  } catch (error) {
    return {
      ok: false,
      outcomeUnknown: true,
      operationId,
      reason: { kind: 'network-error' },
      detail: error instanceof Error ? error.message : String(error)
    }
  }

  if (res.status === 202) {
    const accepted = RestoreAcceptedSchema.safeParse(body)
    if (accepted.success && accepted.data.operationId === operationId) {
      return {
        ok: true,
        operationId,
        stage: 'accepted',
        state: 'starting'
      }
    }
    return {
      ok: false,
      outcomeUnknown: true,
      operationId,
      reason: { kind: 'ambiguous-202' },
      detail: 'ambiguous-or-malformed-202'
    }
  }

  const refusal = RestoreRefusalSchema.safeParse(body)
  if (res.status === 409 && refusal.success && refusal.data.reason.kind === 'duplicate-operation') {
    const reasonOperationId = refusal.data.reason.operationId
    if (reasonOperationId === undefined || reasonOperationId === operationId) {
      return {
        ok: false,
        duplicate: true,
        reason: { kind: 'duplicate-operation', operationId }
      }
    }
    return {
      ok: false,
      outcomeUnknown: true,
      operationId,
      reason: { kind: 'mismatched-duplicate-operation-id' },
      detail: 'duplicate-operation-id-mismatch'
    }
  }

  if ((res.status === 400 || res.status === 403 || res.status === 409) && refusal.success) {
    const kind = refusal.data.reason.kind
    if (kind === 'restore-in-progress') {
      const reasonOpId = refusal.data.reason.operationId
      if (reasonOpId && reasonOpId !== operationId) {
        return { ok: false, definite: true, reason: refusal.data.reason }
      }
      return {
        ok: false,
        outcomeUnknown: true,
        operationId,
        reason: { kind: 'restore-in-progress' },
        detail: 'restore-in-progress'
      }
    }
    const definiteKinds = new Set([
      'invalid-shutdown-token',
      'invalid-request',
      'invalid-candidate',
      'admission-closed',
      'restore-history-unavailable'
    ])
    if (definiteKinds.has(kind)) {
      return { ok: false, definite: true, reason: refusal.data.reason }
    }
    return {
      ok: false,
      outcomeUnknown: true,
      operationId,
      reason: { kind },
      detail: 'unknown-refusal-kind'
    }
  }

  if ((res.status === 413 || res.status === 415) && refusal.success) {
    if (refusal.data.reason.kind === 'invalid-request') {
      return { ok: false, definite: true, reason: refusal.data.reason }
    }
    return {
      ok: false,
      outcomeUnknown: true,
      operationId,
      reason: { kind: refusal.data.reason.kind },
      detail: 'unknown-refusal-kind'
    }
  }

  if (res.status === 503 || res.status >= 500) {
    return {
      ok: false,
      outcomeUnknown: true,
      operationId,
      reason: { kind: 'server-unavailable' },
      detail: `http-${res.status}`
    }
  }

  return {
    ok: false,
    outcomeUnknown: true,
    operationId,
    reason: { kind: 'invalid-response' },
    detail: `http-${res.status}`
  }
}

export async function fetchRestoreStatus(
  operationId?: string,
  options?: { timeoutMs?: number; signal?: AbortSignal; timer?: TimerAdapter }
): Promise<RestoreStatusResult> {
  const timeoutMs = options?.timeoutMs ?? 5_000
  const timer = options?.timer ?? defaultTimerAdapter
  const query = operationId ? `?operationId=${encodeURIComponent(operationId)}` : ''
  if (timeoutMs <= 0) return { kind: 'unreachable' }
  let res: Response
  let body: unknown
  try {
    const controller = new AbortController()
    let timedOut = false
    const onAbort = () => controller.abort()
    if (options?.signal) {
      if (options.signal.aborted) controller.abort()
      else options.signal.addEventListener('abort', onAbort, { once: true })
    }
    const timerId = timer.setTimeout(() => {
      timedOut = true
      controller.abort()
    }, timeoutMs)
    try {
      res = await fetch(`/api/backup/restore/status${query}`, {
        method: 'GET',
        signal: controller.signal
      })
      body = await readJson(res, controller.signal)
    } finally {
      timer.clearTimeout(timerId)
      if (options?.signal) options.signal.removeEventListener('abort', onAbort)
    }
    if (timedOut) return { kind: 'unreachable' }
  } catch {
    return { kind: 'unreachable' }
  }

  if (res.status === 404) {
    if (!operationId) return { kind: 'invalid' }
    const unknown = RestoreStatusUnknownSchema.safeParse(body)
    if (!unknown.success) return { kind: 'invalid' }
    return { kind: 'unknown', restoreReady: unknown.data.restoreReady, bootId: unknown.data.bootId }
  }

  if (res.status === 503 || !res.ok) {
    const detail =
      body && typeof body === 'object' && typeof (body as { detail?: unknown }).detail === 'string'
        ? (body as { detail: string }).detail
        : body &&
            typeof body === 'object' &&
            typeof (body as { error?: unknown }).error === 'string'
          ? (body as { error: string }).error
          : `http-${res.status}`
    return { kind: 'unavailable', detail }
  }

  if (!body || typeof body !== 'object') return { kind: 'invalid' }
  const record = body as Record<string, unknown>

  if (record.operation === null) {
    if (operationId) return { kind: 'invalid' }
    const none = RestoreStatusNoneSchema.safeParse(record)
    if (!none.success) return { kind: 'invalid' }
    return { kind: 'none', restoreReady: none.data.restoreReady, bootId: none.data.bootId }
  }

  const found = RestoreStatusFoundSchema.safeParse(record)
  if (!found.success) return { kind: 'invalid' }
  if (operationId && found.data.operation.operationId !== operationId) {
    return { kind: 'invalid' }
  }
  return {
    kind: 'found',
    operation: found.data.operation,
    restoreReady: found.data.restoreReady,
    bootId: found.data.bootId
  }
}
