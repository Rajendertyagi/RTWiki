export type {
  PeriodNotificationPrefs,
  PeriodTemplate,
  RecurrenceKind,
  Reminder,
  ReminderNotificationPrefs,
  ReminderTemplate,
  ScheduleEntry,
  SchedulePreset,
  SchedulePresetData
} from './generated/index.js'

/**
 * A flattened, render-ready calendar occurrence. The frontend maps this onto
 * Mantine's `ScheduleEventData`. Generated (not stored) by expanding the
 * recurring/one-off models for a visible range.
 */
export interface CalendarEvent {
  id: string
  title: string
  /** YYYY-MM-DD HH:mm:ss */
  start: string
  /** YYYY-MM-DD HH:mm:ss */
  end: string
  color: string
  kind: 'period' | 'reminder'
  /** Original entry or reminder id. */
  sourceId: string
  allDay: boolean
}

/** How a preset is applied to the current timetable. */
export type PresetApplyMode = 'replace' | 'add'

/** Identifies which preset to apply: a built-in key or a custom preset id. */
export type PresetSource = { type: 'builtin'; key: string } | { type: 'custom'; id: string }
