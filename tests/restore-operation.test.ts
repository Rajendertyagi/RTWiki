import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, jest } from 'bun:test'
import type { RestoreOperationController } from '../src/web/hooks/use-restore-operation.js'
import {
  __resetRestoreOperationForTests,
  useRestoreOperation
} from '../src/web/hooks/use-restore-operation.js'
import {
  fetchRestoreStatus,
  type RestoreState,
  startRestore
} from '../src/web/services/backup-api.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The restore-operation hook's critical state rules (P2.1):
 *
 * - an asynchronous `failed` status surfaces `error = 'restore-failed'` and is
 *   resolved, never confused with `outcome-unknown`;
 * - no poll starts before the POST was accepted;
 * - a stale poll, or the startup check, cannot overwrite a newer operation;
 * - a network failure keeps the operation unresolved so a second restore can
 *   never start on an unknown outcome.
 *
 * Mounted like `tests/pages-controller-flush.test.ts`: a real hook in a real
 * jsdom/React root, with stubbed `fetch` and fake timers so nothing sleeps.
 */

let dom: ReturnType<typeof sharedDom>
const globals = globalThis as unknown as Record<string, unknown>
const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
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

function operation(operationId: string, state: string, stage = state): unknown {
  return {
    operationId,
    stage,
    state,
    candidateFilename: 'rtwiki-backup-daily',
    preRestoreFilename: null
  }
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

/** Flushes React work and microtasks (no timers, so fake timers are safe). */
async function settle(): Promise<void> {
  const { act } = await actEnvironment()
  await act(async () => {
    for (let tick = 0; tick < 10; tick += 1) await Promise.resolve()
  })
}

/** Moves the fake clock and flushes whatever it wakes. */
async function advance(milliseconds: number): Promise<void> {
  const { act } = await actEnvironment()
  await act(async () => {
    jest.advanceTimersByTime(milliseconds)
    for (let tick = 0; tick < 10; tick += 1) await Promise.resolve()
  })
}

async function mount(): Promise<Mounted> {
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

/** Runs an async controller call inside `act`, then flushes the result. */
async function call<T>(fn: () => Promise<T>): Promise<T> {
  const { act } = await actEnvironment()
  let result: T | undefined
  await act(async () => {
    result = await fn()
  })
  await settle()
  return result as T
}

beforeAll(() => {
  dom = sharedDom()
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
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
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  console.error = realConsoleError
})

beforeEach(() => {
  __resetRestoreOperationForTests()
  jest.useFakeTimers()
  fetchHandler = () => Promise.reject(new Error('no fetch handler'))
})

afterEach(() => {
  jest.useRealTimers()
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
        return Promise.resolve(jsonResponse({ operation: operation(startedId!, 'failed') }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(
        await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      ).toBeNull()
      // The route accepted; the failure arrives asynchronously through a poll.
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

  it('does not poll before the start POST is accepted', async () => {
    const startAnswer = deferred<Response>()
    let polls = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') return startAnswer.promise
      if (url.startsWith('/api/backup/restore/status')) {
        // Count only polls of a tracked operation (the startup check has no id).
        if (url.includes('operationId=')) polls += 1
        return Promise.resolve(jsonResponse({ operation: null }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      // A POST slower than the poll interval: no status request may run yet.
      const starting = mounted.controller().start('rtwiki-backup-daily', 'token')
      await settle()
      await advance(600)
      expect(polls).toBe(0)
      expect(mounted.controller().operation?.state).toBe('starting')
      expect(mounted.controller().unresolved).toBe(true)

      startAnswer.resolve(
        jsonResponse(
          { ok: true, operationId: 'accepted-operation', stage: 'accepted', state: 'starting' },
          202
        )
      )
      await starting
      await settle()
      // Only after the 202 does the poll start.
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
          : Promise.resolve(jsonResponse({ operation: null }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      // The first poll of the old operation is now in flight.
      await advance(500)

      // A fresh store (the reconcile a restart performs) adopts a newer one.
      __resetRestoreOperationForTests()
      await settle()
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))

      // The old poll answers: it must be dropped, not overwrite the newer one.
      oldStatus.resolve(jsonResponse({ operation: operation(sentIds[0], 'failed') }))
      await settle()
      expect(mounted.controller().operation?.state).toBe('starting')
      expect(mounted.controller().operation?.operationId).toBe(sentIds[1])
    } finally {
      mounted.cleanup()
    }
  })

  it('does not let the startup check overwrite a manually started operation', async () => {
    const startupAnswer = deferred<Response>()
    let sentId: string | null = null
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore/status') return startupAnswer.promise
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        sentId = (JSON.parse(String(init.body)) as { operationId: string }).operationId
        return Promise.resolve(
          jsonResponse({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }, 202)
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      // The mount's startup check is still in flight when the user starts one.
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      startupAnswer.resolve(jsonResponse({ operation: operation('older-operation', 'failed') }))
      await settle()

      expect(sentId).not.toBeNull()
      expect(mounted.controller().operation?.operationId).toBe(sentId!)
      expect(mounted.controller().operation?.state).toBe('starting')
    } finally {
      mounted.cleanup()
    }
  })

  it('keeps a network-failed start unresolved and refuses a second restore', async () => {
    let posts = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        posts += 1
        return Promise.reject(new Error('connection reset'))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))).toBe(
        'network'
      )
      const controller = mounted.controller()
      expect(controller.operation?.state).toBe('outcome-unknown')
      expect(controller.unresolved).toBe(true)
      // Never a second restore while the outcome is unknown.
      expect(await mounted.controller().start('rtwiki-backup-daily', 'token')).toBe(
        'restore-in-progress'
      )
      expect(posts).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })

  it('keeps an unreachable status poll unresolved and refuses a second restore', async () => {
    let posts = 0
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        posts += 1
        return Promise.resolve(
          jsonResponse(
            { ok: true, operationId: 'lost-operation', stage: 'accepted', state: 'starting' },
            202
          )
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.reject(new Error('server gone'))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      await advance(500)
      const controller = mounted.controller()
      expect(controller.operation?.state).toBe('outcome-unknown')
      expect(controller.unresolved).toBe(true)
      expect(await mounted.controller().start('rtwiki-backup-daily', 'token')).toBe(
        'restore-in-progress'
      )
      expect(posts).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })
})

describe('startRestore', () => {
  it('treats a malformed 202 as an unknown outcome carrying the sent id, never a hard failure', async () => {
    fetchHandler = () => Promise.resolve(new Response('not json', { status: 202 }))
    const result = await startRestore('rtwiki-backup-daily', 'token', 'sent-operation-id')
    expect(result).not.toBeNull()
    if (result === null || !result.ok) {
      throw new Error(`a 202 must not be a failure: ${JSON.stringify(result)}`)
    }
    expect(result.operationId).toBe('sent-operation-id')
    expect(result.state).toBe('outcome-unknown')
  })
})

describe('startRestore response validation', () => {
  const sentId = 'sent-operation-id'
  const cases: { name: string; body: string; state: RestoreState; operationId: string }[] = [
    { name: 'unreadable body', body: 'not json', state: 'outcome-unknown', operationId: sentId },
    {
      name: 'contradictory refusal with a wrong id and a terminal state',
      body: JSON.stringify({ ok: false, operationId: 'wrong-id', state: 'failed' }),
      state: 'outcome-unknown',
      operationId: sentId
    },
    {
      name: 'mismatched id',
      body: JSON.stringify({ ok: true, operationId: 'wrong-id', state: 'starting' }),
      state: 'outcome-unknown',
      operationId: sentId
    },
    {
      name: 'terminal state in a 202',
      body: JSON.stringify({ ok: true, operationId: sentId, state: 'failed' }),
      state: 'outcome-unknown',
      operationId: sentId
    },
    {
      name: 'invented state',
      body: JSON.stringify({ ok: true, operationId: sentId, state: 'banana' }),
      state: 'outcome-unknown',
      operationId: sentId
    },
    {
      name: 'valid starting',
      body: JSON.stringify({ ok: true, operationId: sentId, stage: 'accepted', state: 'starting' }),
      state: 'starting',
      operationId: sentId
    },
    {
      name: 'valid running',
      body: JSON.stringify({
        ok: true,
        operationId: sentId,
        stage: 'copying_candidate',
        state: 'running'
      }),
      state: 'running',
      operationId: sentId
    },
    {
      name: 'missing state is an ambiguous acceptance',
      body: JSON.stringify({ ok: true, operationId: sentId }),
      state: 'starting',
      operationId: sentId
    }
  ]
  for (const testCase of cases) {
    it(testCase.name, async () => {
      fetchHandler = () => Promise.resolve(new Response(testCase.body, { status: 202 }))
      const result = await startRestore('rtwiki-backup-daily', 'token', sentId)
      if (result === null || !result.ok) {
        throw new Error(`a 202 must never be a hard failure: ${JSON.stringify(result)}`)
      }
      expect(result.operationId).toBe(testCase.operationId)
      expect(result.state).toBe(testCase.state)
    })
  }
})

describe('fetchRestoreStatus response validation', () => {
  const valid = {
    operationId: 'operation-id',
    stage: 'accepted',
    state: 'running',
    candidateFilename: 'rtwiki-backup-daily',
    preRestoreFilename: null
  }
  const cases: { name: string; body: unknown; kind: string }[] = [
    { name: 'missing operation field', body: {}, kind: 'invalid' },
    { name: 'non-object operation', body: { operation: 7 }, kind: 'invalid' },
    {
      name: 'missing operation id',
      body: { operation: { ...valid, operationId: '' } },
      kind: 'invalid'
    },
    { name: 'unknown state', body: { operation: { ...valid, state: 'banana' } }, kind: 'invalid' },
    { name: 'null operation', body: { operation: null }, kind: 'none' },
    { name: 'valid operation', body: { operation: valid }, kind: 'operation' }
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
    let statusState = 'running'
    fetchHandler = ({ url, init }) => {
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        // Structurally invalid acceptance: no id, terminal state.
        return Promise.resolve(
          new Response(JSON.stringify({ ok: false, operationId: 'wrong-id', state: 'failed' }), {
            status: 202
          })
        )
      }
      if (url.startsWith('/api/backup/restore/status')) {
        const operationId = new URL(url, 'http://127.0.0.1').searchParams.get('operationId')
        return Promise.resolve(
          jsonResponse({
            operation: {
              operationId,
              stage: statusState,
              state: statusState,
              candidateFilename: 'rtwiki-backup-daily',
              preRestoreFilename: null
            }
          })
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }

    const mounted = await mount()
    try {
      expect(
        await call(() => mounted.controller().start('rtwiki-backup-daily', 'token'))
      ).toBeNull()
      expect(mounted.controller().operation?.state).toBe('outcome-unknown')
      expect(mounted.controller().unresolved).toBe(true)
      // No second restore while the acceptance is ambiguous.
      expect(await mounted.controller().start('rtwiki-backup-daily', 'token')).toBe(
        'restore-in-progress'
      )
      // The first poll reconciles it as still running.
      await advance(500)
      expect(mounted.controller().operation?.state).toBe('running')
      expect(mounted.controller().unresolved).toBe(true)
      // A trustworthy terminal status resolves it.
      statusState = 'succeeded'
      await advance(500)
      expect(mounted.controller().operation?.state).toBe('succeeded')
      expect(mounted.controller().unresolved).toBe(false)
    } finally {
      mounted.cleanup()
    }
  })
})

// ---------------------------------------------------------------------------
// The panel's restore banners (the double-banner bug)
// ---------------------------------------------------------------------------

function backupOverview(): unknown {
  return {
    backups: [],
    settings: {
      slots: {
        daily: { enabled: true, intervalHours: 24, lastRunAt: null },
        weekly: { enabled: true, intervalHours: 168, lastRunAt: null },
        monthly: { enabled: true, intervalHours: 720, lastRunAt: null }
      }
    },
    due: [],
    filenames: {
      daily: 'rtwiki-backup-daily',
      weekly: 'rtwiki-backup-weekly',
      monthly: 'rtwiki-backup-monthly'
    }
  }
}

interface MountedPanel {
  container: HTMLElement
  cleanup: () => Promise<void>
}

/** Mounts the real BackupPanel over the stubbed fetch and shared DOM. */
async function mountBackupPanel(): Promise<MountedPanel> {
  reactModule = await import('react')
  const React = reactModule
  const { act } = await actEnvironment()
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const { BackupPanel } = await import('../src/web/features/settings/backup-panel.js')
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  await act(async () => {
    root.render(
      React.createElement(MantineProvider, { env: 'test' }, React.createElement(BackupPanel))
    )
  })
  await settle()
  return {
    container,
    cleanup: async () => {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  }
}

describe('BackupPanel restore banners', () => {
  // `outcome-unknown` is unresolved too, which is exactly what made the
  // running banner render beside it. Each state may produce at most one.
  const cases = [
    { state: 'starting', running: true, unknown: false, failed: false },
    { state: 'running', running: true, unknown: false, failed: false },
    { state: 'outcome-unknown', running: false, unknown: true, failed: false },
    { state: 'failed', running: false, unknown: false, failed: true }
  ] as const

  for (const expected of cases) {
    it(`shows the matching banner only for ${expected.state}`, async () => {
      fetchHandler = ({ url }) => {
        if (url === '/api/backup') return Promise.resolve(jsonResponse(backupOverview()))
        if (url === '/api/backup/restore/status') {
          return Promise.resolve(
            jsonResponse({ operation: operation('banner-operation', expected.state) })
          )
        }
        return Promise.reject(new Error(`unexpected fetch: ${url}`))
      }

      const mounted = await mountBackupPanel()
      try {
        const has = (testId: string): boolean =>
          mounted.container.querySelector(`[data-testid="${testId}"]`) !== null
        expect(has('backup-restore-running')).toBe(expected.running)
        expect(has('backup-restore-outcome-unknown')).toBe(expected.unknown)
        expect(has('backup-restore-failed')).toBe(expected.failed)
        const shown = [
          'backup-restore-running',
          'backup-restore-outcome-unknown',
          'backup-restore-failed'
        ].filter(has)
        expect(shown.length).toBeLessThanOrEqual(1)
      } finally {
        await mounted.cleanup()
      }
    })
  }
})
