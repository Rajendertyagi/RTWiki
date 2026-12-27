import { notifications } from '@mantine/notifications'
import type { Reminder, ScheduleEntry } from '@rtwiki/shared/contracts/schedule'
import { z } from 'zod'
import {
  defaultSchedulerPreferences,
  type SchedulerPreferences
} from '../features/workspace/scheduler-preferences.js'
import { listEntries, listReminders } from '../services/schedule-api.js'
import { showOsNotification } from './os-notify.js'
import {
  addCalendarDays,
  addElapsedMinutes,
  assertValidTimeZone,
  formatYmd,
  getWallParts,
  hostTimeZone,
  isWithinQuietHours,
  localYmd,
  parseHourMinute,
  parseYmd,
  resolveWallTime
} from './schedule-clock.js'

/**
 * Study Scheduler notification engine (Phase 2 P2-1a).
 *
 * Uses explicit IANA wall-clock/DST math from `schedule-clock.ts`, a single-flight
 * tick guard with `stop()` invalidation, explicit clock-jump/rollback branches,
 * Zod-validated legacy-compatible ledger storage, and dirty-flagged persistence.
 */

export const TICK_MS = 30_000
export const MISSED_WINDOW_MS = 2 * 60 * 60 * 1000
export const MAX_FORWARD_SWEEP_MS = 24 * 60 * 60 * 1000
export const FIRED_KEY = 'rtwiki.scheduler.fired.v1'
export const FIRED_MAX_AGE_MS = 8 * 24 * 60 * 60 * 1000

const FiredRecordSchema = z.object({
  key: z.string(),
  at: z.number().finite()
})

const FiredEnvelopeSchema = z.object({
  version: z.literal(1),
  lastWall: z.number().finite().optional(),
  fired: z.array(z.unknown())
})

interface NotificationMoment {
  key: string
  title: string
  body: string
  whenMs: number
  sourceId: string
  linkedPageId: string | null
}

interface FiredRecord {
  key: string
  at: number
}

interface FiredEnvelope {
  version: 1
  lastWall?: number
  fired: FiredRecord[]
}

export interface ScheduleNotifierOptions {
  /** Explicit IANA time zone (throws if invalid). Defaults to host zone. */
  timeZone?: string
  /** Injectable wall clock (epoch ms). */
  now?: () => number
  /** Injectable monotonic clock (ms). */
  perfNow?: () => number
}

function pushPeriodOffsets(
  out: NotificationMoment[],
  entry: ScheduleEntry,
  dateKey: string,
  occMs: number
): void {
  const prefs = entry.notifications
  const offsets: number[] = []
  if (prefs.start) offsets.push(0)
  if (prefs.fiveMinBefore) offsets.push(-5)
  for (const o of prefs.customOffsets ?? []) offsets.push(o)
  const body = `Starts at ${entry.startTime}`
  for (const o of offsets) {
    out.push({
      key: `${entry.id}:${dateKey}:${o}`,
      title: entry.title,
      body,
      whenMs: addElapsedMinutes(occMs, o),
      sourceId: entry.id,
      linkedPageId: entry.linkedPageId
    })
  }
}

export function computeMoments(
  entries: ScheduleEntry[],
  reminders: Reminder[],
  nowMs: number,
  timeZone: string
): NotificationMoment[] {
  assertValidTimeZone(timeZone)
  const out: NotificationMoment[] = []
  const nowParts = getWallParts(nowMs, timeZone)

  // Weekly occurrences across [yesterday .. +7 days] in the target IANA zone.
  for (let delta = -1; delta < 8; delta++) {
    const cal = addCalendarDays(nowParts.year, nowParts.month, nowParts.day, delta)
    const dateKey = formatYmd(cal.year, cal.month, cal.day)
    for (const e of entries) {
      if (!e.enabled || !e.notifications.enabled) continue
      if (e.recurrenceKind !== 'weekly') continue
      if (!e.weekdays?.includes(cal.weekday)) continue
      const hm = parseHourMinute(e.startTime)
      if (!hm) continue
      const resolved = resolveWallTime(cal.year, cal.month, cal.day, hm.hour, hm.minute, timeZone)
      if (!resolved) continue
      pushPeriodOffsets(out, e, dateKey, resolved.instantMs)
    }
  }

  for (const e of entries) {
    if (!e.enabled || !e.notifications.enabled) continue
    if (e.recurrenceKind !== 'oneoff' || !e.date) continue
    const ymd = parseYmd(e.date)
    const hm = parseHourMinute(e.startTime)
    if (!ymd || !hm) continue
    const resolved = resolveWallTime(ymd.year, ymd.month, ymd.day, hm.hour, hm.minute, timeZone)
    if (!resolved) continue
    pushPeriodOffsets(out, e, e.date, resolved.instantMs)
  }

  for (const r of reminders) {
    if (!r.enabled || !r.notifications.enabled) continue
    const dueMs = Date.parse(r.dueDatetime)
    if (!Number.isFinite(dueMs)) continue
    const dateKey = localYmd(dueMs, timeZone)
    for (const o of r.notifications.customOffsets ?? []) {
      out.push({
        key: `${r.id}:${dateKey}:${o}`,
        title: r.title,
        body: r.message ?? '',
        whenMs: addElapsedMinutes(dueMs, o),
        sourceId: r.id,
        linkedPageId: r.linkedPageId
      })
    }
  }

  return out
}

export class ScheduleNotifier {
  private prefs: SchedulerPreferences = defaultSchedulerPreferences()
  private timer: ReturnType<typeof setInterval> | null = null
  private fired = new Map<string, number>()
  private dirty = false
  private started = false
  private inFlight = false
  private pendingRefresh = false
  private runGen = 0
  private lastWall: number | null = null
  private lastMono: number | null = null
  private readonly timeZone: string
  private readonly nowFn: () => number
  private readonly perfNowFn: () => number

  constructor(options: ScheduleNotifierOptions = {}) {
    const tz = options.timeZone !== undefined ? options.timeZone : hostTimeZone()
    this.timeZone = assertValidTimeZone(tz)
    this.nowFn = options.now ?? (() => Date.now())
    this.perfNowFn =
      options.perfNow ??
      (() => (typeof performance !== 'undefined' ? performance.now() : Date.now()))
  }

  applyPreferences(prefs: SchedulerPreferences): void {
    this.prefs = prefs
  }

  start(): void {
    if (this.started) return
    this.started = true
    this.lastWall = this.nowFn()
    this.lastMono = this.perfNowFn()
    this.loadFired()
    this.scheduleRun()
    this.timer = setInterval(() => this.scheduleRun(), TICK_MS)
  }

  stop(): void {
    if (this.timer) {
      clearInterval(this.timer)
      this.timer = null
    }
    this.started = false
    this.pendingRefresh = false
    this.runGen += 1
  }

  refresh(): void {
    if (!this.started) return
    this.scheduleRun()
  }

  fireTest(): void {
    void this.emit('Test notification', 'Scheduler notifications are working.', null, this.runGen)
  }

  private scheduleRun(): void {
    if (this.inFlight) {
      this.pendingRefresh = true
      return
    }
    this.inFlight = true
    const gen = this.runGen
    void this.run(gen).finally(() => {
      this.inFlight = false
      if (this.started && this.pendingRefresh && gen === this.runGen) {
        this.pendingRefresh = false
        this.scheduleRun()
      } else {
        this.pendingRefresh = false
      }
    })
  }

  private computeSweepWindowMs(nowWall: number, nowMono: number): number {
    const prevWall = this.lastWall
    const prevMono = this.lastMono
    this.lastWall = nowWall
    this.lastMono = nowMono
    if (prevWall === null || prevMono === null) return MISSED_WINDOW_MS

    const wallDelta = nowWall - prevWall
    const monoDelta = nowMono - prevMono

    // Branch 1: Clock rollback — keep standard window, never widen negatively or clear ledger.
    if (wallDelta < 0) return MISSED_WINDOW_MS

    // Branch 2: Forward jump / sleep — widen sweep up to 24 h.
    if (wallDelta > 3 * TICK_MS || wallDelta - monoDelta > 3 * TICK_MS) {
      return Math.min(Math.max(MISSED_WINDOW_MS, wallDelta), MAX_FORWARD_SWEEP_MS)
    }

    // Branch 3: Normal elapsed time.
    return MISSED_WINDOW_MS
  }

  private async run(gen: number): Promise<void> {
    const nowWall = this.nowFn()
    const nowMono = this.perfNowFn()
    const sweepWindowMs = this.computeSweepWindowMs(nowWall, nowMono)

    let entries: ScheduleEntry[] = []
    let reminders: Reminder[] = []
    try {
      const [e, r] = await Promise.all([listEntries(), listReminders()])
      entries = e
      reminders = r
    } catch {
      return
    }
    if (!this.started || gen !== this.runGen) return

    const moments = computeMoments(entries, reminders, nowWall, this.timeZone)
    const quiet = isWithinQuietHours(nowWall, this.prefs.quietStart, this.prefs.quietEnd, this.timeZone)
    const failedOsThisTick = new Set<string>()

    for (const m of moments) {
      if (!this.started || gen !== this.runGen) return
      if (m.whenMs > nowWall) continue
      if (m.whenMs < nowWall - sweepWindowMs) continue
      if (this.fired.has(m.key)) continue
      if (quiet) continue
      if (!this.prefs.inAppEnabled && !this.prefs.browserEnabled) continue
      if (failedOsThisTick.has(m.key)) continue

      const accepted = await this.emit(m.title, m.body, m.linkedPageId, gen)
      if (!this.started || gen !== this.runGen) return

      if (accepted) {
        this.fired.set(m.key, this.nowFn())
        this.dirty = true
      } else {
        failedOsThisTick.add(m.key)
      }
    }

    this.persistFired(nowWall)
  }

  private async emit(
    title: string,
    body: string,
    _linkedPageId: string | null,
    gen: number
  ): Promise<boolean> {
    if (!this.started && title !== 'Test notification') return false
    if (gen !== this.runGen) return false

    const inApp = this.prefs.inAppEnabled
    const os = this.prefs.browserEnabled
    if (!inApp && !os) return false

    if (inApp) {
      notifications.show({
        title,
        message: body || undefined,
        autoClose: 8000
      })
      if (os && gen === this.runGen) {
        void showOsNotification(title, body || undefined).catch(() => false)
      }
      return true
    }

    // OS-only: record occurrence only when the request is accepted.
    try {
      return await showOsNotification(title, body || undefined)
    } catch {
      return false
    }
  }

  private loadFired(): void {
    this.fired.clear()
    this.dirty = false
    try {
      if (typeof window === 'undefined' || !window.localStorage) return
      const raw = window.localStorage.getItem(FIRED_KEY)
      if (!raw) return
      const parsed: unknown = JSON.parse(raw)
      const nowWall = this.nowFn()
      const cutoff = nowWall - FIRED_MAX_AGE_MS

      let records: unknown[]
      if (Array.isArray(parsed)) {
        // Legacy bare FiredRecord[] array — preserve keys and mark dirty to upgrade envelope.
        records = parsed
        this.dirty = true
      } else {
        const env = FiredEnvelopeSchema.safeParse(parsed)
        if (!env.success) {
          this.fired.clear()
          return
        }
        records = env.data.fired
        if (env.data.lastWall !== undefined && this.lastWall !== null) {
          // Carry forward persisted lastWall only when earlier than current wall clock
          // so restart catch-up can detect sleep/downtime without widening on rollback.
          if (env.data.lastWall < this.lastWall) {
            this.lastWall = env.data.lastWall
          }
        }
      }

      for (const item of records) {
        const rec = FiredRecordSchema.safeParse(item)
        if (!rec.success) {
          this.dirty = true
          continue
        }
        if (rec.data.at >= cutoff) {
          this.fired.set(rec.data.key, rec.data.at)
        } else {
          this.dirty = true
        }
      }
    } catch {
      this.fired.clear()
    }
  }

  private persistFired(nowWall: number): void {
    try {
      if (typeof window === 'undefined' || !window.localStorage) return
      const cutoff = nowWall - FIRED_MAX_AGE_MS
      for (const [key, at] of this.fired) {
        if (at < cutoff) {
          this.fired.delete(key)
          this.dirty = true
        }
      }
      if (!this.dirty) return

      const records: FiredRecord[] = []
      for (const [key, at] of this.fired) records.push({ key, at })
      const envelope: FiredEnvelope = { version: 1, lastWall: nowWall, fired: records }
      window.localStorage.setItem(FIRED_KEY, JSON.stringify(envelope))
      this.dirty = false
    } catch {
      // Privacy modes can throw; the in-memory ledger still prevents duplicates
      // for this session.
    }
  }
}

export const scheduleNotifier = new ScheduleNotifier()
