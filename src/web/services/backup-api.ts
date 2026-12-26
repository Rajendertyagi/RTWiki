import {
  BACKUP_SLOTS,
  type BackupSlot,
  type BackupValidationReason,
  SHUTDOWN_TOKEN_HEADER
} from '@rtwiki/shared/constants'
import { z } from 'zod'

/** Why a backup could not be written. Mirrors `BackupFailure` on the server. */
export type BackupFailure =
  | 'unavailable'
  | 'mid-migration-attachments'
  | 'insufficient-disk-space'
  | 'write-failed'

export interface BackupSlotFile {
  slot: BackupSlot
  filename: string
  path: string
  byteSize: number | null
  modifiedAt: string | null
}

export interface BackupSlotSettings {
  enabled: boolean
  intervalHours: number
  lastRunAt: string | null
}

export interface BackupSettings {
  slots: Record<BackupSlot, BackupSlotSettings>
}

export interface BackupOverview {
  backups: BackupSlotFile[]
  settings: BackupSettings
  due: BackupSlot[]
  filenames: Record<BackupSlot, string>
}

/** The verdict for one candidate, or why it cannot be used. */
export type BackupInspection =
  | { ok: true; candidate: { path: string; byteSize: number; modifiedAt: string } }
  | { ok: false; reason: BackupValidationReason }
  | { kind: 'unavailable' }
  | { kind: 'path-outside-backups'; filename: string }

async function readJson(res: Response, signal?: AbortSignal): Promise<unknown> {
  if (signal?.aborted) return null
  try {
    const jsonPromise = res.json() as Promise<unknown>
    if (!signal) return await jsonPromise
    if (signal.aborted) return null
    return await new Promise<unknown>((resolve) => {
      const onAbort = () => resolve(null)
      signal.addEventListener('abort', onAbort, { once: true })
      jsonPromise.then(
        (value) => {
          signal.removeEventListener('abort', onAbort)
          resolve(value)
        },
        () => {
          signal.removeEventListener('abort', onAbort)
          resolve(null)
        }
      )
    })
  } catch {
    return null
  }
}

export async function fetchBackups(): Promise<BackupOverview | null> {
  try {
    const res = await fetch('/api/backup')
    if (!res.ok) return null
    return (await readJson(res)) as BackupOverview | null
  } catch {
    return null
  }
}

export async function saveBackupSettings(
  slots: Record<BackupSlot, { enabled: boolean; intervalHours: number }>
): Promise<BackupSettings | null> {
  try {
    const res = await fetch('/api/backup/settings', {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      // Only the fields the user can change; `lastRunAt` is the server's to own.
      body: JSON.stringify({
        slots: Object.fromEntries(
          BACKUP_SLOTS.map((slot) => [
            slot,
            { enabled: slots[slot].enabled, intervalHours: slots[slot].intervalHours }
          ])
        )
      })
    })
    if (!res.ok) return null
    return (await readJson(res)) as BackupSettings | null
  } catch {
    return null
  }
}

export async function runBackup(slot: BackupSlot): Promise<BackupFailure | null> {
  try {
    const res = await fetch('/api/backup/run', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ slot })
    })
    if (res.ok) return null
    const body = (await readJson(res)) as { reason?: BackupFailure } | null
    return body?.reason ?? 'write-failed'
  } catch {
    return 'write-failed'
  }
}

export async function inspectBackup(filename: string): Promise<BackupInspection | null> {
  try {
    const res = await fetch(`/api/backup/inspect?file=${encodeURIComponent(filename)}`)
    if (!res.ok) return null
    return (await readJson(res)) as BackupInspection | null
  } catch {
    return null
  }
}

// --- Restore transport/validation (Slice 3 / P3-T3) ---

export type BackendRestoreStage =
  | 'accepted'
  | 'validating'
  | 'waiting_for_backup'
  | 'closing_database'
  | 'preserving_live_database'
  | 'copying_candidate'
  | 'committing'
  | 'succeeded'
  | 'rolling_back'
  | 'failed'
  | 'needs_recovery'

export type BackendRestoreState = 'starting' | 'running' | 'succeeded' | 'failed' | 'needs_recovery'

export type RestoreWorkerState = 'open' | 'closed' | 'reopened' | 'unknown'

/** Stored state may include frontend outcome-unknown sentinel. */
export type RestoreState = BackendRestoreState | 'outcome-unknown'

export interface BackendRestoreOperation {
  operationId: string
  stage: BackendRestoreStage
  state: BackendRestoreState
  candidateFilename: string | null
  preRestoreFilename: string | null
  workerState: RestoreWorkerState
  updatedAt: string | null
  detail: string | null
}

export interface OutcomeUnknownOperation {
  operationId: string
  stage: 'unknown'
  state: 'outcome-unknown'
  candidateFilename: null
  preRestoreFilename: null
  workerState: 'unknown'
  updatedAt: null
  detail: string | null
}

export type RestoreOperation = BackendRestoreOperation | OutcomeUnknownOperation

export interface StoredRestoreOperation {
  operationId: string
  state: RestoreState
  stage: BackendRestoreStage | 'unknown'
  workerState: RestoreWorkerState
  detail: string | null
  bootId: string | null
}

const BackendRestoreStageSchema = z.enum([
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
  'needs_recovery'
])

const BackendRestoreStateSchema = z.enum([
  'starting',
  'running',
  'succeeded',
  'failed',
  'needs_recovery'
])

const RestoreWorkerStateSchema = z.enum(['open', 'closed', 'reopened', 'unknown'])

export const STAGE_STATE_ALLOWED: Record<BackendRestoreStage, readonly BackendRestoreState[]> = {
  accepted: ['starting'],
  validating: ['running'],
  waiting_for_backup: ['running'],
  closing_database: ['running'],
  preserving_live_database: ['running'],
  copying_candidate: ['running'],
  committing: ['running'],
  succeeded: ['succeeded'],
  rolling_back: ['running'],
  failed: ['failed'],
  needs_recovery: ['needs_recovery']
}

const BackendRestoreOperationSchema = z
  .object({
    operationId: z.string().min(1),
    stage: BackendRestoreStageSchema,
    state: BackendRestoreStateSchema,
    candidateFilename: z.string().nullable(),
    preRestoreFilename: z.string().nullable(),
    workerState: RestoreWorkerStateSchema,
    updatedAt: z.string().nullable(),
    detail: z.string().nullable()
  })
  .refine((value) => STAGE_STATE_ALLOWED[value.stage].includes(value.state), {
    message: 'restore stage/state mismatch'
  })

const NonEmptyString = z.string().min(1)
const BootIdSchema = NonEmptyString

const RestoreReadySchema = z.boolean()

const RestoreStatusFoundSchema = z.object({
  operation: BackendRestoreOperationSchema,
  restoreReady: RestoreReadySchema,
  bootId: BootIdSchema
})

const RestoreStatusNoneSchema = z.object({
  operation: z.null(),
  restoreReady: RestoreReadySchema,
  bootId: BootIdSchema
})

const RestoreStatusUnknownSchema = z.object({
  error: z.string().optional(),
  restoreReady: RestoreReadySchema,
  bootId: BootIdSchema
})

export const StartupRecoveryKindSchema = z.enum([
  'interrupted_restore',
  'corrupt_database',
  'needs_recovery',
  'startup_failed'
])

export type StartupRecoveryKind = z.infer<typeof StartupRecoveryKindSchema>

export const StartupRecoveryPayloadSchema = z.object({
  kind: StartupRecoveryKindSchema,
  detail: z.string(),
  dataDir: z.string(),
  preservedFilename: z.string().nullable()
})

export type StartupRecoveryPayload = z.infer<typeof StartupRecoveryPayloadSchema>

export const RestoreStatusReadSchema = z.discriminatedUnion('kind', [
  z.object({
    kind: z.literal('found'),
    operation: BackendRestoreOperationSchema,
    restoreReady: RestoreReadySchema
  }),
  z.object({ kind: z.literal('not_found'), restoreReady: RestoreReadySchema }),
  z.object({ kind: z.literal('unavailable'), detail: z.string() })
])

export type RestoreStatusRead = z.infer<typeof RestoreStatusReadSchema>

export function parseBackendRestoreOperation(raw: unknown): BackendRestoreOperation | null {
  const parsed = BackendRestoreOperationSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}

export function parseRestoreStatusRead(
  raw: unknown,
  expectedOperationId?: string
): RestoreStatusRead | null {
  const parsed = RestoreStatusReadSchema.safeParse(raw)
  if (!parsed.success) return null
  if (
    expectedOperationId !== undefined &&
    parsed.data.kind === 'found' &&
    parsed.data.operation.operationId !== expectedOperationId
  ) {
    return null
  }
  return parsed.data
}

export function parseStartupRecoveryPayload(raw: unknown): StartupRecoveryPayload | null {
  const parsed = StartupRecoveryPayloadSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}

export function rehydrateStoredOp(stored: StoredRestoreOperation): RestoreOperation {
  if (stored.stage === 'unknown' || stored.state === 'outcome-unknown') {
    return {
      operationId: stored.operationId,
      stage: 'unknown',
      state: 'outcome-unknown',
      candidateFilename: null,
      preRestoreFilename: null,
      workerState: 'unknown',
      updatedAt: null,
      detail: stored.detail
    }
  }
  return {
    operationId: stored.operationId,
    stage: stored.stage,
    state: stored.state as BackendRestoreState,
    candidateFilename: null,
    preRestoreFilename: null,
    workerState: stored.workerState,
    updatedAt: null,
    detail: stored.detail
  }
}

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

export type RestoreStatusResult =
  | { kind: 'found'; operation: BackendRestoreOperation; restoreReady: boolean; bootId: string }
  | { kind: 'none'; restoreReady: boolean; bootId: string }
  | { kind: 'unknown'; restoreReady: boolean; bootId: string }
  | { kind: 'unavailable'; detail: string }
  | { kind: 'unreachable' }
  | { kind: 'invalid' }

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
      res = await fetch(`/api/backup/restore/status${query}`, { method: 'GET', signal: controller.signal })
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

export type StartupHttpResult = RestoreStatusResult

export type StartupIpcResult =
  | { kind: 'startup_recovery'; payload: StartupRecoveryPayload }
  | { kind: 'status'; status: RestoreStatusRead }
  | { kind: 'unavailable' }

export interface StartupResolution {
  startupOutcome: 'ready' | 'blocked'
  operation: RestoreOperation | null
  operationConfirmed: boolean
  startupRecovery: StartupRecoveryPayload | null
  restoreReady: boolean
  bootId: string | null
  clearSessionStorage: boolean
  shouldReconcileById: boolean
}

function toRestoreFromStatusRead(status: RestoreStatusRead): RestoreOperation | null {
  if (status.kind !== 'found') return null
  return status.operation
}

function resolveUnknownStatus(
  res: { restoreReady: boolean; bootId: string },
  storedOp: StoredRestoreOperation | null,
  noId?: { restoreReady: boolean; bootId: string }
): StartupResolution {
  if (storedOp === null) {
    return {
      startupOutcome: res.restoreReady ? 'ready' : 'blocked',
      operation: null,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: res.restoreReady,
      bootId: res.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  const isSettledStored = storedOp.state === 'succeeded' || storedOp.state === 'failed'
  if (isSettledStored) {
    return {
      startupOutcome: res.restoreReady ? 'ready' : 'blocked',
      operation: null,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: res.restoreReady,
      bootId: res.bootId,
      clearSessionStorage: res.restoreReady,
      shouldReconcileById: false
    }
  }
  const noIdConsistent =
    noId === undefined || (noId.restoreReady && noId.bootId === res.bootId)
  const isFreshBoot =
    res.restoreReady &&
    noIdConsistent &&
    storedOp.bootId !== null &&
    storedOp.bootId !== res.bootId &&
    storedOp.state !== 'needs_recovery'
  if (isFreshBoot) {
    return {
      startupOutcome: 'ready',
      operation: null,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: true,
      bootId: res.bootId,
      clearSessionStorage: true,
      shouldReconcileById: false
    }
  }
  if (storedOp.state === 'needs_recovery') {
    return {
      startupOutcome: 'ready',
      operation: rehydrateStoredOp(storedOp),
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: res.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  return {
    startupOutcome: 'ready',
    operation: {
      operationId: storedOp.operationId,
      stage: 'unknown',
      state: 'outcome-unknown',
      candidateFilename: null,
      preRestoreFilename: null,
      workerState: 'unknown',
      updatedAt: null,
      detail: storedOp.detail
    },
    operationConfirmed: false,
    startupRecovery: null,
    restoreReady: res.restoreReady,
    bootId: res.bootId,
    clearSessionStorage: false,
    shouldReconcileById: true
  }
}

export function resolveStartupState(
  httpResult: StartupHttpResult,
  storedOp: StoredRestoreOperation | null,
  ipcResult?: StartupIpcResult,
  byIdResult?: RestoreStatusResult
): StartupResolution {
  if (httpResult.kind === 'found') {
    return {
      startupOutcome: 'ready',
      operation: httpResult.operation,
      operationConfirmed: true,
      startupRecovery: null,
      restoreReady: httpResult.restoreReady,
      bootId: httpResult.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }

  if (httpResult.kind === 'none') {
    if (storedOp === null) {
      return {
        startupOutcome: httpResult.restoreReady ? 'ready' : 'blocked',
        operation: null,
        operationConfirmed: false,
        startupRecovery: null,
        restoreReady: httpResult.restoreReady,
        bootId: httpResult.bootId,
        clearSessionStorage: false,
        shouldReconcileById: false
      }
    }
    // Stored op exists: caller should pass byIdResult (by-id status lookup).
    const byId = byIdResult
    if (!byId) {
      // Caller did not perform by-id check yet; signal reconcile needed.
      return {
        startupOutcome: 'blocked',
        operation: rehydrateStoredOp(storedOp),
        operationConfirmed: false,
        startupRecovery: null,
        restoreReady: false,
        bootId: httpResult.bootId,
        clearSessionStorage: false,
        shouldReconcileById: true
      }
    }
    if (byId.kind === 'found') {
      const op = byId.operation
      const opReady = byId.restoreReady
      const terminal = op.state === 'succeeded' || op.state === 'failed'
      const isSettledStored = storedOp.state === 'succeeded' || storedOp.state === 'failed'
      if (terminal && isSettledStored) {
        // Already-settled stored op confirmed terminal by ID: clear only when opReady true.
        return {
          startupOutcome: opReady ? 'ready' : 'blocked',
          operation: null,
          operationConfirmed: false,
          startupRecovery: null,
          restoreReady: opReady,
          bootId: byId.bootId,
          clearSessionStorage: opReady,
          shouldReconcileById: false
        }
      }
      // Unresolved stored op resolved to terminal, or active/needs_recovery: adopt, do not clear.
      return {
        startupOutcome: 'ready',
        operation: op,
        operationConfirmed: true,
        startupRecovery: null,
        restoreReady: opReady,
        bootId: byId.bootId,
        clearSessionStorage: false,
        shouldReconcileById: false
      }
    }
    if (byId.kind === 'unknown') {
      return resolveUnknownStatus(byId, storedOp, httpResult)
    }
    // byId unavailable/unreachable/invalid
    return {
      startupOutcome: 'blocked',
      operation: storedOp.state === 'succeeded' || storedOp.state === 'failed' ? null : rehydrateStoredOp(storedOp),
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: httpResult.bootId,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }

  const unsettledStoredOp =
    storedOp !== null && storedOp.state !== 'succeeded' && storedOp.state !== 'failed'
      ? rehydrateStoredOp(storedOp)
      : null

  if (httpResult.kind === 'unavailable' || httpResult.kind === 'invalid') {
    return {
      startupOutcome: 'blocked',
      operation: unsettledStoredOp,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: storedOp?.bootId ?? null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }

  if (httpResult.kind === 'unknown') {
    return resolveUnknownStatus(httpResult, storedOp)
  }

  // unreachable
  if (ipcResult?.kind === 'startup_recovery') {
    return {
      startupOutcome: 'blocked',
      operation: null,
      operationConfirmed: false,
      startupRecovery: ipcResult.payload,
      restoreReady: false,
      bootId: null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  if (ipcResult?.kind === 'status' && ipcResult.status.kind === 'found') {
    return {
      startupOutcome: 'ready',
      operation: toRestoreFromStatusRead(ipcResult.status),
      operationConfirmed: true,
      startupRecovery: null,
      restoreReady: ipcResult.status.restoreReady,
      bootId: storedOp?.bootId ?? null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  if (ipcResult?.kind === 'status' || ipcResult?.kind === 'unavailable') {
    return {
      startupOutcome: 'blocked',
      operation: unsettledStoredOp,
      operationConfirmed: false,
      startupRecovery: null,
      restoreReady: false,
      bootId: storedOp?.bootId ?? null,
      clearSessionStorage: false,
      shouldReconcileById: false
    }
  }
  // browser mode or no ipc
  return {
    startupOutcome: 'blocked',
    operation: storedOp ? rehydrateStoredOp(storedOp) : null,
    operationConfirmed: false,
    startupRecovery: null,
    restoreReady: false,
    bootId: storedOp?.bootId ?? null,
    clearSessionStorage: false,
    shouldReconcileById: false
  }
}
