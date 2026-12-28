import type {
  PeriodNotificationPrefs,
  PresetApplyMode,
  PresetSource,
  Reminder,
  ReminderNotificationPrefs,
  ScheduleEntry,
  SchedulePreset,
  SchedulePresetData
} from '@rtwiki/shared/contracts/schedule'
import { BACKUP_TIMEOUT_MS, requestJson } from './http.js'

const API_BASE = '/api'

export interface ScheduleEntryPayload {
  recurrenceKind: 'weekly' | 'oneoff'
  title: string
  weekdays: number[] | null
  date: string | null
  startTime: string
  endTime: string
  linkedPageId: string | null
  category: string | null
  color: string | null
  notes: string | null
  notifications: PeriodNotificationPrefs
}

export interface ReminderPayload {
  title: string
  dueDatetime: string
  linkedPageId: string | null
  message: string | null
  notifications: ReminderNotificationPrefs
}

export async function listEntries(signal?: AbortSignal): Promise<ScheduleEntry[]> {
  const data = await requestJson<{ entries: ScheduleEntry[] }>(`${API_BASE}/schedule/entries`, {
    signal
  })
  return data.entries
}

export async function createEntry(
  payload: ScheduleEntryPayload,
  signal?: AbortSignal
): Promise<ScheduleEntry> {
  const data = await requestJson<{ entry: ScheduleEntry }>(`${API_BASE}/schedule/entries`, {
    method: 'POST',
    json: payload,
    signal
  })
  return data.entry
}

export async function updateEntry(
  id: string,
  payload: ScheduleEntryPayload,
  signal?: AbortSignal
): Promise<ScheduleEntry> {
  const data = await requestJson<{ entry: ScheduleEntry }>(
    `${API_BASE}/schedule/entries/${encodeURIComponent(id)}`,
    { method: 'PATCH', json: payload, signal }
  )
  return data.entry
}

export async function deleteEntry(id: string, signal?: AbortSignal): Promise<void> {
  await requestJson<void>(`${API_BASE}/schedule/entries/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    signal
  })
}

export async function listReminders(signal?: AbortSignal): Promise<Reminder[]> {
  const data = await requestJson<{ reminders: Reminder[] }>(`${API_BASE}/schedule/reminders`, {
    signal
  })
  return data.reminders
}

export async function createReminder(
  payload: ReminderPayload,
  signal?: AbortSignal
): Promise<Reminder> {
  const data = await requestJson<{ reminder: Reminder }>(`${API_BASE}/schedule/reminders`, {
    method: 'POST',
    json: payload,
    signal
  })
  return data.reminder
}

export async function updateReminder(
  id: string,
  payload: ReminderPayload,
  signal?: AbortSignal
): Promise<Reminder> {
  const data = await requestJson<{ reminder: Reminder }>(
    `${API_BASE}/schedule/reminders/${encodeURIComponent(id)}`,
    { method: 'PATCH', json: payload, signal }
  )
  return data.reminder
}

export async function deleteReminder(id: string, signal?: AbortSignal): Promise<void> {
  await requestJson<void>(`${API_BASE}/schedule/reminders/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    signal
  })
}

export async function listPresets(signal?: AbortSignal): Promise<SchedulePreset[]> {
  const data = await requestJson<{ presets: SchedulePreset[] }>(`${API_BASE}/schedule/presets`, {
    signal
  })
  return data.presets
}

export async function createPreset(
  name: string,
  data: SchedulePresetData,
  signal?: AbortSignal
): Promise<SchedulePreset> {
  const result = await requestJson<{ preset: SchedulePreset }>(`${API_BASE}/schedule/presets`, {
    method: 'POST',
    json: { name, data },
    signal
  })
  return result.preset
}

export async function updatePreset(
  id: string,
  patch: { name?: string; data?: SchedulePresetData },
  signal?: AbortSignal
): Promise<SchedulePreset> {
  const data = await requestJson<{ preset: SchedulePreset }>(
    `${API_BASE}/schedule/presets/${encodeURIComponent(id)}`,
    { method: 'PATCH', json: patch, signal }
  )
  return data.preset
}

export async function deletePreset(id: string, signal?: AbortSignal): Promise<void> {
  await requestJson<void>(`${API_BASE}/schedule/presets/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    signal
  })
}

export async function applyPreset(
  source: PresetSource,
  mode: PresetApplyMode,
  signal?: AbortSignal
): Promise<void> {
  await requestJson<void>(`${API_BASE}/schedule/presets/apply`, {
    method: 'POST',
    json: { source, mode },
    timeoutMs: mode === 'replace' ? BACKUP_TIMEOUT_MS : undefined,
    signal
  })
}
