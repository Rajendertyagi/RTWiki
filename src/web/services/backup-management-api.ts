import {
  BACKUP_SLOTS,
  type BackupSlot,
  type BackupValidationReason
} from '@rtwiki/shared/constants'
import { z } from 'zod'
import { BACKUP_TIMEOUT_MS, requestJson, requestRaw } from './http.js'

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

export interface BackupPrePresetFile {
  filename: string
  path: string
  byteSize: number
  modifiedAt: string | null
}

export interface BackupOverview {
  backups: BackupSlotFile[]
  settings: BackupSettings
  due: BackupSlot[]
  filenames: Record<BackupSlot, string>
  prePreset?: BackupPrePresetFile[]
}

const BackupFailureSchema = z.enum([
  'unavailable',
  'mid-migration-attachments',
  'insufficient-disk-space',
  'write-failed'
])

const BackupSlotSchema = z.enum(BACKUP_SLOTS)

const BackupSlotFileSchema = z.object({
  slot: BackupSlotSchema,
  filename: z.string(),
  path: z.string(),
  byteSize: z.number().nullable(),
  modifiedAt: z.string().nullable()
})

const BackupSlotSettingsSchema = z.object({
  enabled: z.boolean(),
  intervalHours: z.number(),
  lastRunAt: z.string().nullable()
})

const BackupPrePresetFileSchema = z.object({
  filename: z.string(),
  path: z.string(),
  byteSize: z.number(),
  modifiedAt: z.string().nullable()
})

const BackupOverviewSchema = z.object({
  backups: z.array(BackupSlotFileSchema),
  settings: z.object({
    slots: z.record(BackupSlotSchema, BackupSlotSettingsSchema)
  }),
  due: z.array(BackupSlotSchema),
  filenames: z.record(BackupSlotSchema, z.string()),
  prePreset: z.array(BackupPrePresetFileSchema).optional()
})

/** The verdict for one candidate, or why it cannot be used. */
export type BackupInspection =
  | { ok: true; candidate: { path: string; byteSize: number; modifiedAt: string } }
  | { ok: false; reason: BackupValidationReason }
  | { kind: 'unavailable' }
  | { kind: 'path-outside-backups'; filename: string }

export async function fetchBackups(): Promise<BackupOverview | null> {
  try {
    const data = await requestJson<unknown>('/api/backup')
    const parsed = BackupOverviewSchema.safeParse(data)
    return parsed.success ? (parsed.data as BackupOverview) : null
  } catch {
    return null
  }
}

export async function saveBackupSettings(
  slots: Record<BackupSlot, { enabled: boolean; intervalHours: number }>
): Promise<BackupSettings | null> {
  try {
    return await requestJson<BackupSettings>('/api/backup/settings', {
      method: 'PUT',
      json: {
        // Only the fields the user can change; `lastRunAt` is the server's to own.
        slots: Object.fromEntries(
          BACKUP_SLOTS.map((slot) => [
            slot,
            { enabled: slots[slot].enabled, intervalHours: slots[slot].intervalHours }
          ])
        )
      }
    })
  } catch {
    return null
  }
}

export async function runBackup(slot: BackupSlot): Promise<BackupFailure | null> {
  try {
    const { response, text } = await requestRaw('/api/backup/run', {
      method: 'POST',
      json: { slot },
      timeoutMs: BACKUP_TIMEOUT_MS
    })
    if (response.ok) return null
    try {
      const body = text.trim() ? (JSON.parse(text) as { reason?: unknown } | null) : null
      const parsed = BackupFailureSchema.safeParse(body?.reason)
      return parsed.success ? parsed.data : 'write-failed'
    } catch {
      return 'write-failed'
    }
  } catch {
    return 'write-failed'
  }
}

export async function inspectBackup(filename: string): Promise<BackupInspection | null> {
  try {
    return await requestJson<BackupInspection>(
      `/api/backup/inspect?file=${encodeURIComponent(filename)}`,
      { timeoutMs: BACKUP_TIMEOUT_MS, retry: false }
    )
  } catch {
    return null
  }
}

// --- Restore transport/validation (Slice 3 / P3-T3) ---
