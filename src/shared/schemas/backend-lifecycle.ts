import { z } from 'zod'

export const LifecycleCauseSchema = z.enum([
  'startup',
  'user-stop',
  'restore',
  'crash',
  'error',
  'exit'
])
export type LifecycleCause = z.infer<typeof LifecycleCauseSchema>

export const ShutdownActionSchema = z.enum(['stop-server', 'quit', 'restart'])
export type ShutdownAction = z.infer<typeof ShutdownActionSchema>

export const BackendLifecycleStateSchema = z.enum([
  'starting',
  'running',
  'stopping',
  'stopped',
  'failed'
])
export type BackendLifecycleState = z.infer<typeof BackendLifecycleStateSchema>

export const BackendLifecycleSnapshotSchema = z.object({
  transitionId: z.number().int().nonnegative(),
  state: BackendLifecycleStateSchema,
  initiatingCause: LifecycleCauseSchema.nullable(),
  effectiveAction: ShutdownActionSchema.nullable(),
  fatal: z.boolean(),
  serverAvailable: z.boolean(),
  resourcesSettled: z.boolean(),
  message: z.string().nullable().optional(),
  failureReason: z.string().nullable().optional(),
  at: z.string()
})
export type BackendLifecycleSnapshot = z.infer<typeof BackendLifecycleSnapshotSchema>

export function parseBackendLifecycleSnapshot(raw: unknown): BackendLifecycleSnapshot | null {
  const parsed = BackendLifecycleSnapshotSchema.safeParse(raw)
  return parsed.success ? parsed.data : null
}
