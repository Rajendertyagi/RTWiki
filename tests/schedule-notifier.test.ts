import { afterAll, afterEach, beforeAll, describe, expect, it, jest } from 'bun:test'
import { notifications } from '@mantine/notifications'
import type { ScheduleEntry } from '../src/shared/contracts/schedule.js'
import { parseTime } from '../src/web/features/workspace/scheduler-preferences.js'
import * as osNotify from '../src/web/services/os-notify.js'
import {
  addElapsedMinutes,
  isWithinQuietHours,
  resolveWallTime
} from '../src/web/services/schedule-clock.js'
import { sharedDom } from './utils/dom-harness.js'

let dom: ReturnType<typeof sharedDom>
let notifierModule: typeof import('../src/web/services/schedule-notifier.js')

const realFetch = globalThis.fetch
const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

const FIRED_KEY = 'rtwiki.scheduler.fired.v1'
const CHECKPOINT_KEY = 'rtwiki.scheduler.checkpoint.v1'
const EIGHT_DAYS_MS = 8 * 24 * 60 * 60 * 1000
const T0 = new Date(2026, 0, 15, 10, 0, 0).getTime()

const storageData = new Map<string, string>()
let firedSetItemCalls = 0
let checkpointSetItemCalls = 0
let currentEntries: ScheduleEntry[] = []
let fetchHandler: ((url: string, init?: RequestInit) => Promise<Response>) | null = null
let showSpy: ReturnType<typeof jest.spyOn>
let osNotifySpy: ReturnType<typeof jest.spyOn>

function makeEntry(overrides: Partial<ScheduleEntry> = {}): ScheduleEntry {
  return {
    id: 'entry-1',
    title: 'Study',
    recurrenceKind: 'oneoff',
    weekdays: null,
    date: '2026-01-15',
    startTime: '09:00',
    endTime: '10:00',
    linkedPageId: null,
    category: null,
    color: null,
    notes: null,
    notifications: { enabled: true, start: true, fiveMinBefore: false, customOffsets: [] },
    enabled: true,
    createdAt: new Date(T0).toISOString(),
    updatedAt: new Date(T0).toISOString(),
    ...overrides
  }
}

function storedEnvelope(): {
  version: number
  lastWall?: number
  fired: Array<{ key: string; at: number }>
} | null {
  const raw = storageData.get(FIRED_KEY)
  if (!raw) return null
  return JSON.parse(raw) as {
    version: number
    lastWall?: number
    fired: Array<{ key: string; at: number }>
  }
}

function storedCheckpoint(): { lastWall: number } | null {
  const raw = storageData.get(CHECKPOINT_KEY)
  if (!raw) return null
  return JSON.parse(raw) as { lastWall: number }
}

function storedRecords(): Array<{ key: string; at: number }> {
  return storedEnvelope()?.fired ?? []
}

async function flushTicks(): Promise<void> {
  for (let i = 0; i < 20; i++) await Promise.resolve()
}

function makeNotifier(
  options: ConstructorParameters<typeof notifierModule.ScheduleNotifier>[0] = {},
  inAppEnabled = true
): InstanceType<typeof notifierModule.ScheduleNotifier> {
  const notifier = new notifierModule.ScheduleNotifier(options)
  notifier.applyPreferences({
    inAppEnabled,
    browserEnabled: false,
    quietStart: null,
    quietEnd: null
  })
  return notifier
}

beforeAll(async () => {
  dom = sharedDom()
  globals.IS_REACT_ACT_ENVIRONMENT = true
  console.error = () => {}

  const memoryStorage = {
    getItem: (key: string): string | null => storageData.get(key) ?? null,
    setItem: (key: string, value: string): void => {
      if (key === FIRED_KEY) firedSetItemCalls += 1
      if (key === CHECKPOINT_KEY) checkpointSetItemCalls += 1
      storageData.set(key, String(value))
    },
    removeItem: (key: string): void => {
      storageData.delete(key)
    },
    clear: (): void => {
      storageData.clear()
    },
    key: (): string | null => null,
    length: 0
  }
  Object.defineProperty(dom.window, 'localStorage', {
    value: memoryStorage,
    configurable: true
  })

  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : String(input)
    if (fetchHandler) return fetchHandler(url, init)
    if (url.includes('/api/schedule/entries')) {
      return new Response(JSON.stringify({ entries: currentEntries }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' }
      })
    }
    if (url.includes('/api/schedule/reminders')) {
      return new Response(JSON.stringify({ reminders: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' }
      })
    }
    throw new Error(`unexpected fetch ${url}`)
  }) as typeof fetch

  showSpy = jest.spyOn(notifications, 'show').mockImplementation(() => '')
  osNotifySpy = jest.spyOn(osNotify, 'showOsNotification').mockImplementation(async () => false)
  notifierModule = await import('../src/web/services/schedule-notifier.js')
})

afterEach(() => {
  jest.useRealTimers()
  storageData.clear()
  firedSetItemCalls = 0
  checkpointSetItemCalls = 0
  currentEntries = [makeEntry()]
  fetchHandler = null
  showSpy.mockClear()
  osNotifySpy.mockClear()
  osNotifySpy.mockImplementation(async () => false)
})

afterAll(() => {
  showSpy.mockRestore()
  console.error = realConsoleError
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  globalThis.fetch = realFetch
})

describe('schedule-clock IANA DST & validation', () => {
  it('resolves New York spring-forward gap and fall-back overlap', () => {
    // 2026-03-08: 02:00 jumps to 03:00 EST->EDT (07:00 UTC).
    const gap = resolveWallTime(2026, 3, 8, 2, 30, 'America/New_York')
    expect(gap?.kind).toBe('gap')
    expect(gap?.instantMs).toBe(Date.UTC(2026, 2, 8, 7, 0))

    // 2026-11-01: 01:30 occurs twice (EDT = 05:30 UTC, EST = 06:30 UTC). Must pick earlier.
    const overlap = resolveWallTime(2026, 11, 1, 1, 30, 'America/New_York')
    expect(overlap?.kind).toBe('overlap')
    expect(overlap?.instantMs).toBe(Date.UTC(2026, 10, 1, 5, 30))

    // Elapsed-ms reminder offset across DST spring-forward stays strictly -30 minutes.
    const afterJump = resolveWallTime(2026, 3, 8, 3, 15, 'America/New_York')
    expect(afterJump?.kind).toBe('exact')
    if (!afterJump) throw new Error('expected afterJump to resolve')
    expect(addElapsedMinutes(afterJump.instantMs, -30)).toBe(afterJump.instantMs - 30 * 60_000)
  })

  it('resolves Berlin spring-forward gap and fall-back overlap', () => {
    // 2026-03-29: 02:00 CET jumps to 03:00 CEST (01:00 UTC).
    const gap = resolveWallTime(2026, 3, 29, 2, 30, 'Europe/Berlin')
    expect(gap?.kind).toBe('gap')
    expect(gap?.instantMs).toBe(Date.UTC(2026, 2, 29, 1, 0))

    // 2026-10-25: 02:30 occurs twice (CEST = 00:30 UTC, CET = 01:30 UTC).
    const overlap = resolveWallTime(2026, 10, 25, 2, 30, 'Europe/Berlin')
    expect(overlap?.kind).toBe('overlap')
    expect(overlap?.instantMs).toBe(Date.UTC(2026, 9, 25, 0, 30))
  })

  it('handles non-hour (Lord Howe), quarter-hour (Kathmandu), and skipped date (Apia)', () => {
    // Lord Howe 2026-10-04: 02:00 +10:30 -> 02:30 +11:00 (15:30 UTC).
    const lhGap = resolveWallTime(2026, 10, 4, 2, 15, 'Australia/Lord_Howe')
    expect(lhGap?.kind).toBe('gap')
    expect(lhGap?.instantMs).toBe(Date.UTC(2026, 9, 3, 15, 30))

    // Lord Howe 2026-04-05: 01:45 occurs twice (+11:00 = 14:45 UTC, +10:30 = 15:15 UTC).
    const lhOverlap = resolveWallTime(2026, 4, 5, 1, 45, 'Australia/Lord_Howe')
    expect(lhOverlap?.kind).toBe('overlap')
    expect(lhOverlap?.instantMs).toBe(Date.UTC(2026, 3, 4, 14, 45))

    // Kathmandu +05:45 (quarter-hour offset).
    const ktm = resolveWallTime(2026, 5, 10, 12, 0, 'Asia/Kathmandu')
    expect(ktm?.kind).toBe('exact')
    expect(ktm?.instantMs).toBe(Date.UTC(2026, 4, 10, 6, 15))

    // Apia skipped entire date 2011-12-30 (jumped straight to 2011-12-31 00:00 +14 = 2011-12-30 10:00 UTC).
    const apia = resolveWallTime(2011, 12, 30, 12, 0, 'Pacific/Apia')
    expect(apia?.kind).toBe('gap')
    expect(apia?.instantMs).toBe(Date.UTC(2011, 11, 30, 10, 0))
  })

  it('rejects invalid IANA zones visibly instead of falling back to host zone', () => {
    expect(() => resolveWallTime(2026, 1, 15, 9, 0, 'Mars/Olympus_Mons')).toThrow(RangeError)
    expect(() => new notifierModule.ScheduleNotifier({ timeZone: 'Not/A_Zone' })).toThrow(
      RangeError
    )
  })

  it('evaluates midnight-crossing quiet hours in the explicit IANA zone', () => {
    // 2026-01-15 03:30 UTC == 2026-01-14 22:30 EST (inside 22:00..07:00).
    expect(
      isWithinQuietHours(Date.UTC(2026, 0, 15, 3, 30), '22:00', '07:00', 'America/New_York')
    ).toBe(true)
    // 2026-01-15 12:30 UTC == 2026-01-15 07:30 EST (outside 22:00..07:00).
    expect(
      isWithinQuietHours(Date.UTC(2026, 0, 15, 12, 30), '22:00', '07:00', 'America/New_York')
    ).toBe(false)
  })

  it('tightens parseTime to reject out-of-range HH:mm values', () => {
    expect(parseTime('00:00')).toBe('00:00')
    expect(parseTime('23:59')).toBe('23:59')
    expect(parseTime('24:00')).toBeNull()
    expect(parseTime('25:10')).toBeNull()
    expect(parseTime('12:60')).toBeNull()
    expect(parseTime('-1:00')).toBeNull()
    expect(parseTime('9:00')).toBeNull()
  })
})

describe('ScheduleNotifier fired ledger & resilience', () => {
  it('repeated ticks do not refresh a fired key timestamp and skip redundant localStorage writes', async () => {
    currentEntries = [makeEntry()]
    jest.useFakeTimers()
    jest.setSystemTime(T0)

    const notifier = makeNotifier()
    notifier.start()
    await flushTicks()

    const key = 'entry-1:2026-01-15:0'
    expect(storedEnvelope()?.version).toBe(1)
    expect(storedEnvelope()?.lastWall).toBeUndefined()
    expect(storedRecords()).toEqual([{ key, at: T0 }])
    expect(storedCheckpoint()).toEqual({ lastWall: T0 })
    const writesAfterFire = firedSetItemCalls
    expect(writesAfterFire).toBe(1)
    const checkpointWritesAfterStart = checkpointSetItemCalls
    expect(checkpointWritesAfterStart).toBe(1)

    jest.setSystemTime(T0 + 30_000)
    notifier.refresh()
    await flushTicks()
    expect(storedRecords()).toEqual([{ key, at: T0 }])
    expect(firedSetItemCalls).toBe(writesAfterFire)
    expect(checkpointSetItemCalls).toBe(checkpointWritesAfterStart)

    jest.setSystemTime(T0 + 60_000)
    notifier.refresh()
    await flushTicks()
    expect(storedRecords()).toEqual([{ key, at: T0 }])
    expect(firedSetItemCalls).toBe(writesAfterFire)
    expect(checkpointSetItemCalls).toBe(checkpointWritesAfterStart)

    notifier.stop()
    expect(storedCheckpoint()).toEqual({ lastWall: T0 + 60_000 })
  })

  it('prunes keys older than the cutoff on load and on save', async () => {
    currentEntries = [makeEntry()]
    jest.useFakeTimers()
    jest.setSystemTime(T0)
    // Legacy bare FiredRecord[] array format — keys must survive upgrade verbatim.
    storageData.set(
      FIRED_KEY,
      JSON.stringify([
        { key: 'old-key', at: T0 - EIGHT_DAYS_MS - 1 },
        { key: 'fresh-key', at: T0 - 24 * 60 * 60 * 1000 },
        { key: 123, at: 'bad' }
      ])
    )

    const notifier = makeNotifier()
    notifier.start()
    await flushTicks()

    expect(storedRecords()).toEqual([
      { key: 'fresh-key', at: T0 - 24 * 60 * 60 * 1000 },
      { key: 'entry-1:2026-01-15:0', at: T0 }
    ])

    jest.setSystemTime(T0 + 9 * 24 * 60 * 60 * 1000)
    notifier.refresh()
    await flushTicks()
    expect(storedRecords()).toEqual([])

    notifier.stop()
  })

  it('handles corrupt JSON without breaking the scheduler tick', async () => {
    currentEntries = [makeEntry()]
    jest.useFakeTimers()
    jest.setSystemTime(T0)
    storageData.set(FIRED_KEY, '{not-valid-json')

    const notifier = makeNotifier()
    notifier.start()
    await flushTicks()

    expect(showSpy).toHaveBeenCalledTimes(1)
    expect(storedRecords()).toEqual([{ key: 'entry-1:2026-01-15:0', at: T0 }])
    notifier.stop()
  })

  it('does not emit or record when both notification channels are disabled', async () => {
    currentEntries = [makeEntry()]
    jest.useFakeTimers()
    jest.setSystemTime(T0)

    const notifier = makeNotifier({}, false)
    notifier.start()
    await flushTicks()

    expect(showSpy).toHaveBeenCalledTimes(0)
    expect(storedRecords()).toEqual([])
    notifier.stop()
  })

  it('enforces single-flight guard and stop() invalidation on overlapping refreshes', async () => {
    let entriesFetchCount = 0
    let resolveFirst!: (res: Response) => void
    fetchHandler = (url) => {
      if (url.includes('/api/schedule/entries')) {
        entriesFetchCount += 1
        if (entriesFetchCount === 1) {
          return new Promise<Response>((resolve) => {
            resolveFirst = resolve
          })
        }
        return Promise.resolve(
          new Response(JSON.stringify({ entries: [makeEntry()] }), {
            status: 200,
            headers: { 'Content-Type': 'application/json' }
          })
        )
      }
      return Promise.resolve(
        new Response(JSON.stringify({ reminders: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' }
        })
      )
    }

    jest.useFakeTimers()
    jest.setSystemTime(T0)
    const notifier = makeNotifier()
    notifier.start()
    notifier.refresh()
    notifier.refresh()
    expect(entriesFetchCount).toBe(1)

    // Stopping before the in-flight fetch finishes must prevent emission & persistence.
    notifier.stop()
    resolveFirst(
      new Response(JSON.stringify({ entries: [makeEntry()] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' }
      })
    )
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(0)
    expect(storedRecords()).toEqual([])
  })

  it('widens missed sweep on +6 h forward jump and keeps standard window without re-firing on -6 h rollback', async () => {
    let wall = Date.UTC(2026, 0, 15, 10, 0)
    let mono = 1_000
    currentEntries = [
      makeEntry({
        id: 'entry-sleep',
        date: '2026-01-15',
        startTime: '11:00'
      })
    ]

    const notifier = makeNotifier({
      timeZone: 'UTC',
      now: () => wall,
      perfNow: () => mono
    })
    jest.useFakeTimers()
    notifier.start()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(0)

    // +6 h forward jump / sleep: 11:00 UTC is 5 h in the past, caught by widened sweep.
    wall += 6 * 3_600_000
    mono += 1_000
    notifier.refresh()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(1)
    expect(storedRecords()).toEqual([{ key: 'entry-sleep:2026-01-15:0', at: wall }])

    // -6 h rollback: large negative wallDelta - monoDelta must NOT widen, clear ledger, or re-fire.
    const savedAt = wall
    wall -= 6 * 3_600_000
    mono += 1_000
    notifier.refresh()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(1)
    expect(storedRecords()).toEqual([{ key: 'entry-sleep:2026-01-15:0', at: savedAt }])

    notifier.stop()
  })

  it('bounds stalled OS permission/notification requests so future ticks are never blocked', async () => {
    currentEntries = [makeEntry({ id: 'entry-os', date: '2026-01-15', startTime: '09:00' })]
    // First attempt stalls forever; second attempt resolves true.
    let callCount = 0
    osNotifySpy.mockImplementation(async () => {
      callCount += 1
      if (callCount === 1) return new Promise<boolean>(() => {})
      return true
    })

    const notifier = new notifierModule.ScheduleNotifier({
      timeZone: 'UTC',
      now: () => Date.UTC(2026, 0, 15, 9, 30),
      perfNow: () => 1_000,
      osNotifyTimeoutMs: 25
    })
    notifier.applyPreferences({
      inAppEnabled: false,
      browserEnabled: true,
      quietStart: null,
      quietEnd: null
    })

    notifier.start()
    await new Promise((r) => setTimeout(r, 60))
    await flushTicks()
    expect(callCount).toBe(1)
    expect(storedRecords()).toEqual([])

    // Scheduler must not be stuck: next refresh runs and records the accepted occurrence.
    notifier.refresh()
    await flushTicks()
    expect(callCount).toBe(2)
    expect(storedRecords()).toHaveLength(1)
    notifier.stop()
  })

  it('preserves widened sleep-recovery window when a network fetch fails during wake', async () => {
    let wall = Date.UTC(2026, 0, 15, 10, 0)
    let mono = 1_000
    let failNext = false
    currentEntries = [makeEntry({ id: 'entry-wake', date: '2026-01-15', startTime: '11:00' })]

    fetchHandler = (url) => {
      if (failNext) return Promise.reject(new Error('network offline'))
      if (url.includes('/api/schedule/entries')) {
        return Promise.resolve(
          new Response(JSON.stringify({ entries: currentEntries }), {
            status: 200,
            headers: { 'Content-Type': 'application/json' }
          })
        )
      }
      return Promise.resolve(
        new Response(JSON.stringify({ reminders: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' }
        })
      )
    }

    const notifier = makeNotifier({
      timeZone: 'UTC',
      now: () => wall,
      perfNow: () => mono
    })
    jest.useFakeTimers()
    notifier.start()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(0)

    // Wake after +6 h sleep while network is still down.
    wall += 6 * 3_600_000
    mono += 1_000
    failNext = true
    notifier.refresh()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(0)

    // Network recovers 30 s later: checkpoint must not have advanced, so 11:00 UTC still fires.
    wall += 30_000
    mono += 30_000
    failNext = false
    notifier.refresh()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(1)
    expect(storedRecords()).toEqual([{ key: 'entry-wake:2026-01-15:0', at: wall }])
    notifier.stop()
  })

  it('aborts active fetch on stop() and runs immediately on restart without losing the refresh', async () => {
    let fetchCount = 0
    let firstSignal: AbortSignal | undefined
    let resolveFirst!: (res: Response) => void
    fetchHandler = (url, init) => {
      if (url.includes('/api/schedule/entries')) {
        fetchCount += 1
        if (fetchCount === 1) {
          firstSignal = init?.signal ?? undefined
          return new Promise<Response>((resolve) => {
            resolveFirst = resolve
          })
        }
        return Promise.resolve(
          new Response(JSON.stringify({ entries: [makeEntry()] }), {
            status: 200,
            headers: { 'Content-Type': 'application/json' }
          })
        )
      }
      return Promise.resolve(
        new Response(JSON.stringify({ reminders: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' }
        })
      )
    }

    jest.useFakeTimers()
    jest.setSystemTime(T0)
    const notifier = makeNotifier()
    notifier.start()
    expect(fetchCount).toBe(1)

    // Stop and immediately restart while the first fetch is still in flight.
    notifier.stop()
    expect(firstSignal?.aborted).toBe(true)
    notifier.start()
    await flushTicks()

    // Restart must have triggered its own immediate fetch and fired once.
    expect(fetchCount).toBe(2)
    expect(showSpy).toHaveBeenCalledTimes(1)

    // Late resolution of the cancelled first request must be ignored.
    resolveFirst(
      new Response(JSON.stringify({ entries: [makeEntry()] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' }
      })
    )
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(1)
    notifier.stop()
  })

  it('ignores a stale persisted lastWall checkpoint on restart (no outdated reminder burst)', async () => {
    const nowWall = Date.UTC(2026, 0, 15, 18, 0)
    const staleLastWall = nowWall - 3 * 24 * 60 * 60 * 1000 // 3 days old (> 24 h cap)
    storageData.set(CHECKPOINT_KEY, JSON.stringify({ lastWall: staleLastWall }))
    // Even a 6 h stale lastWall inside FIRED_KEY must never be adopted.
    storageData.set(
      FIRED_KEY,
      JSON.stringify({ version: 1, lastWall: nowWall - 6 * 3_600_000, fired: [] })
    )
    // Entry was due 10 h ago (outside 2 h standard window, inside 24 h widened window).
    currentEntries = [makeEntry({ id: 'entry-old', date: '2026-01-15', startTime: '08:00' })]

    const notifier = makeNotifier({
      timeZone: 'UTC',
      now: () => nowWall,
      perfNow: () => 1_000
    })
    jest.useFakeTimers()
    notifier.start()
    await flushTicks()

    expect(showSpy).toHaveBeenCalledTimes(0)
    expect(firedSetItemCalls).toBe(0)
    expect(storedCheckpoint()).toEqual({ lastWall: nowWall })
    notifier.stop()
  })

  it('invalidates dispatch permission when the single OS notification deadline expires', async () => {
    let firstGuard: (() => boolean) | undefined
    osNotifySpy.mockImplementation(
      async (_title: string, _body?: string, shouldDispatch?: () => boolean) => {
        firstGuard = shouldDispatch
        return new Promise<boolean>(() => {})
      }
    )

    currentEntries = [makeEntry({ id: 'entry-deadline', date: '2026-01-15', startTime: '09:00' })]
    const notifier = new notifierModule.ScheduleNotifier({
      timeZone: 'UTC',
      now: () => Date.UTC(2026, 0, 15, 9, 30),
      perfNow: () => 1_000,
      osNotifyTimeoutMs: 25
    })
    notifier.applyPreferences({
      inAppEnabled: false,
      browserEnabled: true,
      quietStart: null,
      quietEnd: null
    })

    notifier.start()
    await flushTicks()
    expect(firstGuard?.()).toBe(true)

    // Without calling stop(), expiring the single deadline must invalidate dispatch.
    await new Promise((r) => setTimeout(r, 50))
    await flushTicks()
    expect(firstGuard?.()).toBe(false)
    expect(storedRecords()).toEqual([])
    notifier.stop()
  })

  it('persists separate clock checkpoint at bounded interval and on exit to prevent false 6 h recovery sweeps', async () => {
    let wall = Date.UTC(2026, 0, 15, 10, 0)
    let mono = 1_000
    currentEntries = []

    const first = makeNotifier({
      timeZone: 'UTC',
      now: () => wall,
      perfNow: () => mono,
      checkpointIntervalMs: 5 * 60_000
    })
    jest.useFakeTimers()
    first.start()
    await flushTicks()
    expect(firedSetItemCalls).toBe(0)
    expect(storedCheckpoint()).toEqual({ lastWall: wall })

    // Run quietly for 6 hours with zero reminders firing.
    wall += 6 * 3_600_000
    mono += 6 * 3_600_000
    first.refresh()
    await flushTicks()
    expect(firedSetItemCalls).toBe(0)
    expect(storedCheckpoint()).toEqual({ lastWall: wall })

    // Advance 2 minutes (< interval) and stop: exit flush must write latest checkpoint.
    wall += 2 * 60_000
    mono += 2 * 60_000
    first.refresh()
    await flushTicks()
    const writesBeforeStop = checkpointSetItemCalls
    first.stop()
    expect(checkpointSetItemCalls).toBe(writesBeforeStop + 1)
    expect(storedCheckpoint()).toEqual({ lastWall: wall })

    // Entry was due 4 h ago: restart 1 min later must NOT trigger a false recovery sweep.
    wall += 60_000
    currentEntries = [makeEntry({ id: 'entry-stale-6h', date: '2026-01-15', startTime: '12:00' })]
    const second = makeNotifier({
      timeZone: 'UTC',
      now: () => wall,
      perfNow: () => 5_000
    })
    second.start()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(0)
    expect(firedSetItemCalls).toBe(0)
    second.stop()
  })

  it('aborts indefinitely stalled HTTP fetches via fetchTimeoutMs and retains recovery checkpoint', async () => {
    let wall = Date.UTC(2026, 0, 15, 10, 0)
    let mono = 1_000
    let stallNext = false
    let abortedCount = 0
    currentEntries = [makeEntry({ id: 'entry-timeout', date: '2026-01-15', startTime: '11:00' })]

    fetchHandler = (url, init) => {
      if (stallNext) {
        return new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            abortedCount += 1
            reject(new DOMException('Aborted', 'AbortError'))
          })
        })
      }
      if (url.includes('/api/schedule/entries')) {
        return Promise.resolve(
          new Response(JSON.stringify({ entries: currentEntries }), {
            status: 200,
            headers: { 'Content-Type': 'application/json' }
          })
        )
      }
      return Promise.resolve(
        new Response(JSON.stringify({ reminders: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' }
        })
      )
    }

    const notifier = makeNotifier({
      timeZone: 'UTC',
      now: () => wall,
      perfNow: () => mono,
      fetchTimeoutMs: 25
    })
    notifier.start()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(0)

    // Wake after +6 h sleep while server hangs indefinitely.
    wall += 6 * 3_600_000
    mono += 1_000
    stallNext = true
    notifier.refresh()
    await new Promise((r) => setTimeout(r, 60))
    await flushTicks()
    expect(abortedCount).toBeGreaterThanOrEqual(1)
    expect(showSpy).toHaveBeenCalledTimes(0)

    // Server recovers 30 s later: checkpoint was retained, so 11:00 UTC still fires.
    wall += 30_000
    mono += 30_000
    stallNext = false
    notifier.refresh()
    await flushTicks()
    expect(showSpy).toHaveBeenCalledTimes(1)
    expect(storedRecords()).toEqual([{ key: 'entry-timeout:2026-01-15:0', at: wall }])
    notifier.stop()
  })

  it('aborts the sibling schedule HTTP request when the other request fails', async () => {
    let remindersSignal: AbortSignal | undefined
    fetchHandler = (url, init) => {
      if (url.includes('/api/schedule/entries')) {
        return Promise.reject(new Error('entries failed'))
      }
      if (url.includes('/api/schedule/reminders')) {
        remindersSignal = init?.signal ?? undefined
        return new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            reject(new DOMException('Aborted', 'AbortError'))
          })
        })
      }
      throw new Error(`unexpected fetch ${url}`)
    }

    const notifier = makeNotifier({
      timeZone: 'UTC',
      now: () => Date.UTC(2026, 0, 15, 10, 0),
      perfNow: () => 1_000,
      fetchTimeoutMs: 5_000
    })
    notifier.start()
    await flushTicks()

    expect(remindersSignal?.aborted).toBe(true)
    expect(showSpy).toHaveBeenCalledTimes(0)
    expect(storedCheckpoint()).toBeNull()
    notifier.stop()
  })

  it('flushes dirty fired ledger on stop() during mid-sweep delivery so restart does not repeat accepted notifications', async () => {
    const emittedTitles: string[] = []
    osNotifySpy.mockImplementation(async (title: string) => {
      emittedTitles.push(title)
      if (title === 'First') return true
      return new Promise<boolean>(() => {})
    })

    const nowWall = Date.UTC(2026, 0, 15, 9, 30)
    currentEntries = [
      makeEntry({ id: 'entry-first', title: 'First', date: '2026-01-15', startTime: '09:00' }),
      makeEntry({ id: 'entry-second', title: 'Second', date: '2026-01-15', startTime: '09:00' })
    ]

    const first = new notifierModule.ScheduleNotifier({
      timeZone: 'UTC',
      now: () => nowWall,
      perfNow: () => 1_000,
      osNotifyTimeoutMs: 5_000
    })
    first.applyPreferences({
      inAppEnabled: false,
      browserEnabled: true,
      quietStart: null,
      quietEnd: null
    })
    first.start()
    await flushTicks()

    expect(emittedTitles).toEqual(['First', 'Second'])
    // Sweep is still stalled on Second, so stop() must flush First without writing a sweep checkpoint.
    first.stop()
    expect(storedRecords()).toEqual([{ key: 'entry-first:2026-01-15:0', at: nowWall }])
    expect(storedCheckpoint()).toBeNull()

    // Restart: First must not repeat; only Second is attempted again.
    emittedTitles.length = 0
    osNotifySpy.mockImplementation(async (title: string) => {
      emittedTitles.push(title)
      return true
    })
    const second = new notifierModule.ScheduleNotifier({
      timeZone: 'UTC',
      now: () => nowWall + 5_000,
      perfNow: () => 6_000,
      osNotifyTimeoutMs: 5_000
    })
    second.applyPreferences({
      inAppEnabled: false,
      browserEnabled: true,
      quietStart: null,
      quietEnd: null
    })
    second.start()
    await flushTicks()

    expect(emittedTitles).toEqual(['Second'])
    second.stop()
  })

  it('passes a live generation guard to OS dispatch so stop() cancels late native emission', async () => {
    let capturedGuard: (() => boolean) | undefined
    osNotifySpy.mockImplementation(
      async (_title: string, _body?: string, shouldDispatch?: () => boolean) => {
        capturedGuard = shouldDispatch
        return new Promise<boolean>(() => {})
      }
    )

    currentEntries = [makeEntry({ id: 'entry-gen', date: '2026-01-15', startTime: '09:00' })]
    const notifier = new notifierModule.ScheduleNotifier({
      timeZone: 'UTC',
      now: () => Date.UTC(2026, 0, 15, 9, 30),
      perfNow: () => 1_000,
      osNotifyTimeoutMs: 500
    })
    notifier.applyPreferences({
      inAppEnabled: false,
      browserEnabled: true,
      quietStart: null,
      quietEnd: null
    })

    notifier.start()
    await flushTicks()
    expect(capturedGuard?.()).toBe(true)

    notifier.stop()
    expect(capturedGuard?.()).toBe(false)
    expect(storedRecords()).toEqual([])
  })
})
