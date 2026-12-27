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
 * tick guard with native `AbortController` cancellation and `stop()` invalidation,
 * bounded OS notification emission, explicit clock-jump/rollback branches with a
 * successful-sweep checkpoint, Zod-validated legacy-compatible ledger storage, and
 * dirty-flagged persistence.
 */

export const TICK_MS = 30_000
export const MISSED_WINDOW_MS = 2 * 60 * 60 * 1000
export const MAX_FORWARD_SWEEP_MS = 24 * 60 * 60 * 1000
export const FETCH_TIMEOUT_MS = 10_000
export const OS_NOTIFY_TIMEOUT_MS = 5_000
export const CHECKPOINT_PERSIST_INTERVAL_MS = 5 * 60 * 1000
export const FIRED_KEY = 'rtwiki.scheduler.fired.v1'
export const CHECKPOINT_KEY = 'rtwiki.scheduler.checkpoint.v1'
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

const CheckpointSchema = z.object({
  lastWall: z.number().finite()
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
  /** Injectable timeout (ms) bounding each schedule HTTP fetch via AbortController. */
  fetchTimeoutMs?: number
  /** Injectable timeout (ms) bounding each OS notification attempt. */
  osNotifyTimeoutMs?: number
  /** Injectable interval (ms) between separate clock-checkpoint writes. */
  checkpointIntervalMs?: number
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

async function boundedOsNotify(
  title: string,
  body: string | undefined,
  shouldDispatch: () => boolean,
  timeoutMs: number
): Promise<boolean> {
  // Single deadline for the entire notification attempt: once expired, dispatch
  // permission is invalidated so late permission resolutions can never emit.
  let expired = false
  const canDispatch = (): boolean => !expired && shouldDispatch()
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    return await Promise.race([
      showOsNotification(title, body, canDispatch),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => {
          expired = true
          resolve(false)
        }, timeoutMs)
      })
    ])
  } catch {
    return false
  } finally {
    if (timer !== undefined) clearTimeout(timer)
  }
}

export class ScheduleNotifier {
  private prefs: SchedulerPreferences = defaultSchedulerPreferences()
  private timer: ReturnType<typeof setInterval> | null = null
  private fired = new Map<string, number>()
  private dirty = false
  private started = false
  private inFlight = false
  private inFlightGen = -1
  private pendingRefresh = false
  private activeAbort: AbortController | null = null
  private runGen = 0
  private lastWall: number | null = null
  private lastMono: number | null = null
  private lastPersistedWall: number | null = null
  private hasSweepCheckpoint = false
  private readonly timeZone: string
  private readonly nowFn: () => number
  private readonly perfNowFn: () => number
  private readonly fetchTimeoutMs: number
  private readonly osNotifyTimeoutMs: number
  private readonly checkpointIntervalMs: number

  constructor(options: ScheduleNotifierOptions = {}) {
    const tz = options.timeZone !== undefined ? options.timeZone : hostTimeZone()
    this.timeZone = assertValidTimeZone(tz)
    this.nowFn = options.now ?? (() => Date.now())
    this.perfNowFn =
      options.perfNow ??
      (() => (typeof performance !== 'undefined' ? performance.now() : Date.now()))
    this.fetchTimeoutMs = options.fetchTimeoutMs ?? FETCH_TIMEOUT_MS
    this.osNotifyTimeoutMs = options.osNotifyTimeoutMs ?? OS_NOTIFY_TIMEOUT_MS
    this.checkpointIntervalMs = options.checkpointIntervalMs ?? CHECKPOINT_PERSIST_INTERVAL_MS
  }

  applyPreferences(prefs: SchedulerPreferences): void {
    this.prefs = prefs
  }

  start(): void {
    if (this.started) return
    this.started = true
    this.hasSweepCheckpoint = false
    this.lastPersistedWall = null
    this.lastWall = this.nowFn()
    this.lastMono = this.perfNowFn()
    this.loadFired()
    this.loadCheckpoint()
    this.scheduleRun()
    this.timer = setInterval(() => this.scheduleRun(), TICK_MS)
  }

  stop(): void {
    this.flushCheckpoint()
    this.flushFired()
    if (this.timer) {
      clearInterval(this.timer)
      this.timer = null
    }
    this.started = false
    this.pendingRefresh = false
    this.runGen += 1
    this.activeAbort?.abort()
    this.activeAbort = null
  }

  /** Flushes the latest successful clock checkpoint (e.g. on pagehide/exit). */
  flushCheckpoint(): void {
    if (this.hasSweepCheckpoint && this.lastWall !== null) {
      this.persistCheckpoint(this.lastWall, true)
    }
  }

  /** Flushes any dirty fired-ledger entries independently of sweep checkpoints. */
  flushFired(): void {
    this.persistFired(this.nowFn())
  }

  refresh(): void {
    if (!this.started) return
    this.scheduleRun()
  }

  fireTest(): void {
    void this.emit(
      'Test notification',
      'Scheduler notifications are working.',
      null,
      this.runGen,
      true
    )
  }

  private scheduleRun(): void {
    // Only coalesce against an active run of the *current* generation.
    // If stop()+start() happened while an old request was unwinding, start the
    // new generation's sweep immediately so the restart never loses its refresh.
    if (this.inFlight && this.inFlightGen === this.runGen) {
      this.pendingRefresh = true
      return
    }
    const gen = this.runGen
    const controller = new AbortController()
    this.activeAbort = controller
    this.inFlight = true
    this.inFlightGen = gen
    void this.run(gen, controller).finally(() => {
      if (this.inFlightGen !== gen) return
      this.inFlight = false
      if (this.activeAbort === controller) {
        this.activeAbort = null
      }
      if (this.started && this.pendingRefresh && gen === this.runGen) {
        this.pendingRefresh = false
        this.scheduleRun()
      } else {
        this.pendingRefresh = false
      }
    })
  }

  /**
   * Computes the sweep window purely from the last *successful* checkpoint.
   * Does not advance `lastWall`/`lastMono` until the sweep succeeds so a failed
   * network fetch during sleep recovery never loses the widened window.
   */
  private computeSweepWindowMs(nowWall: number, nowMono: number): number {
    const prevWall = this.lastWall
    const prevMono = this.lastMono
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

  private async run(gen: number, controller: AbortController): Promise<void> {
    const { signal } = controller
    const nowWall = this.nowFn()
    const nowMono = this.perfNowFn()
    const sweepWindowMs = this.computeSweepWindowMs(nowWall, nowMono)

    let entries: ScheduleEntry[] = []
    let reminders: Reminder[] = []
    const fetchTimer = setTimeout(() => controller.abort(), this.fetchTimeoutMs)
    try {
      const [e, r] = await Promise.all([listEntries(signal), listReminders(signal)])
      entries = e
      reminders = r
    } catch {
      controller.abort()
      return
    } finally {
      clearTimeout(fetchTimer)
    }
    if (signal.aborted || !this.started || gen !== this.runGen) return

    const moments = computeMoments(entries, reminders, nowWall, this.timeZone)
    const quiet = isWithinQuietHours(
      nowWall,
      this.prefs.quietStart,
      this.prefs.quietEnd,
      this.timeZone
    )
    const failedOsThisTick = new Set<string>()

    for (const m of moments) {
      if (signal.aborted || !this.started || gen !== this.runGen) return
      if (m.whenMs > nowWall) continue
      if (m.whenMs < nowWall - sweepWindowMs) continue
      if (this.fired.has(m.key)) continue
      if (quiet) continue
      if (!this.prefs.inAppEnabled && !this.prefs.browserEnabled) continue
      if (failedOsThisTick.has(m.key)) continue

      const accepted = await this.emit(m.title, m.body, m.linkedPageId, gen, false)
      if (signal.aborted || !this.started || gen !== this.runGen) return

      if (accepted) {
        this.fired.set(m.key, this.nowFn())
        this.dirty = true
      } else {
        failedOsThisTick.add(m.key)
      }
    }

    // Commit the successful-sweep checkpoint only after the full sweep succeeds.
    this.lastWall = nowWall
    this.lastMono = nowMono
    this.hasSweepCheckpoint = true
    this.persistFired(nowWall)
    this.persistCheckpoint(nowWall)
  }

  private async emit(
    title: string,
    body: string,
    _linkedPageId: string | null,
    gen: number,
    isTest: boolean
  ): Promise<boolean> {
    const shouldDispatch = isTest ? () => true : () => this.started && gen === this.runGen
    if (!shouldDispatch()) return false

    const inApp = this.prefs.inAppEnabled
    const os = this.prefs.browserEnabled
    if (!inApp && !os) return false

    if (inApp) {
      notifications.show({
        title,
        message: body || undefined,
        autoClose: 8000
      })
      if (os && shouldDispatch()) {
        void boundedOsNotify(title, body || undefined, shouldDispatch, this.osNotifyTimeoutMs)
      }
      return true
    }

    // OS-only: bounded wait, record occurrence only when accepted.
    return boundedOsNotify(title, body || undefined, shouldDispatch, this.osNotifyTimeoutMs)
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

  private loadCheckpoint(): void {
    try {
      if (typeof window === 'undefined' || !window.localStorage) return
      const raw = window.localStorage.getItem(CHECKPOINT_KEY)
      if (!raw || this.lastWall === null) return
      const parsed: unknown = JSON.parse(raw)
      const cp = CheckpointSchema.safeParse(parsed)
      if (!cp.success) return
      const age = this.lastWall - cp.data.lastWall
      if (age >= 0 && age <= MAX_FORWARD_SWEEP_MS) {
        this.lastWall = cp.data.lastWall
        this.lastPersistedWall = cp.data.lastWall
      }
    } catch {
      // Ignore corrupt checkpoint storage; start from current wall clock.
    }
  }

  private persistCheckpoint(nowWall: number, force = false): void {
    try {
      if (typeof window === 'undefined' || !window.localStorage) return
      if (
        !force &&
        this.lastPersistedWall !== null &&
        nowWall >= this.lastPersistedWall &&
        nowWall - this.lastPersistedWall < this.checkpointIntervalMs
      ) {
        return
      }
      window.localStorage.setItem(CHECKPOINT_KEY, JSON.stringify({ lastWall: nowWall }))
      this.lastPersistedWall = nowWall
    } catch {
      // Privacy modes can throw; in-memory checkpoint remains active.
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
      const envelope: FiredEnvelope = { version: 1, fired: records }
      window.localStorage.setItem(FIRED_KEY, JSON.stringify(envelope))
      this.dirty = false
    } catch {
      // Privacy modes can throw; the in-memory ledger still prevents duplicates
      // for this session.
    }
  }
}

export const scheduleNotifier = new ScheduleNotifier()
