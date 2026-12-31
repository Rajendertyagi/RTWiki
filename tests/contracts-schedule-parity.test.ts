import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import type { z } from 'zod'
import {
  DEFAULT_PERIOD_NOTIFICATIONS,
  DEFAULT_REMINDER_NOTIFICATIONS
} from '../src/shared/constants/index.js'
import type {
  PeriodNotificationPrefs as GeneratedPeriodNotificationPrefs,
  PeriodTemplate as GeneratedPeriodTemplate,
  RecurrenceKind as GeneratedRecurrenceKind,
  Reminder as GeneratedReminder,
  ReminderNotificationPrefs as GeneratedReminderNotificationPrefs,
  ReminderTemplate as GeneratedReminderTemplate,
  ScheduleEntry as GeneratedScheduleEntry,
  SchedulePresetData as GeneratedSchedulePresetData
} from '../src/shared/contracts/generated/index.js'
import type {
  PeriodNotificationPrefs,
  PeriodTemplate,
  PresetApplyMode,
  PresetSource,
  RecurrenceKind,
  Reminder,
  ReminderNotificationPrefs,
  ReminderTemplate,
  ScheduleEntry,
  SchedulePresetData
} from '../src/shared/contracts/schedule.js'
import {
  type applyPresetSchema,
  createPresetSchema,
  type periodNotificationPrefsSchema,
  periodTemplateSchema,
  type ReminderInput,
  type reminderNotificationPrefsSchema,
  reminderSchema,
  reminderTemplateSchema,
  type ScheduleEntryInput,
  scheduleEntrySchema,
  schedulePresetDataSchema
} from '../src/shared/schemas/schedule.js'

type AssertBidirectional<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false

// Re-export identity checks (src/shared/contracts/schedule.ts -> generated/index.ts).
type _ReExportRecurrenceKind = AssertBidirectional<RecurrenceKind, GeneratedRecurrenceKind>
type _ReExportPeriodNotificationPrefs = AssertBidirectional<
  PeriodNotificationPrefs,
  GeneratedPeriodNotificationPrefs
>
type _ReExportReminderNotificationPrefs = AssertBidirectional<
  ReminderNotificationPrefs,
  GeneratedReminderNotificationPrefs
>
type _ReExportScheduleEntry = AssertBidirectional<ScheduleEntry, GeneratedScheduleEntry>
type _ReExportReminder = AssertBidirectional<Reminder, GeneratedReminder>
type _ReExportPeriodTemplate = AssertBidirectional<PeriodTemplate, GeneratedPeriodTemplate>
type _ReExportReminderTemplate = AssertBidirectional<ReminderTemplate, GeneratedReminderTemplate>
type _ReExportSchedulePresetData = AssertBidirectional<
  SchedulePresetData,
  GeneratedSchedulePresetData
>

// Compile-time bidirectional parity between Rust-owned ts-rs contracts and Zod schemas.
type _CheckRecurrenceKind = AssertBidirectional<
  z.infer<typeof scheduleEntrySchema>['recurrenceKind'],
  GeneratedRecurrenceKind
>
type _CheckPeriodNotificationPrefs = AssertBidirectional<
  z.infer<typeof periodNotificationPrefsSchema>,
  GeneratedPeriodNotificationPrefs
>
type _CheckReminderNotificationPrefs = AssertBidirectional<
  z.infer<typeof reminderNotificationPrefsSchema>,
  GeneratedReminderNotificationPrefs
>
type _CheckScheduleEntryFields = AssertBidirectional<
  ScheduleEntryInput,
  Omit<GeneratedScheduleEntry, 'id' | 'enabled' | 'createdAt' | 'updatedAt'>
>
type _CheckReminderFields = AssertBidirectional<
  ReminderInput,
  Omit<GeneratedReminder, 'id' | 'enabled' | 'createdAt' | 'updatedAt'>
>
type _CheckPeriodTemplateOutput = AssertBidirectional<
  z.infer<typeof periodTemplateSchema>,
  Required<GeneratedPeriodTemplate>
>
type _CheckPeriodTemplateInput = AssertBidirectional<
  z.input<typeof periodTemplateSchema>,
  Omit<GeneratedPeriodTemplate, 'weekdays' | 'date'> & {
    weekdays?: Array<number> | null
    date?: string | null
  }
>
type _CheckReminderTemplateInput = AssertBidirectional<
  z.input<typeof reminderTemplateSchema>,
  GeneratedReminderTemplate
>
type _CheckReminderTemplateOutput = AssertBidirectional<
  z.infer<typeof reminderTemplateSchema>,
  Required<GeneratedReminderTemplate>
>
type _CheckSchedulePresetDataOutput = AssertBidirectional<
  z.infer<typeof schedulePresetDataSchema>,
  {
    periods: Required<GeneratedPeriodTemplate>[]
    reminders: Required<GeneratedReminderTemplate>[]
  }
>
type _CheckPresetApplyMode = AssertBidirectional<
  z.infer<typeof applyPresetSchema>['mode'],
  PresetApplyMode
>
type _CheckPresetSource = AssertBidirectional<
  z.infer<typeof applyPresetSchema>['source'],
  PresetSource
>

const _typeChecks: [
  _ReExportRecurrenceKind,
  _ReExportPeriodNotificationPrefs,
  _ReExportReminderNotificationPrefs,
  _ReExportScheduleEntry,
  _ReExportReminder,
  _ReExportPeriodTemplate,
  _ReExportReminderTemplate,
  _ReExportSchedulePresetData,
  _CheckRecurrenceKind,
  _CheckPeriodNotificationPrefs,
  _CheckReminderNotificationPrefs,
  _CheckScheduleEntryFields,
  _CheckReminderFields,
  _CheckPeriodTemplateOutput,
  _CheckPeriodTemplateInput,
  _CheckReminderTemplateInput,
  _CheckReminderTemplateOutput,
  _CheckSchedulePresetDataOutput,
  _CheckPresetApplyMode,
  _CheckPresetSource
] = [
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true
]

interface ScheduleWireParityFixture {
  weeklyEntry: Record<string, unknown>
  oneoffEntry: Record<string, unknown>
  reminderFull: Record<string, unknown>
  reminderMinimal: Record<string, unknown>
  presetOmittedNotifications: {
    id: string
    name: string
    data: {
      periods: Record<string, unknown>[]
      reminders: Record<string, unknown>[]
    }
    builtin: boolean
    createdAt: string | null
    updatedAt: string | null
  }
  presetBuiltinFull: {
    id: string
    name: string
    data: {
      periods: Record<string, unknown>[]
      reminders: Record<string, unknown>[]
    }
    builtin: boolean
    createdAt: string | null
    updatedAt: string | null
  }
}

const wireFixturePath = resolve(
  import.meta.dir,
  '../src-tauri/tests/fixtures/schedule-wire-parity.json'
)
const wireFixture = JSON.parse(readFileSync(wireFixturePath, 'utf8')) as ScheduleWireParityFixture

describe('Rust-owned Schedule wire contracts & Zod runtime parity (WP-2-D)', () => {
  test('compile-time bidirectional assignability checks are inhabited', () => {
    expect(_typeChecks.length).toBe(20)
  })

  test('Zod accepts actual Rust-serialized ScheduleEntry and Reminder JSON', () => {
    const parsedWeekly = scheduleEntrySchema.parse(wireFixture.weeklyEntry)
    expect(parsedWeekly.recurrenceKind).toBe('weekly')
    expect(parsedWeekly.weekdays).toEqual([1, 3, 5])
    expect(parsedWeekly.date).toBeNull()

    const parsedOneoff = scheduleEntrySchema.parse(wireFixture.oneoffEntry)
    expect(parsedOneoff.recurrenceKind).toBe('oneoff')
    expect(parsedOneoff.weekdays).toBeNull()
    expect(parsedOneoff.date).toBe('2026-06-15')

    const parsedReminderFull = reminderSchema.parse(wireFixture.reminderFull)
    expect(parsedReminderFull.title).toBe('Submit lab report')
    expect(parsedReminderFull.linkedPageId).toBe('11111111-1111-4111-8111-111111111111')

    const parsedReminderMinimal = reminderSchema.parse(wireFixture.reminderMinimal)
    expect(parsedReminderMinimal.linkedPageId).toBeNull()
    expect(parsedReminderMinimal.message).toBeNull()
  })

  test('Rust omits None notifications on PeriodTemplate and ReminderTemplate and Zod applies defaults', () => {
    const minimalPeriod = wireFixture.presetOmittedNotifications.data.periods[0]
    const minimalReminder = wireFixture.presetOmittedNotifications.data.reminders[0]

    // skip_serializing_if = "Option::is_none" must omit notifications (never emit null).
    expect('notifications' in minimalPeriod).toBe(false)
    expect('notifications' in minimalReminder).toBe(false)

    // Explicit null for notifications must be rejected by Zod (confirms why skip_serializing_if is load-bearing).
    expect(periodTemplateSchema.safeParse({ ...minimalPeriod, notifications: null }).success).toBe(
      false
    )
    expect(
      reminderTemplateSchema.safeParse({ ...minimalReminder, notifications: null }).success
    ).toBe(false)

    const parsedMinimalData = schedulePresetDataSchema.parse(
      wireFixture.presetOmittedNotifications.data
    )
    expect(parsedMinimalData.periods[0].notifications).toEqual(DEFAULT_PERIOD_NOTIFICATIONS)
    expect(parsedMinimalData.reminders[0].notifications).toEqual(DEFAULT_REMINDER_NOTIFICATIONS)

    const parsedCreateMinimal = createPresetSchema.parse({
      name: wireFixture.presetOmittedNotifications.name,
      data: wireFixture.presetOmittedNotifications.data
    })
    expect(parsedCreateMinimal.name).toBe('Minimal Custom')

    const parsedBuiltinData = schedulePresetDataSchema.parse(wireFixture.presetBuiltinFull.data)
    expect(parsedBuiltinData.periods[0].color).toBe('teal')
    expect(parsedBuiltinData.reminders[0].message).toBe('Timed 30m')
    expect(wireFixture.presetBuiltinFull.builtin).toBe(true)
    expect(wireFixture.presetBuiltinFull.createdAt).toBeNull()
    expect(wireFixture.presetBuiltinFull.updatedAt).toBeNull()
  })
})
