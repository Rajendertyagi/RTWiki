import {
  BACKUP_SLOTS,
  type BackupSlot,
  type BackupValidationReason
} from '@rtwiki/shared/constants'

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

export async function readJson(res: Response, signal?: AbortSignal): Promise<unknown> {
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
