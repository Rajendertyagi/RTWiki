import { z } from 'zod'
import { ShutdownActionSchema } from './backend-lifecycle.js'

export const CloseTriggerSourceSchema = z.enum(['window-close', 'tray-quit', 'stop-server'])
export type CloseTriggerSource = z.infer<typeof CloseTriggerSourceSchema>

export const CloseEffectiveActionSchema = z.enum(['ask', 'minimize', 'quit', 'stop-server'])
export type CloseEffectiveAction = z.infer<typeof CloseEffectiveActionSchema>

export const CloseResolveActionSchema = z.enum(['minimize', 'quit', 'stop-server', 'cancel'])
export type CloseResolveAction = z.infer<typeof CloseResolveActionSchema>

export const CloseResolutionStatusSchema = z.enum([
  'accepted',
  'cancelled',
  'failed',
  'superseded'
])
export type CloseResolutionStatus = z.infer<typeof CloseResolutionStatusSchema>

export const ResolveCloseStatusSchema = z.enum(['accepted', 'stale', 'busy', 'ignored'])
export type ResolveCloseStatus = z.infer<typeof ResolveCloseStatusSchema>

export const PendingCloseRequestSchema = z.object({
  requestId: z.number().int().positive(),
  revision: z.number().int().positive(),
  sources: z.array(CloseTriggerSourceSchema),
  effectiveAction: CloseEffectiveActionSchema
})
export type PendingCloseRequest = z.infer<typeof PendingCloseRequestSchema>

export const CloseResolutionRecordSchema = z.object({
  requestId: z.number().int().positive(),
  revision: z.number().int().positive(),
  action: CloseResolveActionSchema,
  status: CloseResolutionStatusSchema
})
export type CloseResolutionRecord = z.infer<typeof CloseResolutionRecordSchema>

export const CloseRequestSnapshotSchema = z.object({
  pending: PendingCloseRequestSchema.nullable(),
  resolving: z.boolean(),
  lastRequestId: z.number().int().nonnegative(),
  snapshotVersion: z.number().int().nonnegative(),
  lastResolution: CloseResolutionRecordSchema.nullable(),
  shutdownAction: ShutdownActionSchema.nullable(),
  shutdownFatal: z.boolean(),
  shutdownSequence: z.number().int().nonnegative()
})
export type CloseRequestSnapshot = z.infer<typeof CloseRequestSnapshotSchema>

export const ResolveCloseOutcomeSchema = z.object({
  status: ResolveCloseStatusSchema,
  snapshot: CloseRequestSnapshotSchema
})
export type ResolveCloseOutcome = z.infer<typeof ResolveCloseOutcomeSchema>

export function parseCloseRequestSnapshot(raw: unknown): CloseRequestSnapshot | null {
  const parsed = CloseRequestSnapshotSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}

export function parseResolveCloseOutcome(raw: unknown): ResolveCloseOutcome | null {
  const parsed = ResolveCloseOutcomeSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}

/**
 * Merges close-request fields (`snapshotVersion`) and live shutdown projection
 * (`shutdownSequence`, `shutdownFatal`) independently so a shutdown update with
 * an unchanged `snapshotVersion` is never dropped.
 */
export function mergeCloseRequestSnapshot(
  current: CloseRequestSnapshot | null,
  incoming: CloseRequestSnapshot
): CloseRequestSnapshot {
  if (current === null) return incoming
  const takeClose = incoming.snapshotVersion > current.snapshotVersion
  const takeShutdown =
    incoming.shutdownSequence > current.shutdownSequence ||
    (incoming.shutdownSequence === current.shutdownSequence &&
      incoming.shutdownFatal &&
      !current.shutdownFatal)
  if (!takeClose && !takeShutdown) return current
  return {
    pending: takeClose ? incoming.pending : current.pending,
    resolving: takeClose ? incoming.resolving : current.resolving,
    lastRequestId: takeClose ? incoming.lastRequestId : current.lastRequestId,
    snapshotVersion: takeClose ? incoming.snapshotVersion : current.snapshotVersion,
    lastResolution: takeClose ? incoming.lastResolution : current.lastResolution,
    shutdownAction: takeShutdown ? incoming.shutdownAction : current.shutdownAction,
    shutdownFatal: takeShutdown ? incoming.shutdownFatal : current.shutdownFatal,
    shutdownSequence: takeShutdown ? incoming.shutdownSequence : current.shutdownSequence
  }
}
