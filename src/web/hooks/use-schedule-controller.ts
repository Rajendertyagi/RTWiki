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
import { useMutation, useQuery } from '@tanstack/react-query'
import dayjs from 'dayjs'
import { useCallback } from 'react'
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

export function useScheduleController(): ScheduleController {
  const queryClient = useAppQueryClient()

  const entriesQuery = useQuery(scheduleQueries.entries(), queryClient)
  const remindersQuery = useQuery(scheduleQueries.reminders(), queryClient)
  const presetsQuery = useQuery(scheduleQueries.presets(), queryClient)

  const entries = entriesQuery.data ?? EMPTY_ENTRIES
  const reminders = remindersQuery.data ?? EMPTY_REMINDERS
  const presets = presetsQuery.data ?? EMPTY_PRESETS
  const loading = entriesQuery.isPending || remindersQuery.isPending || presetsQuery.isPending

  const createEntryMutation = useMutation(
    {
      mutationFn: (input: api.ScheduleEntryPayload) => api.createEntry(input),
      onSuccess: (entry) => {
        queryClient.setQueryData<ScheduleEntry[]>(scheduleQueryKeys.entries(), (prev) =>
          prev ? [...prev, entry] : [entry]
        )
      }
    },
    queryClient
  )

  const updateEntryMutation = useMutation(
    {
      mutationFn: ({ id, input }: { id: string; input: api.ScheduleEntryPayload }) =>
        api.updateEntry(id, input),
      onSuccess: (entry, { id }) => {
        queryClient.setQueryData<ScheduleEntry[]>(scheduleQueryKeys.entries(), (prev) =>
          prev ? prev.map((e) => (e.id === id ? entry : e)) : [entry]
        )
      }
    },
    queryClient
  )

  const deleteEntryMutation = useMutation(
    {
      mutationFn: (id: string) => api.deleteEntry(id),
      onSuccess: (_data, id) => {
        queryClient.setQueryData<ScheduleEntry[]>(scheduleQueryKeys.entries(), (prev) =>
          prev ? prev.filter((e) => e.id !== id) : EMPTY_ENTRIES
        )
      }
    },
    queryClient
  )

  const createReminderMutation = useMutation(
    {
      mutationFn: (input: api.ReminderPayload) => api.createReminder(input),
      onSuccess: (reminder) => {
        queryClient.setQueryData<Reminder[]>(scheduleQueryKeys.reminders(), (prev) =>
          prev ? [...prev, reminder] : [reminder]
        )
      }
    },
    queryClient
  )

  const updateReminderMutation = useMutation(
    {
      mutationFn: ({ id, input }: { id: string; input: api.ReminderPayload }) =>
        api.updateReminder(id, input),
      onSuccess: (reminder, { id }) => {
        queryClient.setQueryData<Reminder[]>(scheduleQueryKeys.reminders(), (prev) =>
          prev ? prev.map((r) => (r.id === id ? reminder : r)) : [reminder]
        )
      }
    },
    queryClient
  )

  const deleteReminderMutation = useMutation(
    {
      mutationFn: (id: string) => api.deleteReminder(id),
      onSuccess: (_data, id) => {
        queryClient.setQueryData<Reminder[]>(scheduleQueryKeys.reminders(), (prev) =>
          prev ? prev.filter((r) => r.id !== id) : EMPTY_REMINDERS
        )
      }
    },
    queryClient
  )

  const createPresetMutation = useMutation(
    {
      mutationFn: ({ name, data }: { name: string; data: SchedulePresetData }) =>
        api.createPreset(name, data),
      onSuccess: (preset) => {
        queryClient.setQueryData<SchedulePreset[]>(scheduleQueryKeys.presets(), (prev) =>
          prev ? [...prev, preset] : [preset]
        )
      }
    },
    queryClient
  )

  const updatePresetMutation = useMutation(
    {
      mutationFn: ({
        id,
        patch
      }: {
        id: string
        patch: { name?: string; data?: SchedulePresetData }
      }) => api.updatePreset(id, patch),
      onSuccess: (preset, { id }) => {
        queryClient.setQueryData<SchedulePreset[]>(scheduleQueryKeys.presets(), (prev) =>
          prev ? prev.map((p) => (p.id === id ? preset : p)) : [preset]
        )
      }
    },
    queryClient
  )

  const deletePresetMutation = useMutation(
    {
      mutationFn: (id: string) => api.deletePreset(id),
      onSuccess: (_data, id) => {
        queryClient.setQueryData<SchedulePreset[]>(scheduleQueryKeys.presets(), (prev) =>
          prev ? prev.filter((p) => p.id !== id) : EMPTY_PRESETS
        )
      }
    },
    queryClient
  )

  const applyPresetMutation = useMutation(
    {
      mutationFn: ({ source, mode }: { source: PresetSource; mode: PresetApplyMode }) =>
        api.applyPreset(source, mode),
      onSuccess: async () => {
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.entries() }),
          queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.reminders() }),
          queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.presets() })
        ])
      }
    },
    queryClient
  )

  const firstError =
    createEntryMutation.error ??
    updateEntryMutation.error ??
    deleteEntryMutation.error ??
    createReminderMutation.error ??
    updateReminderMutation.error ??
    deleteReminderMutation.error ??
    createPresetMutation.error ??
    updatePresetMutation.error ??
    deletePresetMutation.error ??
    applyPresetMutation.error ??
    entriesQuery.error ??
    remindersQuery.error ??
    presetsQuery.error
  const error =
    firstError instanceof Error ? firstError.message : firstError ? String(firstError) : null

  const refresh = useCallback(() => {
    void queryClient.invalidateQueries({ queryKey: scheduleQueryKeys.all })
  }, [queryClient])

  const createEntry = useCallback(
    async (input: api.ScheduleEntryPayload) => {
      try {
        return await createEntryMutation.mutateAsync(input)
      } catch {
        return null
      }
    },
    [createEntryMutation.mutateAsync]
  )

  const updateEntry = useCallback(
    async (id: string, input: api.ScheduleEntryPayload) => {
      try {
        return await updateEntryMutation.mutateAsync({ id, input })
      } catch {
        return null
      }
    },
    [updateEntryMutation.mutateAsync]
  )

  const deleteEntry = useCallback(
    async (id: string) => {
      try {
        await deleteEntryMutation.mutateAsync(id)
      } catch {
        // Error surfaced via mutation.error -> controller.error
      }
    },
    [deleteEntryMutation.mutateAsync]
  )

  const createReminder = useCallback(
    async (input: api.ReminderPayload) => {
      try {
        return await createReminderMutation.mutateAsync(input)
      } catch {
        return null
      }
    },
    [createReminderMutation.mutateAsync]
  )

  const updateReminder = useCallback(
    async (id: string, input: api.ReminderPayload) => {
      try {
        return await updateReminderMutation.mutateAsync({ id, input })
      } catch {
        return null
      }
    },
    [updateReminderMutation.mutateAsync]
  )

  const deleteReminder = useCallback(
    async (id: string) => {
      try {
        await deleteReminderMutation.mutateAsync(id)
      } catch {
        // Error surfaced via mutation.error -> controller.error
      }
    },
    [deleteReminderMutation.mutateAsync]
  )

  const createPreset = useCallback(
    async (name: string, data: SchedulePresetData) => {
      try {
        await createPresetMutation.mutateAsync({ name, data })
      } catch {
        // Error surfaced via mutation.error -> controller.error
      }
    },
    [createPresetMutation.mutateAsync]
  )

  const updatePreset = useCallback(
    async (id: string, patch: { name?: string; data?: SchedulePresetData }) => {
      try {
        await updatePresetMutation.mutateAsync({ id, patch })
      } catch {
        // Error surfaced via mutation.error -> controller.error
      }
    },
    [updatePresetMutation.mutateAsync]
  )

  const deletePreset = useCallback(
    async (id: string) => {
      try {
        await deletePresetMutation.mutateAsync(id)
      } catch {
        // Error surfaced via mutation.error -> controller.error
      }
    },
    [deletePresetMutation.mutateAsync]
  )

  const applyPreset = useCallback(
    async (source: PresetSource, mode: PresetApplyMode) => {
      try {
        await applyPresetMutation.mutateAsync({ source, mode })
      } catch {
        // Error surfaced via mutation.error -> controller.error
      }
    },
    [applyPresetMutation.mutateAsync]
  )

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
