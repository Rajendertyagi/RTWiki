import {
  DEFAULT_PERIOD_NOTIFICATIONS,
  DEFAULT_REMINDER_NOTIFICATIONS,
  SCHEDULE_FIRST_DAY_OF_WEEK
} from '@rtwiki/shared/constants'
import type {
  CalendarEvent,
  PresetApplyMode,
  PresetSource,
  Reminder,
  ScheduleEntry,
  SchedulePreset,
  SchedulePresetData
} from '@rtwiki/shared/contracts/schedule'
import { expandForWeek, getWeekStart } from '@rtwiki/shared/schedule/calendar'
import { type QueryClient, useMutation, useQuery } from '@tanstack/react-query'
import dayjs from 'dayjs'
import { useCallback, useState } from 'react'
import { useAppQueryClient } from '../services/query-client.js'
import { scheduleQueries, scheduleQueryKeys } from '../services/query-options.js'
import * as api from '../services/schedule-api.js'

const EMPTY_ENTRIES: ScheduleEntry[] = []
const EMPTY_REMINDERS: Reminder[] = []
const EMPTY_PRESETS: SchedulePreset[] = []

export interface ScheduleController {
  entries: ScheduleEntry[]
  reminders: Reminder[]
  presets: SchedulePreset[]
  loading: boolean
  error: string | null
  refresh: () => void
  createEntry: (input: api.ScheduleEntryPayload) => Promise<ScheduleEntry | null>
  updateEntry: (id: string, input: api.ScheduleEntryPayload) => Promise<ScheduleEntry | null>
  deleteEntry: (id: string) => Promise<void>
  createReminder: (input: api.ReminderPayload) => Promise<Reminder | null>
  updateReminder: (id: string, input: api.ReminderPayload) => Promise<Reminder | null>
  deleteReminder: (id: string) => Promise<void>
  createPreset: (name: string, data: SchedulePresetData) => Promise<void>
  updatePreset: (id: string, patch: { name?: string; data?: SchedulePresetData }) => Promise<void>
  deletePreset: (id: string) => Promise<void>
  applyPreset: (source: PresetSource, mode: PresetApplyMode) => Promise<void>
  /** Snapshot of the current timetable as preset data (for "Save as preset"). */
  currentPresetData: () => SchedulePresetData
  weekEvents: (weekStart: string) => CalendarEvent[]
  todayEvents: () => CalendarEvent[]
}

function todayDateString(): string {
  return dayjs().format('YYYY-MM-DD')
}

function formatError(err: unknown): string {
  return err instanceof Error ? err.message : String(err)
}

function useScheduleAction<TArgs extends unknown[], TData>(
  queryClient: QueryClient,
  mutationFn: (...args: TArgs) => Promise<TData>,
  onSuccess: (data: TData, args: TArgs) => Promise<void> | void,
  onStart: () => void,
  onError: (err: unknown) => void
): (...args: TArgs) => Promise<TData | null> {
  const { mutateAsync } = useMutation(
    {
      mutationFn: (args: TArgs) => mutationFn(...args),
      onMutate: () => onStart(),
      onSuccess: (data, args) => onSuccess(data, args),
      onError: (err) => onError(err)
    },
    queryClient
  )

  return useCallback(
    async (...args: TArgs): Promise<TData | null> => {
      try {
        return await mutateAsync(args)
      } catch {
        return null
      }
    },
    [mutateAsync]
  )
}

function useScheduleVoidAction<TArgs extends unknown[]>(
  queryClient: QueryClient,
  mutationFn: (...args: TArgs) => Promise<unknown>,
  onSuccess: (data: unknown, args: TArgs) => Promise<void> | void,
  onStart: () => void,
  onError: (err: unknown) => void
): (...args: TArgs) => Promise<void> {
  const run = useScheduleAction(queryClient, mutationFn, onSuccess, onStart, onError)
  return useCallback(
    async (...args: TArgs): Promise<void> => {
      await run(...args)
    },
    [run]
  )
}

export function useScheduleController(): ScheduleController {
  const queryClient = useAppQueryClient()
  const [actionError, setActionError] = useState<string | null>(null)

  const entriesQuery = useQuery(scheduleQueries.entries(), queryClient)
  const remindersQuery = useQuery(scheduleQueries.reminders(), queryClient)
  const presetsQuery = useQuery(scheduleQueries.presets(), queryClient)

  const entries = entriesQuery.data ?? EMPTY_ENTRIES
  const reminders = remindersQuery.data ?? EMPTY_REMINDERS
  const presets = presetsQuery.data ?? EMPTY_PRESETS
  const loading = entriesQuery.isPending || remindersQuery.isPending || presetsQuery.isPending

  const clearActionError = useCallback(() => setActionError(null), [])
  const recordActionError = useCallback((err: unknown) => setActionError(formatError(err)), [])

  const createEntry = useScheduleAction(
    queryClient,
    (input: api.ScheduleEntryPayload) => api.createEntry(input),
    (entry) => {
      queryClient.setQueryData<ScheduleEntry[]>(scheduleQueryKeys.entries(), (prev) =>
        prev ? [...prev, entry] : [entry]
      )
    },
    clearActionError,
    recordActionError
  )

  const updateEntry = useScheduleAction(
    queryClient,
    (id: string, input: api.ScheduleEntryPayload) => api.updateEntry(id, input),
    (entry, [id]) => {
      queryClient.setQueryData<ScheduleEntry[]>(scheduleQueryKeys.entries(), (prev) =>
        prev ? prev.map((e) => (e.id === id ? entry : e)) : [entry]
      )
    },
    clearActionError,
    recordActionError
  )

  const deleteEntry = useScheduleVoidAction(
    queryClient,
    (id: string) => api.deleteEntry(id),
    (_data, [id]) => {
      queryClient.setQueryData<ScheduleEntry[]>(scheduleQueryKeys.entries(), (prev) =>
        prev ? prev.filter((e) => e.id !== id) : EMPTY_ENTRIES
      )
    },
    clearActionError,
    recordActionError
  )

  const createReminder = useScheduleAction(
    queryClient,
    (input: api.ReminderPayload) => api.createReminder(input),
    (reminder) => {
      queryClient.setQueryData<Reminder[]>(scheduleQueryKeys.reminders(), (prev) =>
        prev ? [...prev, reminder] : [reminder]
      )
    },
    clearActionError,
    recordActionError
  )

  const updateReminder = useScheduleAction(
    queryClient,
    (id: string, input: api.ReminderPayload) => api.updateReminder(id, input),
    (reminder, [id]) => {
      queryClient.setQueryData<Reminder[]>(scheduleQueryKeys.reminders(), (prev) =>
        prev ? prev.map((r) => (r.id === id ? reminder : r)) : [reminder]
      )
    },
    clearActionError,
    recordActionError
  )

  const deleteReminder = useScheduleVoidAction(
    queryClient,
    (id: string) => api.deleteReminder(id),
    (_data, [id]) => {
      queryClient.setQueryData<Reminder[]>(scheduleQueryKeys.reminders(), (prev) =>
        prev ? prev.filter((r) => r.id !== id) : EMPTY_REMINDERS
      )
    },
    clearActionError,
    recordActionError
  )

  const createPreset = useScheduleVoidAction(
    queryClient,
    (name: string, data: SchedulePresetData) => api.createPreset(name, data),
    (preset) => {
      const created = preset as SchedulePreset
      queryClient.setQueryData<SchedulePreset[]>(scheduleQueryKeys.presets(), (prev) =>
        prev ? [...prev, created] : [created]
      )
    },
    clearActionError,
    recordActionError
  )

  const updatePreset = useScheduleVoidAction(
    queryClient,
    (id: string, patch: { name?: string; data?: SchedulePresetData }) =>
      api.updatePreset(id, patch),
    (preset, [id]) => {
      const updated = preset as SchedulePreset
      queryClient.setQueryData<SchedulePreset[]>(scheduleQueryKeys.presets(), (prev) =>
        prev ? prev.map((p) => (p.id === id ? updated : p)) : [updated]
      )
    },
    clearActionError,
    recordActionError
  )

  const deletePreset = useScheduleVoidAction(
    queryClient,
    (id: string) => api.deletePreset(id),
    (_data, [id]) => {
      queryClient.setQueryData<SchedulePreset[]>(scheduleQueryKeys.presets(), (prev) =>
        prev ? prev.filter((p) => p.id !== id) : EMPTY_PRESETS
      )
    },
    clearActionError,
    recordActionError
  )

  const applyPreset = useScheduleVoidAction(
    queryClient,
    (source: PresetSource, mode: PresetApplyMode) => api.applyPreset(source, mode),
    async () => {
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.entries() }),
        queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.reminders() }),
        queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.presets() })
      ])
    },
    clearActionError,
    recordActionError
  )

  const queryError = entriesQuery.error ?? remindersQuery.error ?? presetsQuery.error
  const error = actionError ?? (queryError ? formatError(queryError) : null)

  const refresh = useCallback(() => {
    setActionError(null)
    void queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.all })
  }, [queryClient])

  const currentPresetData = useCallback((): SchedulePresetData => {
    return {
      periods: entries.map((e) => ({
        title: e.title,
        recurrenceKind: e.recurrenceKind,
        weekdays: e.weekdays,
        date: e.date,
        startTime: e.startTime,
        endTime: e.endTime,
        category: e.category,
        color: e.color,
        notes: e.notes,
        linkedPageId: e.linkedPageId,
        notifications: e.notifications ?? DEFAULT_PERIOD_NOTIFICATIONS
      })),
      reminders: reminders.map((r) => ({
        title: r.title,
        dueDatetime: r.dueDatetime,
        linkedPageId: r.linkedPageId,
        message: r.message,
        notifications: r.notifications ?? DEFAULT_REMINDER_NOTIFICATIONS
      }))
    }
  }, [entries, reminders])

  const weekEvents = useCallback(
    (weekStart: string): CalendarEvent[] => expandForWeek(entries, reminders, weekStart),
    [entries, reminders]
  )

  const todayEvents = useCallback((): CalendarEvent[] => {
    const weekStart = getWeekStart(todayDateString(), SCHEDULE_FIRST_DAY_OF_WEEK)
    return expandForWeek(entries, reminders, weekStart).filter((e) =>
      e.start.startsWith(todayDateString())
    )
  }, [entries, reminders])

  return {
    entries,
    reminders,
    presets,
    loading,
    error,
    refresh,
    createEntry,
    updateEntry,
    deleteEntry,
    createReminder,
    updateReminder,
    deleteReminder,
    createPreset,
    updatePreset,
    deletePreset,
    applyPreset,
    currentPresetData,
    weekEvents,
    todayEvents
  }
}
