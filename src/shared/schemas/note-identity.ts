import { z } from 'zod'

/**
 * Per-page identity values, defined exactly once (AGENTS.md §5).
 *
 * `NULL` in storage means "unset" — there is deliberately no magic sentinel
 * string. These tuples are the complete set of values a client may write; the
 * Zod enums below are derived from them so a value cannot be accepted by one
 * layer and refused by another.
 *
 * Colours are Mantine theme colour names, not raw hex: the web layer resolves
 * them through Mantine tokens, so a theme change updates every surface at once.
 * Icons are semantic keys mapped to Tabler components by the one shared
 * `PageIdentityBadge`; no surface owns a second mapping.
 */
export const NOTE_ICONS = [
  'note',
  'book',
  'star',
  'heart',
  'idea',
  'question',
  'warning',
  'check',
  'code',
  'file',
  'folder',
  'calendar',
  'link',
  'photo',
  'music',
  'rocket'
] as const

export const NOTE_COLORS = [
  'gray',
  'red',
  'pink',
  'grape',
  'violet',
  'blue',
  'cyan',
  'teal',
  'green',
  'lime',
  'yellow',
  'orange'
] as const

export type NoteIcon = (typeof NOTE_ICONS)[number]
export type NoteColor = (typeof NOTE_COLORS)[number]

export const NoteIconSchema = z.enum(NOTE_ICONS)
export const NoteColorSchema = z.enum(NOTE_COLORS)

/** Runtime guard for the shared note-icon union, derived from {@link NOTE_ICONS}. */
export function isNoteIcon(value: unknown): value is NoteIcon {
  return typeof value === 'string' && (NOTE_ICONS as readonly string[]).includes(value)
}

/** Runtime guard for the shared note-colour union, derived from {@link NOTE_COLORS}. */
export function isNoteColor(value: unknown): value is NoteColor {
  return typeof value === 'string' && (NOTE_COLORS as readonly string[]).includes(value)
}
