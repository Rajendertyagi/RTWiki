import { z } from 'zod'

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

export const BackendRestoreStageSchema = z.enum([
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

export const BackendRestoreStateSchema = z.enum([
  'starting',
  'running',
  'succeeded',
  'failed',
  'needs_recovery'
])

export const RestoreWorkerStateSchema = z.enum(['open', 'closed', 'reopened', 'unknown'])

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

export const RestoreStatusFoundSchema = z.object({
  operation: BackendRestoreOperationSchema,
  restoreReady: RestoreReadySchema,
  bootId: BootIdSchema
})

export const RestoreStatusNoneSchema = z.object({
  operation: z.null(),
  restoreReady: RestoreReadySchema,
  bootId: BootIdSchema
})

export const RestoreStatusUnknownSchema = z.object({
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

export type RestoreStatusResult =
  | { kind: 'found'; operation: BackendRestoreOperation; restoreReady: boolean; bootId: string }
  | { kind: 'none'; restoreReady: boolean; bootId: string }
  | { kind: 'unknown'; restoreReady: boolean; bootId: string }
  | { kind: 'unavailable'; detail: string }
  | { kind: 'unreachable' }
  | { kind: 'invalid' }
