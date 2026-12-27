import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, jest } from 'bun:test'
import type { RestoreOperationController } from '../src/web/hooks/use-restore-operation.js'
import {
  __resetRestoreOperationForTests,
  __setRestoreStartupReadyForTests,
  useRestoreOperation
} from '../src/web/hooks/use-restore-operation.js'
import { subscribe as subscribeRestoreOperation } from '../src/web/hooks/restore-operation/lifecycle.js'
import { getSnapshot as getRestoreSnapshot } from '../src/web/hooks/restore-operation/store.js'
import { fetchRestoreStatus, startRestore } from '../src/web/services/backup-api.js'
import { sharedDom } from './utils/dom-harness.js'

const STORAGE_KEY = 'rtwiki.restore.operation.v1'

function requireDefined<T>(value: T, label = 'value'): NonNullable<T> {
  if (value == null) throw new Error(`Expected ${label} to be defined`)
  return value as NonNullable<T>
}

let dom: ReturnType<typeof sharedDom>
const globals = globalThis as unknown as Record<string, unknown>
const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realSessionStorage = globals.sessionStorage
const realConsoleError = console.error

interface Fetched {
  url: string
  init?: RequestInit
}

let fetchHandler: (request: Fetched) => Promise<Response> = () =>
  Promise.reject(new Error('no fetch handler'))

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void } {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((settle) => {
    resolve = settle
  })
  return { promise, resolve }
}

function operation(
  operationId: string,
  state: 'starting' | 'running' | 'succeeded' | 'failed' | 'needs_recovery',
  overrides: Record<string, unknown> = {}
): Record<string, unknown> {
  const defaultStage =
    state === 'starting' ? 'accepted' : state === 'running' ? 'copying_candidate' : state
  return {
    operationId,
    stage: defaultStage,
    state,
    candidateFilename: 'rtwiki-backup-daily',
    preRestoreFilename: null,
    workerState: 'open',
    updatedAt: '2026-12-26T00:00:00.000Z',
    detail: null,
    ...overrides
  }
}

function statusBody(
  op: Record<string, unknown> | null,
  restoreReady = op === null,
  bootId = 'test-boot'
): Record<string, unknown> {
  return { operation: op, restoreReady, bootId }
}

let reactModule: typeof import('react') | null = null
let captured: RestoreOperationController | null = null

function Harness(): JSX.Element {
  const React = reactModule
  if (!React) throw new Error('React module not loaded')
  const controller = useRestoreOperation()
  captured = controller
  const current = controller.operation
  return React.createElement(
    'div',
    { 'data-testid': 'snapshot' },
    current === null
      ? `none|${controller.unresolved}|${controller.error ?? ''}`
      : `${current.operationId}|${current.state}|${controller.unresolved}|${controller.error ?? ''}`
  )
}

interface Mounted {
  snapshot: () => string
  controller: () => RestoreOperationController
  cleanup: () => void
}

async function actEnvironment(): Promise<{
  act: (cb: () => void | Promise<void>) => Promise<void>
}> {
  const React = reactModule
  if (!React) throw new Error('React not loaded')
  return React as unknown as { act: (cb: () => void | Promise<void>) => Promise<void> }
}

async function settle(): Promise<void> {
  const { act } = await actEnvironment()
  await act(async () => {
    for (let tick = 0; tick < 12; tick += 1) await Promise.resolve()
  })
}

async function advance(milliseconds: number): Promise<void> {
  const { act } = await actEnvironment()
  await act(async () => {
    jest.advanceTimersByTime(milliseconds)
    for (let tick = 0; tick < 12; tick += 1) await Promise.resolve()
  })
}

async function mount(options: { ready?: boolean; bootId?: string } = {}): Promise<Mounted> {
  if (options.ready) {
    __setRestoreStartupReadyForTests(options.bootId ?? 'test-boot')
  }
  reactModule = await import('react')
  const React = reactModule
  const { act } = await actEnvironment()
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  await act(async () => {
    root.render(React.createElement(Harness))
  })
  await settle()

  return {
    snapshot: () =>
      dom.window.document.querySelector('[data-testid="snapshot"]')?.textContent ?? '(missing)',
    controller: () => {
      if (!captured) throw new Error('controller not captured')
      return captured
    },
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

async function call<T>(fn: () => Promise<T>): Promise<T> {
  const { act } = await actEnvironment()
  let result: T | undefined
  await act(async () => {
    result = await fn()
  })
  await settle()
  return result as T
}

function makeFakeAdapter(): {
  timer: {
    setTimeout: (fn: () => void, ms: number) => ReturnType<typeof globalThis.setTimeout>
    clearTimeout: (id: ReturnType<typeof globalThis.setTimeout>) => void
  }
  now: () => number
  advanceBy: (ms: number) => Promise<void>
} {
  let currentTime = 1_000
  let nextId = 1
  const tasks = new Map<number, { at: number; fn: () => void }>()
  return {
    now: () => currentTime,
    timer: {
      setTimeout: (fn, ms) => {
        const id = nextId++
        tasks.set(id, { at: currentTime + Math.max(0, ms), fn })
        return id as unknown as ReturnType<typeof globalThis.setTimeout>
      },
      clearTimeout: (id) => {
        tasks.delete(id as unknown as number)
      }
    },
    advanceBy: async (ms) => {
      const target = currentTime + ms
      while (true) {
        let earliestId: number | null = null
        let earliestAt = Infinity
        for (const [id, task] of tasks.entries()) {
          if (task.at <= target && task.at < earliestAt) {
            earliestAt = task.at
            earliestId = id
          }
        }
        if (earliestId === null) break
        const task = requireDefined(tasks.get(earliestId), 'task')
        tasks.delete(earliestId)
        currentTime = task.at
        task.fn()
        await settle()
      }
      currentTime = target
      await settle()
    }
  }
}

beforeAll(() => {
  dom = sharedDom()
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
  const storageMap = new Map<string, string>()
  globals.sessionStorage = {
    get length() {
      return storageMap.size
    },
    clear: () => storageMap.clear(),
    getItem: (key: string) => storageMap.get(key) ?? null,
    key: (index: number) => Array.from(storageMap.keys())[index] ?? null,
    removeItem: (key: string) => {
      storageMap.delete(key)
    },
    setItem: (key: string, value: string) => {
      storageMap.set(key, String(value))
    }
  } satisfies Storage
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number): void => dom.window.clearTimeout(id)
  console.error = () => {}
  globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) =>
    fetchHandler({ url: String(input), init })) as typeof fetch
})

afterAll(() => {
  globalThis.fetch = realFetch
  globalThis.Event = realEvent
  globalThis.MouseEvent = realMouseEvent
  globalThis.navigator = realNavigator
  globals.sessionStorage = realSessionStorage
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  console.error = realConsoleError
})

beforeEach(() => {
  globalThis.sessionStorage?.clear()
  __resetRestoreOperationForTests()
  jest.useFakeTimers()
  fetchHandler = () => Promise.reject(new Error('no fetch handler'))
})

afterEach(() => {
  jest.useRealTimers()
  globalThis.sessionStorage?.clear()
  __resetRestoreOperationForTests()
})

describe('useRestoreOperation', () => {
  it('surfaces a polled failure and keeps it distinct from outcome-unknown', async () => {
    let startedId: string | null = null
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        startedId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse(
            { ok: true, operationId: startedId, stage: 'accepted', state: 'starting' },
            202
          )
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.resolve(
          jsonResponse(
            statusBody(operation(requireDefined(startedId, 'startedId'), 'failed'), false)
          )
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      expect(
        await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      ).toBeNull()
      await advance(500)
      const controller = mounted.controller()
      expect(controller.operation?.state).toBe('failed')
      expect(controller.unresolved).toBe(false)
      expect(controller.error).toBe('restore-failed')
      expect(mounted.snapshot()).toContain('|failed|false|restore-failed')
      expect(mounted.snapshot()).not.toContain('outcome-unknown')
    } finally {
      mounted.cleanup()
    }
  })

  it('writes outcome-unknown before POST and does not poll before 202 acceptance', async () => {
    const startAnswer = deferred<Response>()
    let polls = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') return startAnswer.promise
      if (url.startsWith('/api/backup/restore/status')) {
        if (url.includes('operationId=')) polls += 1
        return Promise.resolve(jsonResponse(statusBody(null, true)))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      const starting = mounted.controller().start('rtwiki-backup-daily', 'token')
      await settle()
      await advance(600)
      expect(polls).toBe(0)
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().unresolved).toBe(true)

      const storedBefore = JSON.parse(globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null')
      expect(storedBefore?.state).toBe('outcome-unknown')

      startAnswer.resolve(
        jsonResponse(
          { ok: true, operationId: storedBefore.operationId, stage: 'accepted', state: 'starting' },
          202
        )
      )
      await starting
      await settle()
      expect(mounted.controller().operation?.state).toBe('starting')
      await advance(500)
      expect(polls).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })

  it('drops a stale poll from an older operation', async () => {
    const oldStatus = deferred<Response>()
    const sentIds: string[] = []
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        const sent = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        sentIds.push(sent)
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sent, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return url.includes(`operationId=${sentIds[0]}`)
          ? oldStatus.promise
          : Promise.resolve(jsonResponse(statusBody(null, true)))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await advance(500)

      __resetRestoreOperationForTests()
      __setRestoreStartupReadyForTests('test-boot')
      await settle()
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))

      oldStatus.resolve(jsonResponse(statusBody(operation(sentIds[0], 'failed'), false)))
      await settle()
      expect(mounted.controller().operation?.state).toBe('starting')
      expect(mounted.controller().operation?.operationId).toBe(sentIds[1])
    } finally {
      mounted.cleanup()
    }
  })

  it('blocks start() while startup check is still checking', async () => {
    const startupAnswer = deferred<Response>()
    let posts = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore/status') return startupAnswer.promise
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        posts += 1
        return Promise.reject(new Error('POST must not run while checking'))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('checking')
      expect(await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))).toBe(
        'restore-not-ready'
      )
      expect(posts).toBe(0)

      startupAnswer.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      await settle()
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)
      expect(mounted.controller().bootId).toBe('boot-1')
    } finally {
      mounted.cleanup()
    }
  })

  it('keeps a network-failed start as outcome-unknown reconciling and refuses a second restore', async () => {
    let posts = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        posts += 1
        return Promise.reject(new Error('connection reset'))
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.reject(new Error('still unreachable'))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      expect(
        await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      ).toBeNull()
      const controller = mounted.controller()
      expect(controller.operation?.state).toBe('outcome-unknown')
      expect(controller.unresolved).toBe(true)
      expect(controller.reconciling).toBe(true)
      expect(await mounted.controller().start('rtwiki-backup-daily', 'token')).toBe(
        'restore-in-progress'
      )
      expect(posts).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })

  it('preserves confirmed active op on unreachable poll and refuses a second restore', async () => {
    let posts = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        posts += 1
        const opId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: opId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.reject(new Error('server gone'))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await advance(500)
      const controller = mounted.controller()
      expect(controller.operation?.state).toBe('starting')
      expect(controller.reconciling).toBe(true)
      expect(controller.restoreReady).toBe(false)
      expect(await mounted.controller().start('rtwiki-backup-daily', 'token')).toBe(
        'restore-not-ready'
      )
      expect(posts).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })

  it('clears sessionStorage on definite pre-acceptance refusal', async () => {
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        return Promise.resolve(
          jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, 400)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    try {
      const err = await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      expect(err).toBe('invalid-candidate')
      expect(mounted.controller().operation).toBeNull()
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('emits the definite refusal state once (no duplicate commit)', async () => {
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        return Promise.resolve(
          jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, 400)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        // Keep the follow-up read-only refresh pending so this test isolates the refusal commit.
        return new Promise<Response>(() => {})
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    const refusalSnapshots: unknown[] = []
    const unsubscribe = subscribeRestoreOperation(() => {
      const s = getRestoreSnapshot()
      if (s.error === 'invalid-candidate' && s.operation === null && s.reconciling === false) {
        refusalSnapshots.push({
          error: s.error,
          operation: s.operation,
          reconciling: s.reconciling,
          restoreReady: s.restoreReady,
          statusUnavailable: s.statusUnavailable
        })
      }
    })
    try {
      const err = await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      expect(err).toBe('invalid-candidate')
      expect(refusalSnapshots).toHaveLength(1)
      expect(mounted.controller().operation).toBeNull()
      expect(mounted.controller().error).toBe('invalid-candidate')
    } finally {
      unsubscribe()
      mounted.cleanup()
    }
  })

  it('retains operationId and reconciles on 409 duplicate-operation', async () => {
    let sentId: string | null = null
    let reconciledId: string | null = null
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse(
            { ok: false, reason: { kind: 'duplicate-operation', operationId: sentId } },
            409
          )
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        reconciledId = new URL(url, 'http://127.0.0.1').searchParams.get('operationId')
        return Promise.resolve(
          jsonResponse(statusBody(operation(requireDefined(sentId, 'sentId'), 'running'), false))
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      const err = await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      expect(err).toBe('duplicate-operation')
      expect(mounted.controller().operation?.operationId).toBe(requireDefined(sentId, 'sentId'))
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().reconciling).toBe(true)

      await advance(500)
      expect(reconciledId).toBe(sentId)
      expect(mounted.controller().operation?.state).toBe('running')
    } finally {
      mounted.cleanup()
    }
  })

  it('clears unresolved stored op on consistent fresh-boot 404', async () => {
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'old-op',
        state: 'outcome-unknown',
        stage: 'unknown',
        workerState: 'unknown',
        detail: null,
        bootId: 'boot-1'
      })
    )
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-2')))
      }
      if (url === '/api/backup/restore/status?operationId=old-op') {
        return Promise.resolve(
          jsonResponse({ error: 'not-found', restoreReady: true, bootId: 'boot-2' }, 404)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().operation).toBeNull()
      expect(mounted.controller().bootId).toBe('boot-2')
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('retains unresolved stored op on same-boot 404', async () => {
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'old-op',
        state: 'outcome-unknown',
        stage: 'unknown',
        workerState: 'unknown',
        detail: null,
        bootId: 'boot-1'
      })
    )
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      }
      if (url === '/api/backup/restore/status?operationId=old-op') {
        return Promise.resolve(
          jsonResponse({ error: 'not-found', restoreReady: true, bootId: 'boot-1' }, 404)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().operation?.operationId).toBe('old-op')
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().reconciling).toBe(true)
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).not.toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('sets statusUnavailable on confirmed op after reconcile backoff exhaustion and recovers on retry', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    let failPolls = true
    let sentId: string | null = null
    let posts = 0

    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        posts += 1
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        if (failPolls) return Promise.reject(new Error('offline'))
        return Promise.resolve(
          jsonResponse(statusBody(operation(requireDefined(sentId, 'sentId'), 'running'), false))
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await adapter.advanceBy(500)
      expect(mounted.controller().reconciling).toBe(true)
      // Backoff ladder: 500 + 1000 + 2000 + 4000 + 4000 + 4000 = 15_500ms
      await adapter.advanceBy(16_000)
      expect(mounted.controller().operation?.operationId).toBe(requireDefined(sentId, 'sentId'))
      expect(mounted.controller().operation?.state).toBe('starting')
      expect(mounted.controller().statusUnavailable).toBe(true)
      expect(mounted.controller().reconciling).toBe(false)

      failPolls = false
      await call(() => mounted.controller().retryReadOnlyStatus())
      await adapter.advanceBy(500)
      expect(mounted.controller().statusUnavailable).toBe(false)
      expect(mounted.controller().operation?.state).toBe('running')
      expect(posts).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })

  it('bounds startup HTTP retries to 5_000 ms deadline and sets blocked', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    let attempts = 0
    fetchHandler = ({ url }) => {
      if (url.startsWith('/api/backup/restore/status')) {
        attempts += 1
        return Promise.reject(new Error('down'))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      await adapter.advanceBy(5_500)
      expect(mounted.controller().startupOutcome).toBe('blocked')
      expect(mounted.controller().restoreReady).toBe(false)
      expect(attempts).toBeGreaterThanOrEqual(2)
    } finally {
      mounted.cleanup()
    }
  })

  it('persists confirmed backend op to sessionStorage inside adoptAuthoritative', async () => {
    let sentId: string | null = null
    let statusState: 'running' | 'succeeded' = 'running'
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.resolve(
          jsonResponse(
            statusBody(
              operation(requireDefined(sentId, 'sentId'), statusState),
              statusState === 'succeeded',
              'boot-1'
            )
          )
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await advance(500)
      const persistedRunning = JSON.parse(globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null')
      expect(persistedRunning?.operationId).toBe(sentId)
      expect(persistedRunning?.state).toBe('running')
      expect(persistedRunning?.bootId).toBe('boot-1')

      statusState = 'succeeded'
      await advance(500)
      const persistedSucceeded = JSON.parse(
        globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null'
      )
      expect(persistedSucceeded?.operationId).toBe(sentId)
      expect(persistedSucceeded?.state).toBe('succeeded')
      expect(persistedSucceeded?.bootId).toBe('boot-1')
    } finally {
      mounted.cleanup()
    }
  })

  it('retries startup check from blocked state when a stored operation is retained', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'retained-op',
        state: 'outcome-unknown',
        stage: 'unknown',
        workerState: 'unknown',
        detail: null,
        bootId: 'boot-1'
      })
    )
    let online = false
    fetchHandler = ({ url }) => {
      if (!online) return Promise.reject(new Error('offline'))
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-2')))
      }
      if (url === '/api/backup/restore/status?operationId=retained-op') {
        return Promise.resolve(
          jsonResponse({ error: 'not-found', restoreReady: true, bootId: 'boot-2' }, 404)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      await adapter.advanceBy(5_500)
      expect(mounted.controller().startupOutcome).toBe('blocked')
      expect(mounted.controller().operation?.operationId).toBe('retained-op')

      online = true
      await call(() => mounted.controller().retryReadOnlyStatus())
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().operation).toBeNull()
      expect(mounted.controller().bootId).toBe('boot-2')
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('degrades gracefully when sessionStorage throws on read, write, and remove', async () => {
    const originalStorage = globals.sessionStorage
    globals.sessionStorage = {
      get length() {
        return 0
      },
      clear: () => {
        throw new Error('storage disabled')
      },
      getItem: () => {
        throw new Error('storage disabled')
      },
      key: () => null,
      removeItem: () => {
        throw new Error('storage disabled')
      },
      setItem: () => {
        throw new Error('storage disabled')
      }
    } satisfies Storage

    let sentId: string | null = null
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(
        await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      ).toBeNull()
      expect(mounted.controller().operation?.operationId).toBe(requireDefined(sentId, 'sentId'))
      expect(mounted.controller().operation?.state).toBe('starting')
    } finally {
      mounted.cleanup()
      globals.sessionStorage = originalStorage
    }
  })

  it('preserves confirmed active op while reconciling when active poll receives unknown (F3)', async () => {
    let sentId: string | null = null
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.resolve(
          jsonResponse({ error: 'not-found', restoreReady: false, bootId: 'boot-2' }, 404)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await advance(500)
      expect(mounted.controller().operation?.operationId).toBe(requireDefined(sentId, 'sentId'))
      expect(mounted.controller().operation?.state).toBe('starting')
      expect(mounted.controller().reconciling).toBe(true)
      const persisted = JSON.parse(globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null')
      expect(persisted?.operationId).toBe(sentId)
      expect(persisted?.state).toBe('starting')
    } finally {
      mounted.cleanup()
    }
  })

  it('persists no-ID startup found operation to sessionStorage (F2)', async () => {
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(
          jsonResponse(statusBody(operation('startup-op', 'running'), false, 'boot-9'))
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().operation?.operationId).toBe('startup-op')
      expect(mounted.controller().operation?.state).toBe('running')
      const persisted = JSON.parse(globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null')
      expect(persisted?.operationId).toBe('startup-op')
      expect(persisted?.state).toBe('running')
      expect(persisted?.bootId).toBe('boot-9')
    } finally {
      mounted.cleanup()
    }
  })

  it('holds restoreReady false on definite POST refusal until refresh completes (F5)', async () => {
    const refreshAnswer = deferred<Response>()
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        return Promise.resolve(
          jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, 400)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return refreshAnswer.promise
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    try {
      const err = await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      expect(err).toBe('invalid-candidate')
      expect(mounted.controller().restoreReady).toBe(false)

      refreshAnswer.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      await settle()
      expect(mounted.controller().restoreReady).toBe(true)
    } finally {
      mounted.cleanup()
    }
  })

  it('rejects and clears stored operation with inconsistent stage/state (F10)', async () => {
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'corrupt-op',
        state: 'running',
        stage: 'accepted',
        workerState: 'open',
        detail: null,
        bootId: 'boot-1'
      })
    )
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().operation).toBeNull()
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })
})

describe('startRestore', () => {
  it('treats a malformed 202 as an unknown outcome carrying the sent id, never a hard failure', async () => {
    fetchHandler = () => Promise.resolve(new Response('not json', { status: 202 }))
    const result = await startRestore('rtwiki-backup-daily', 'token', 'sent-operation-id')
    expect(result.ok).toBe(false)
    if (result.ok === false && 'outcomeUnknown' in result && result.outcomeUnknown) {
      expect(result.operationId).toBe('sent-operation-id')
      expect(result.reason.kind).toBe('ambiguous-202')
    } else {
      throw new Error(`expected outcomeUnknown: ${JSON.stringify(result)}`)
    }
  })
})

describe('startRestore response validation', () => {
  const sentId = 'sent-operation-id'
  const ambiguous: { name: string; body: string }[] = [
    { name: 'unreadable body', body: 'not json' },
    {
      name: 'contradictory refusal with a wrong id and a terminal state',
      body: JSON.stringify({ ok: false, operationId: 'wrong-id', state: 'failed' })
    },
    {
      name: 'mismatched id',
      body: JSON.stringify({ ok: true, operationId: 'wrong-id', state: 'starting' })
    },
    {
      name: 'terminal state in a 202',
      body: JSON.stringify({ ok: true, operationId: sentId, state: 'failed' })
    },
    {
      name: 'invented state',
      body: JSON.stringify({ ok: true, operationId: sentId, state: 'banana' })
    },
    {
      name: 'missing state is an ambiguous acceptance',
      body: JSON.stringify({ ok: true, operationId: sentId })
    },
    {
      name: 'valid running but not accepted/starting is ambiguous for 202',
      body: JSON.stringify({
        ok: true,
        operationId: sentId,
        stage: 'copying_candidate',
        state: 'running'
      })
    }
  ]
  for (const testCase of ambiguous) {
    it(testCase.name, async () => {
      fetchHandler = () => Promise.resolve(new Response(testCase.body, { status: 202 }))
      const result = await startRestore('rtwiki-backup-daily', 'token', sentId)
      if (result.ok !== false || !('outcomeUnknown' in result) || !result.outcomeUnknown) {
        throw new Error(`a 202 must never be a hard refusal: ${JSON.stringify(result)}`)
      }
      expect(result.operationId).toBe(sentId)
    })
  }

  it('valid starting', async () => {
    fetchHandler = () =>
      Promise.resolve(
        new Response(
          JSON.stringify({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }),
          { status: 202 }
        )
      )
    const result = await startRestore('rtwiki-backup-daily', 'token', sentId)
    if (result.ok !== true) throw new Error(JSON.stringify(result))
    expect(result.operationId).toBe(sentId)
    expect(result.state).toBe('starting')
    expect(result.stage).toBe('accepted')
  })
})

describe('fetchRestoreStatus response validation', () => {
  const valid = operation('operation-id', 'running')
  const cases: { name: string; body: unknown; kind: string }[] = [
    {
      name: 'missing operation field',
      body: { restoreReady: true, bootId: 'b1' },
      kind: 'invalid'
    },
    {
      name: 'non-object operation',
      body: { operation: 7, restoreReady: false, bootId: 'b1' },
      kind: 'invalid'
    },
    {
      name: 'missing operation id',
      body: statusBody({ ...valid, operationId: '' }, false, 'b1'),
      kind: 'invalid'
    },
    {
      name: 'unknown state',
      body: statusBody({ ...valid, state: 'banana' }, false, 'b1'),
      kind: 'invalid'
    },
    { name: 'null operation', body: statusBody(null, true, 'b1'), kind: 'none' },
    { name: 'valid operation', body: statusBody(valid, false, 'b1'), kind: 'found' }
  ]
  for (const testCase of cases) {
    it(testCase.name, async () => {
      fetchHandler = () => Promise.resolve(jsonResponse(testCase.body))
      const result = await fetchRestoreStatus()
      expect(result.kind).toBe(testCase.kind as never)
    })
  }
})

describe('useRestoreOperation ambiguous acceptance', () => {
  it('keeps restore disabled until a trustworthy status arrives', async () => {
    let statusState: 'running' | 'succeeded' = 'running'
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        return Promise.resolve(
          new Response(JSON.stringify({ ok: false, operationId: 'wrong-id', state: 'failed' }), {
            status: 202
          })
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        const operationId = requireDefined(
          new URL(url, 'http://127.0.0.1').searchParams.get('operationId'),
          'operationId'
        )
        return Promise.resolve(
          jsonResponse(statusBody(operation(operationId, statusState), statusState === 'succeeded'))
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true })
    try {
      expect(
        await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      ).toBeNull()
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().unresolved).toBe(true)
      expect(await mounted.controller().start('rtwiki-backup-daily', 'token')).toBe(
        'restore-in-progress'
      )
      await advance(500)
      expect(mounted.controller().operation?.state).toBe('running')
      expect(mounted.controller().unresolved).toBe(true)
      statusState = 'succeeded'
      await advance(500)
      expect(mounted.controller().operation?.state).toBe('succeeded')
      expect(mounted.controller().unresolved).toBe(false)
    } finally {
      mounted.cleanup()
    }
  })

  it('preserves definite-refusal error after read-only refresh restores readiness (F5)', async () => {
    const refreshAnswer = deferred<Response>()
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        return Promise.resolve(
          jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, 400)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return refreshAnswer.promise
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    try {
      const err = await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      expect(err).toBe('invalid-candidate')
      expect(mounted.controller().restoreReady).toBe(false)
      expect(mounted.controller().error).toBe('invalid-candidate')

      refreshAnswer.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      await settle()
      expect(mounted.controller().restoreReady).toBe(true)
      expect(mounted.controller().error).toBe('invalid-candidate')
    } finally {
      mounted.cleanup()
    }
  })

  it('preserves original stored bootId across unconfirmed reconciliation and recovers on manual Retry (A1 + A3)', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'op-stale',
        state: 'outcome-unknown',
        stage: 'unknown',
        workerState: 'unknown',
        detail: null,
        bootId: 'boot-original'
      })
    )

    let freshBootReady = false
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, freshBootReady, 'boot-restarted')))
      }
      if (url === '/api/backup/restore/status?operationId=op-stale') {
        return Promise.resolve(
          jsonResponse(
            { error: 'not-found', restoreReady: freshBootReady, bootId: 'boot-restarted' },
            404
          )
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      // Exhaust all 6 reconciliation backoffs while backend reports boot-restarted with restoreReady: false.
      await adapter.advanceBy(20_000)
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().reconciling).toBe(false)

      // A1: stored bootId must still be 'boot-original', not overwritten by 'boot-restarted'.
      const persisted = JSON.parse(globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null')
      expect(persisted?.bootId).toBe('boot-original')

      // A3: manual Retry runs full no-ID + by-ID resolution and clears stale op on fresh boot.
      freshBootReady = true
      await call(() => mounted.controller().retryReadOnlyStatus())
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)
      expect(mounted.controller().operation).toBeNull()
      expect(mounted.controller().bootId).toBe('boot-restarted')
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('deduplicates concurrent retryReadOnlyStatus calls at controller level (A4)', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    let online = false
    let retryFetches = 0
    const pendingFetch = deferred<Response>()
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        if (!online) return Promise.reject(new Error('offline'))
        retryFetches += 1
        return pendingFetch.promise
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      await adapter.advanceBy(5_500)
      expect(mounted.controller().startupOutcome).toBe('blocked')

      online = true
      const first = mounted.controller().retryReadOnlyStatus()
      const second = mounted.controller().retryReadOnlyStatus()
      await settle()

      // Only one retry HTTP fetch should be issued; concurrent call must be ignored.
      expect(retryFetches).toBe(1)
      pendingFetch.resolve(jsonResponse(statusBody(null, true, 'boot-2')))
      await Promise.all([first, second])
      await settle()
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)
    } finally {
      mounted.cleanup()
    }
  })

  it('handles idle backend shutdown without leaving restore disabled with no banner (A2)', async () => {
    const adapter = makeFakeAdapter()
    let stopCallback: (() => void) | null = null
    __resetRestoreOperationForTests({
      timer: adapter.timer,
      now: adapter.now,
      desktop: {
        isNative: () => true,
        listen: async (_event, cb) => {
          stopCallback = cb
          return () => {}
        },
        invoke: async <T>(cmd: string): Promise<T> => {
          if (cmd === 'get_startup_recovery_status') return null as T
          if (cmd === 'get_restore_status')
            return { kind: 'unavailable', detail: 'backend exited' } as T
          return null as T
        }
      }
    })

    let online = true
    fetchHandler = ({ url }) => {
      if (!online) return Promise.reject(new Error('offline'))
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)
      expect(stopCallback).not.toBeNull()

      // Backend stops while idle (operation === null) and IPC reports unavailable.
      online = false
      requireDefined(stopCallback as (() => void) | null, 'stopCallback')()
      await settle()

      // A2: must enter blocked state (so RestoreStatusBanner shows blocked + Retry), not ready + restoreReady:false.
      expect(mounted.controller().startupOutcome).toBe('blocked')
      expect(mounted.controller().restoreReady).toBe(false)
      expect(mounted.controller().operation).toBeNull()

      // Manual Retry recovers once backend is back.
      online = true
      await call(() => mounted.controller().retryReadOnlyStatus())
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)
    } finally {
      mounted.cleanup()
    }
  })

  it('bounds async Tauri listener registration on unmount/remount and failure (F7)', async () => {
    const firstListen = deferred<() => void>()
    let listenCalls = 0
    let unlistenCalls = 0
    __resetRestoreOperationForTests({
      desktop: {
        isNative: () => true,
        listen: () => {
          listenCalls += 1
          if (listenCalls === 1) return firstListen.promise
          if (listenCalls === 2) return Promise.reject(new Error('ipc temporarily unavailable'))
          return Promise.resolve(() => {
            unlistenCalls += 1
          })
        },
        invoke: async <T>(): Promise<T> => null as T
      }
    })
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-1')))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    // Mount and unmount before first listen() resolves.
    const first = await mount()
    first.cleanup()
    firstListen.resolve(() => {
      unlistenCalls += 1
    })
    await settle()
    expect(listenCalls).toBe(1)
    expect(unlistenCalls).toBe(1)

    // Remount when listen() rejects: must NOT retry in an infinite loop.
    const second = await mount()
    await settle()
    expect(listenCalls).toBe(2)
    second.cleanup()

    // Third mount (new epoch) registers cleanly once.
    const third = await mount()
    await settle()
    expect(listenCalls).toBe(3)
    third.cleanup()
    expect(unlistenCalls).toBe(2)
  })

  it('handles backend shutdown during startup and during an in-flight POST cleanly', async () => {
    const adapter = makeFakeAdapter()
    let stopCallback: (() => void) | null = null
    let ipcStatus: unknown = { kind: 'unavailable', detail: 'down' }
    __resetRestoreOperationForTests({
      timer: adapter.timer,
      now: adapter.now,
      desktop: {
        isNative: () => true,
        listen: async (_event, cb) => {
          stopCallback = cb
          return () => {}
        },
        invoke: async <T>(cmd: string): Promise<T> => {
          if (cmd === 'get_startup_recovery_status') return null as T
          if (cmd === 'get_restore_status') return ipcStatus as T
          return null as T
        }
      }
    })

    const startupPending = deferred<Response>()
    const postPending = deferred<Response>()
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore/status') return startupPending.promise
      if (url === '/api/backup/restore' && init?.method === 'POST') return postPending.promise
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    // 1. Backend stops during startup checking.
    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('checking')
      requireDefined(stopCallback as (() => void) | null, 'stopCallback')()
      await settle()
      expect(mounted.controller().startupOutcome).toBe('blocked')
      expect(mounted.controller().restoreReady).toBe(false)

      // Recover to ready via Retry.
      fetchHandler = ({ url, init }) => {
        if (url === '/api/backup/restore/status') {
          return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-2')))
        }
        if (url === '/api/backup/restore' && init?.method === 'POST') return postPending.promise
        return Promise.reject(new Error(`unexpected fetch: ${url}`))
      }
      await call(() => mounted.controller().retryReadOnlyStatus())
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)

      // 2. Backend stops during an in-flight POST.
      ipcStatus = { kind: 'unavailable', detail: 'stopped mid-post' }
      const startPromise = mounted.controller().start('rtwiki-backup-daily', 'token')
      await settle()
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().restoreReady).toBe(false)

      requireDefined(stopCallback as (() => void) | null, 'stopCallback')()
      await settle()
      expect(mounted.controller().reconciling).toBe(false)

      // Late POST resolution is superseded and ignored.
      postPending.resolve(jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, 400))
      expect(await startPromise).toBe('superseded')
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
    } finally {
      mounted.cleanup()
    }
  })

  it('never manufactures a bootId when stored bootId is null across startup and reconciliation (B1)', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'op-null-boot',
        state: 'starting',
        stage: 'accepted',
        workerState: 'open',
        detail: null,
        bootId: null
      })
    )

    let currentBoot = 'boot-observed-1'
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') {
        return Promise.resolve(jsonResponse(statusBody(null, true, currentBoot)))
      }
      if (url === '/api/backup/restore/status?operationId=op-null-boot') {
        return Promise.resolve(
          jsonResponse({ error: 'not-found', restoreReady: true, bootId: currentBoot }, 404)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      // Exhaust reconciliation while backend reports boot-observed-1.
      await adapter.advanceBy(20_000)
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().reconciling).toBe(false)

      // B1: stored bootId must still be null, NOT replaced with 'boot-observed-1'.
      const persistedAfterFirst = JSON.parse(
        globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null'
      )
      expect(persistedAfterFirst?.bootId).toBeNull()

      // Even if a later boot reports 'boot-observed-2', manual Retry must NOT clear the null-bootId op.
      currentBoot = 'boot-observed-2'
      await call(() => mounted.controller().retryReadOnlyStatus())
      await adapter.advanceBy(20_000)
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      const persistedAfterSecond = JSON.parse(
        globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null'
      )
      expect(persistedAfterSecond?.bootId).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('completes fresh-boot recovery via manual Retry for an exhausted confirmed active op (B2)', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    let sentId: string | null = null
    let phase: 'offline' | 'fresh-boot' = 'offline'

    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        if (phase === 'offline') return Promise.reject(new Error('offline'))
        if (url === '/api/backup/restore/status') {
          return Promise.resolve(jsonResponse(statusBody(null, true, 'boot-2')))
        }
        return Promise.resolve(
          jsonResponse({ error: 'not-found', restoreReady: true, bootId: 'boot-2' }, 404)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount({ ready: true, bootId: 'boot-1' })
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await adapter.advanceBy(500)
      await adapter.advanceBy(16_000)
      expect(mounted.controller().operation?.state).toBe('starting')
      expect(mounted.controller().statusUnavailable).toBe(true)
      expect(mounted.controller().reconciling).toBe(false)

      // Backend restarted cleanly on boot-2. Manual Retry must run no-ID + by-ID and clear.
      phase = 'fresh-boot'
      await call(() => mounted.controller().retryReadOnlyStatus())
      expect(mounted.controller().startupOutcome).toBe('ready')
      expect(mounted.controller().restoreReady).toBe(true)
      expect(mounted.controller().operation).toBeNull()
      expect(mounted.controller().bootId).toBe('boot-2')
      expect(globalThis.sessionStorage.getItem(STORAGE_KEY)).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('does not schedule active polling when startup is blocked with a rehydrated active op (B3)', async () => {
    const adapter = makeFakeAdapter()
    __resetRestoreOperationForTests({ timer: adapter.timer, now: adapter.now })
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'stale-running-op',
        state: 'running',
        stage: 'copying_candidate',
        workerState: 'open',
        detail: null,
        bootId: 'boot-1'
      })
    )

    let fetches = 0
    fetchHandler = ({ url }) => {
      if (url.startsWith('/api/backup/restore/status')) {
        fetches += 1
        return Promise.resolve(jsonResponse({ error: 'unavailable', detail: 'locked' }, 503))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('blocked')
      expect(mounted.controller().operation?.operationId).toBe('stale-running-op')
      expect(mounted.controller().operation?.state).toBe('running')
      const fetchesAfterBlocked = fetches

      // Advancing timers must NOT trigger active polling while startup is blocked.
      await adapter.advanceBy(5_000)
      expect(fetches).toBe(fetchesAfterBlocked)
      expect(mounted.controller().startupOutcome).toBe('blocked')
    } finally {
      mounted.cleanup()
    }
  })

  it('preserves stored bootId on IPC found during checking and avoids statusUnavailable on settled stop (B4 + B6)', async () => {
    const adapter = makeFakeAdapter()
    let stopCallback: (() => void) | null = null
    let ipcStatus: unknown = {
      kind: 'found',
      operation: operation('ipc-op', 'succeeded', { stage: 'succeeded' }),
      restoreReady: false
    }
    __resetRestoreOperationForTests({
      timer: adapter.timer,
      now: adapter.now,
      desktop: {
        isNative: () => true,
        listen: async (_event, cb) => {
          stopCallback = cb
          return () => {}
        },
        invoke: async (cmd) => {
          if (cmd === 'get_startup_recovery_status') return null
          if (cmd === 'get_restore_status') return ipcStatus
          return null
        }
      }
    })
    globalThis.sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        operationId: 'ipc-op',
        state: 'running',
        stage: 'copying_candidate',
        workerState: 'open',
        detail: null,
        bootId: 'boot-preserved'
      })
    )

    const startupPending = deferred<Response>()
    fetchHandler = ({ url }) => {
      if (url === '/api/backup/restore/status') return startupPending.promise
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(mounted.controller().startupOutcome).toBe('checking')
      requireDefined(stopCallback as (() => void) | null, 'stopCallback')()
      await settle()

      // B4: IPC found during checking must adopt succeeded op AND preserve stored bootId.
      expect(mounted.controller().operation?.state).toBe('succeeded')
      const persisted = JSON.parse(globalThis.sessionStorage.getItem(STORAGE_KEY) ?? 'null')
      expect(persisted?.bootId).toBe('boot-preserved')

      // B6: subsequent backend stop on settled succeeded op must not set statusUnavailable.
      ipcStatus = { kind: 'unavailable', detail: 'backend exited' }
      requireDefined(stopCallback as (() => void) | null, 'stopCallback')()
      await settle()
      expect(mounted.controller().operation?.state).toBe('succeeded')
      expect(mounted.controller().statusUnavailable).toBe(false)
      expect(mounted.controller().reconciling).toBe(false)
    } finally {
      mounted.cleanup()
    }
  })

  it('short-circuits get_restore_status without invoking IPC when the collective 5s IPC deadline is already exhausted', async () => {
    const adapter = makeFakeAdapter()
    const invoked: string[] = []
    __resetRestoreOperationForTests({
      timer: adapter.timer,
      now: adapter.now,
      desktop: {
        isNative: () => true,
        listen: async () => () => {},
        invoke: async (cmd) => {
          invoked.push(cmd)
          if (cmd === 'get_startup_recovery_status') {
            // Hang past the collective 5_000 ms IPC deadline so remaining budget hits <= 0.
            return await new Promise(() => {})
          }
          return null
        }
      }
    })
    fetchHandler = () => Promise.reject(new TypeError('network down'))

    const mounted = await mount()
    try {
      // Exhaust HTTP startup retries (5_000 ms deadline) -> triggers desktop IPC fallback.
      await adapter.advanceBy(5_000)
      await settle()
      expect(invoked).toEqual(['get_startup_recovery_status'])

      // Exhaust collective 5_000 ms IPC deadline -> must short-circuit get_restore_status.
      await adapter.advanceBy(5_000)
      await settle()
      expect(invoked).toEqual(['get_startup_recovery_status'])
      expect(mounted.controller().startupOutcome).toBe('blocked')
      expect(mounted.controller().restoreReady).toBe(false)
    } finally {
      mounted.cleanup()
    }
  })
})
