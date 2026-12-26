import { z } from 'zod'
import {
  type OutcomeUnknownOperation,
  type RestoreOperation,
  STAGE_STATE_ALLOWED,
  type StoredRestoreOperation
} from '../../services/backup-api.js'
import { STORAGE_KEY } from './store.js'

const StoredRestoreOperationSchema = z
  .strictObject({
    operationId: z.string().min(1),
    state: z.enum([
      'starting',
      'running',
      'succeeded',
      'failed',
      'needs_recovery',
      'outcome-unknown'
    ]),
    stage: z.enum([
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
      'needs_recovery',
      'unknown'
    ]),
    workerState: z.enum(['open', 'closed', 'reopened', 'unknown']),
    detail: z.string().nullable(),
    bootId: z.string().min(1).nullable()
  })
  .refine(
    (value) => {
      if (value.state === 'outcome-unknown' || value.stage === 'unknown') {
        return value.state === 'outcome-unknown' && value.stage === 'unknown'
      }
      return STAGE_STATE_ALLOWED[value.stage].includes(value.state)
    },
    { message: 'stored restore stage/state mismatch' }
  )

export function safeReadStoredOp(): StoredRestoreOperation | null {
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = StoredRestoreOperationSchema.safeParse(JSON.parse(raw))
    if (parsed.success) return parsed.data
    sessionStorage.removeItem(STORAGE_KEY)
    return null
  } catch {
    try {
      sessionStorage.removeItem(STORAGE_KEY)
    } catch {
      // ignore
    }
    return null
  }
}

export function toStored(op: RestoreOperation, bootId: string | null): StoredRestoreOperation {
  return {
    operationId: op.operationId,
    state: op.state,
    stage: op.stage,
    workerState: op.workerState,
    detail: op.detail,
    bootId
  }
}

export function safeWriteStoredOp(op: RestoreOperation, bootId: string | null): void {
  try {
    sessionStorage.setItem(STORAGE_KEY, JSON.stringify(toStored(op, bootId)))
  } catch (err) {
    console.warn('[restore] sessionStorage write failed', err)
  }
}

export function safeClearStoredOp(): void {
  try {
    sessionStorage.removeItem(STORAGE_KEY)
  } catch (err) {
    console.warn('[restore] sessionStorage clear failed', err)
  }
}

export function makeOutcomeUnknown(
  operationId: string,
  detail: string | null
): OutcomeUnknownOperation {
  return {
    operationId,
    stage: 'unknown',
    state: 'outcome-unknown',
    candidateFilename: null,
    preRestoreFilename: null,
    workerState: 'unknown',
    updatedAt: null,
    detail
  }
}
