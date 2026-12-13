import { afterAll, afterEach, beforeAll, describe, expect, it, jest } from 'bun:test'
import type { ScheduleEntry } from '../src/shared/contracts/schedule.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The fired-key ledger must expire.
 *
 * `persistFired` used to stamp `Date.now()` on every key on every 30s tick,
 * so each key was always younger than the 8-day cutoff `loadFired` prunes
 * by — nothing ever expired and the in-memory set and localStorage record
 * grew monotonically. The fix keeps each key's first-fire timestamp in a
 * `Map<string, number>` and prunes on load and on save.
 *
 * These tests drive the real `ScheduleNotifier` with a stubbed `fetch`
 * (its schedule API) and a fake clock: repeated ticks must not refresh a
 * key's timestamp, and keys older than the cutoff must be pruned.
 */

let dom: ReturnType<typeof sharedDom>
let notifierModule: typeof import('../src/web/services/schedule-notifier.js')

const realFetch = globalThis.fetch
const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

const FIRED_KEY = 'rtwiki.scheduler.fired.v1'
const EIGHT_DAYS_MS = 8 * 24 * 60 * 60 * 1000
// Local time on purpose: the notifier expands moments in local time.
const T0 = new Date(2026, 0, 15, 10, 0, 0).getTime()

const storageData = new Map<string, string>()

function entry(): ScheduleEntry {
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
    updatedAt: new Date(T0).toISOString()
  }
}

function storedRecords(): Array<{ key: string; at: number }> {
  const raw = storageData.get(FIRED_KEY)
  return raw ? (JSON.parse(raw) as Array<{ key: string; at: number }>) : []
}

/** Flushes the microtask queue so an awaited `run()` tick settles (fake timers own the macrotask queue). */
async function flushTicks(): Promise<void> {
  for (let i = 0; i < 20; i++) await Promise.resolve()
}

function makeNotifier(): InstanceType<typeof notifierModule.ScheduleNotifier> {
  const notifier = new notifierModule.ScheduleNotifier()
  // Both emit channels off: the ledger behaviour is what is under test.
  notifier.applyPreferences({
    inAppEnabled: false,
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

  // jsdom's localStorage throws on this origin; pin an in-memory one.
  const memoryStorage = {
    getItem: (key: string): string | null => storageData.get(key) ?? null,
    setItem: (key: string, value: string): void => {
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

  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = typeof input === 'string' ? input : String(input)
    if (url.includes('/api/schedule/entries')) {
      return new Response(JSON.stringify({ entries: [entry()] }), {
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

  notifierModule = await import('../src/web/services/schedule-notifier.js')
})

afterEach(() => {
  jest.useRealTimers()
  storageData.clear()
})

afterAll(() => {
  console.error = realConsoleError
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  globalThis.fetch = realFetch
})

describe('ScheduleNotifier fired ledger', () => {
  it('repeated ticks do not refresh a fired key timestamp', async () => {
    jest.useFakeTimers()
    jest.setSystemTime(T0)

    const notifier = makeNotifier()
    notifier.start()
    await flushTicks()

    const key = 'entry-1:2026-01-15:0'
    expect(storedRecords()).toEqual([{ key, at: T0 }])

    jest.setSystemTime(T0 + 30_000)
    notifier.refresh()
    await flushTicks()
    expect(storedRecords()).toEqual([{ key, at: T0 }])

    jest.setSystemTime(T0 + 60_000)
    notifier.refresh()
    await flushTicks()
    expect(storedRecords()).toEqual([{ key, at: T0 }])

    notifier.stop()
  })

  it('prunes keys older than the cutoff on load and on save', async () => {
    jest.useFakeTimers()
    jest.setSystemTime(T0)
    storageData.set(
      FIRED_KEY,
      JSON.stringify([
        { key: 'old-key', at: T0 - EIGHT_DAYS_MS - 1 },
        { key: 'fresh-key', at: T0 - 24 * 60 * 60 * 1000 }
      ])
    )

    const notifier = makeNotifier()
    notifier.start()
    await flushTicks()

    // The old key never entered the ledger; the fresh one kept its
    // original timestamp (and the due entry fired alongside it).
    expect(storedRecords()).toEqual([
      { key: 'fresh-key', at: T0 - 24 * 60 * 60 * 1000 },
      { key: 'entry-1:2026-01-15:0', at: T0 }
    ])

    // Nine days later both are past the cutoff and the next save prunes them.
    jest.setSystemTime(T0 + 9 * 24 * 60 * 60 * 1000)
    notifier.refresh()
    await flushTicks()
    expect(storedRecords()).toEqual([])

    notifier.stop()
  })
})
