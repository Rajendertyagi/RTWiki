/**
 * Pure IANA wall-clock & DST resolver for the Study Scheduler.
 *
 * Uses native `Intl.DateTimeFormat` with `hourCycle: 'h23'` (avoiding ICU
 * `24:00` midnight quirks) — zero extra timezone libraries or plugins.
 * Invalid IANA zones fail loudly instead of silently substituting the host zone.
 */

export interface WallParts {
  year: number
  month: number // 1..12
  day: number // 1..31
  weekday: number // 0 (Sun)..6 (Sat)
  hour: number // 0..23
  minute: number // 0..59
}

export interface ResolvedWallTime {
  instantMs: number
  kind: 'exact' | 'gap' | 'overlap'
}

const WEEKDAY_INDEX: Record<string, number> = {
  Sun: 0,
  Mon: 1,
  Tue: 2,
  Wed: 3,
  Thu: 4,
  Fri: 5,
  Sat: 6
}

const formatterCache = new Map<string, Intl.DateTimeFormat>()

/** Returns the cached `Intl.DateTimeFormat` for an explicit IANA zone (throws on invalid zone). */
function getFormatter(timeZone: string): Intl.DateTimeFormat {
  const cached = formatterCache.get(timeZone)
  if (cached) return cached
  if (!timeZone || typeof timeZone !== 'string') {
    throw new RangeError(`Invalid IANA time zone: ${String(timeZone)}`)
  }
  const formatter = new Intl.DateTimeFormat('en-US', {
    timeZone,
    hourCycle: 'h23',
    weekday: 'short',
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit'
  })
  formatterCache.set(timeZone, formatter)
  return formatter
}

/** Validates an explicit IANA time zone and returns it; throws `RangeError` if invalid. */
export function assertValidTimeZone(timeZone: string): string {
  getFormatter(timeZone)
  return timeZone
}

/** Returns the host's IANA time zone name. */
export function hostTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone
}

/** Formats an epoch instant (ms) into wall-clock parts in the given IANA zone. */
export function getWallParts(instantMs: number, timeZone: string): WallParts {
  const parts = getFormatter(timeZone).formatToParts(new Date(instantMs))
  let year = 0
  let month = 0
  let day = 0
  let weekday = 0
  let hour = 0
  let minute = 0
  for (const part of parts) {
    switch (part.type) {
      case 'year':
        year = Number(part.value)
        break
      case 'month':
        month = Number(part.value)
        break
      case 'day':
        day = Number(part.value)
        break
      case 'weekday':
        weekday = WEEKDAY_INDEX[part.value] ?? 0
        break
      case 'hour':
        hour = Number(part.value) % 24
        break
      case 'minute':
        minute = Number(part.value)
        break
    }
  }
  return { year, month, day, weekday, hour, minute }
}

/** Returns `YYYY-MM-DD` for an epoch instant (ms) in the given IANA zone. */
export function formatYmd(year: number, month: number, day: number): string {
  return `${year}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`
}

/** Returns `YYYY-MM-DD` for a UTC epoch instant (ms) in the given IANA zone. */
export function localYmd(instantMs: number, timeZone: string): string {
  const p = getWallParts(instantMs, timeZone)
  return formatYmd(p.year, p.month, p.day)
}

/** Adds whole calendar days purely in Gregorian calendar math (no host-zone drift). */
export function addCalendarDays(
  year: number,
  month: number,
  day: number,
  deltaDays: number
): { year: number; month: number; day: number; weekday: number } {
  const d = new Date(Date.UTC(year, month - 1, day + deltaDays))
  return {
    year: d.getUTCFullYear(),
    month: d.getUTCMonth() + 1,
    day: d.getUTCDate(),
    weekday: d.getUTCDay()
  }
}

/** Parses a strict `YYYY-MM-DD` calendar date, returning null if malformed. */
export function parseYmd(dateStr: string): { year: number; month: number; day: number } | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(dateStr)
  if (!m) return null
  const year = Number(m[1])
  const month = Number(m[2])
  const day = Number(m[3])
  if (month < 1 || month > 12 || day < 1 || day > 31) return null
  const check = new Date(Date.UTC(year, month - 1, day))
  if (
    check.getUTCFullYear() !== year ||
    check.getUTCMonth() + 1 !== month ||
    check.getUTCDate() !== day
  ) {
    return null
  }
  return { year, month, day }
}

/** Parses a strict `HH:mm` time (`00..23:00..59`), returning null if invalid. */
export function parseHourMinute(hhmm: string): { hour: number; minute: number } | null {
  const m = /^(?:([01]\d|2[0-3])):([0-5]\d)$/.exec(hhmm)
  if (!m) return null
  return { hour: Number(m[1]), minute: Number(m[2]) }
}

/** Returns the zone's UTC offset in milliseconds at `instantMs` (local - UTC). */
function offsetMsAt(instantMs: number, timeZone: string): number {
  const p = getWallParts(instantMs, timeZone)
  const asUtc = Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute, 0, 0)
  // Align instantMs to the minute so seconds/ms don't skew the offset.
  const rounded = Math.floor(instantMs / 60_000) * 60_000
  return asUtc - rounded
}

/** Compares a wall-clock instant's local `(y, m, d, h, min)` against a target tuple as UTC ms. */
function wallAsUtcMs(
  year: number,
  month: number,
  day: number,
  hour: number,
  minute: number
): number {
  return Date.UTC(year, month - 1, day, hour, minute, 0, 0)
}

/**
 * Resolves a local wall-clock `(year, month, day, hour, minute)` in an explicit IANA zone.
 *
 * - Exact match: returns `{ instantMs, kind: 'exact' }`.
 * - Fall-back overlap (2+ candidates): returns the **earliest** instant (`kind: 'overlap'`).
 * - Spring-forward gap / skipped date (0 candidates): binary-searches the transition
 *   instant to the minute within ±48 h so it fires once when the clock jumps past it.
 * - Unresolvable: returns `null` rather than inventing an instant.
 */
export function resolveWallTime(
  year: number,
  month: number,
  day: number,
  hour: number,
  minute: number,
  timeZone: string
): ResolvedWallTime | null {
  assertValidTimeZone(timeZone)
  const targetWallMs = wallAsUtcMs(year, month, day, hour, minute)

  // Probe ±48 h to collect all distinct UTC offsets near this local date.
  const distinctOffsets = new Set<number>()
  for (let hours = -48; hours <= 48; hours += 6) {
    distinctOffsets.add(offsetMsAt(targetWallMs + hours * 3_600_000, timeZone))
  }

  const candidates: number[] = []
  for (const off of distinctOffsets) {
    const candidate = targetWallMs - off
    const p = getWallParts(candidate, timeZone)
    if (
      p.year === year &&
      p.month === month &&
      p.day === day &&
      p.hour === hour &&
      p.minute === minute
    ) {
      candidates.push(candidate)
    }
  }

  if (candidates.length === 1) {
    return { instantMs: candidates[0], kind: 'exact' }
  }
  if (candidates.length > 1) {
    return { instantMs: Math.min(...candidates), kind: 'overlap' }
  }

  // Zero candidates: bracket the transition where local wall time crosses targetWallMs.
  const stepMs = 3_600_000
  let lo: number | null = null
  let hi: number | null = null
  const start = targetWallMs - 48 * stepMs
  const end = targetWallMs + 48 * stepMs
  let prevInstant = start
  const prevParts = getWallParts(prevInstant, timeZone)
  let prevWall = wallAsUtcMs(
    prevParts.year,
    prevParts.month,
    prevParts.day,
    prevParts.hour,
    prevParts.minute
  )

  for (let t = start + stepMs; t <= end; t += stepMs) {
    const p = getWallParts(t, timeZone)
    const w = wallAsUtcMs(p.year, p.month, p.day, p.hour, p.minute)
    if (prevWall < targetWallMs && w >= targetWallMs) {
      lo = prevInstant
      hi = t
      break
    }
    prevInstant = t
    prevWall = w
  }

  if (lo === null || hi === null) return null

  // Binary-search to the exact first minute at or after the jump.
  let loMin = Math.floor(lo / 60_000)
  let hiMin = Math.floor(hi / 60_000)
  while (hiMin - loMin > 1) {
    const midMin = Math.floor((loMin + hiMin) / 2)
    const p = getWallParts(midMin * 60_000, timeZone)
    const w = wallAsUtcMs(p.year, p.month, p.day, p.hour, p.minute)
    if (w < targetWallMs) {
      loMin = midMin
    } else {
      hiMin = midMin
    }
  }
  return { instantMs: hiMin * 60_000, kind: 'gap' }
}

/** Computes a reminder/lead-time instant purely by elapsed milliseconds. */
export function addElapsedMinutes(instantMs: number, offsetMinutes: number): number {
  return instantMs + offsetMinutes * 60_000
}

/** Evaluates quiet hours in an explicit IANA zone, including midnight-crossing windows. */
export function isWithinQuietHours(
  instantMs: number,
  start: string | null,
  end: string | null,
  timeZone: string
): boolean {
  if (!start || !end || start === end) return false
  const s = parseHourMinute(start)
  const e = parseHourMinute(end)
  if (!s || !e) return false
  const p = getWallParts(instantMs, timeZone)
  const cur = p.hour * 60 + p.minute
  const startMin = s.hour * 60 + s.minute
  const endMin = e.hour * 60 + e.minute
  if (startMin < endMin) return cur >= startMin && cur < endMin
  return cur >= startMin || cur < endMin
}
