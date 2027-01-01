import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import type { PageDocument, PageSummary } from '@rtwiki/shared/contracts/pages'
import type { BackendLifecycleSnapshot } from '@rtwiki/shared/schemas/backend-lifecycle.js'
import { pageDocumentToSummary } from '@rtwiki/shared/schemas/pages'
import { onlineManager, QueryClientProvider, useMutation, useQuery } from '@tanstack/react-query'
import React, { act } from 'react'
import type { Root } from 'react-dom/client'
import { QuickFinder } from '../src/web/features/finder/quick-finder.js'
import { BackupPanel } from '../src/web/features/settings/backup-panel.js'
import {
  resetBackendLifecycleAdapterForTests,
  setBackendLifecycleAdapterForTests,
  useBackendLifecycle
} from '../src/web/hooks/use-backend-lifecycle.js'
import { usePagesController } from '../src/web/hooks/use-pages-controller.js'
import {
  __resetRestoreOperationForTests,
  __setRestoreStartupReadyForTests
} from '../src/web/hooks/use-restore-operation.js'
import { useScheduleController } from '../src/web/hooks/use-schedule-controller.js'
import {
  engageCloseQuiescence,
  releaseCloseQuiescence,
  resetCloseQuiesceForTests,
  runDualSurfaceFlushAndVerify
} from '../src/web/services/close-quiesce.js'
import { requestJson } from '../src/web/services/http.js'
import {
  __resetLifecycleFenceForTests,
  beginRestoreFence,
  completeRestoreFence,
  isRestoreExemptUrl,
  releaseRestoreBlock
} from '../src/web/services/lifecycle-fence.js'
import { appQueryClient, createAppQueryClient } from '../src/web/services/query-client.js'
import {
  backupQueryKeys,
  pageQueryKeys,
  scheduleQueryKeys,
  settingsQueryKeys
} from '../src/web/services/query-options.js'
import { sharedDom } from './utils/dom-harness.js'

let dom: ReturnType<typeof sharedDom>
let createRootFn: (container: Element | DocumentFragment) => Root
const globals = globalThis as unknown as Record<string, unknown>
const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realKeyboardEvent = globalThis.KeyboardEvent
const realNavigator = globalThis.navigator
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realRaf = globals.requestAnimationFrame
const realCancelRaf = globals.cancelAnimationFrame
const realConsoleError = console.error

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function makeDoc(id: string, title: string, position = 0, version = 1): PageDocument {
  return {
    id,
    title,
    content: JSON.stringify([{ id: 'b1', type: 'paragraph', content: [] }]),
    preview: '',
    pageType: 'rich',
    parentId: null,
    position,
    createdAt: '2026-12-30T00:00:00.000Z',
    updatedAt: '2026-12-30T00:00:00.000Z',
    deletedAt: null,
    version,
    icon: null,
    color: null,
    isTemplate: false,
    isSnippet: false
  }
}

function makeSummary(id: string, title: string, position: number): PageSummary {
  return pageDocumentToSummary(makeDoc(id, title, position, 1))
}

async function flushUi(ms = 10): Promise<void> {
  await act(async () => {
    await new Promise<void>((r) => setTimeout(r, ms))
  })
}

beforeAll(async () => {
  dom = sharedDom()
  const reactDomClient = await import('react-dom/client')
  createRootFn = reactDomClient.createRoot
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.KeyboardEvent = dom.window.KeyboardEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback) =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number) => dom.window.clearTimeout(id)
  if (typeof globals.ResizeObserver === 'undefined') {
    globals.ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
  }
  if (typeof dom.window.HTMLElement.prototype.scrollIntoView !== 'function') {
    dom.window.HTMLElement.prototype.scrollIntoView = () => {}
  }
  console.error = () => {}
})

afterAll(() => {
  globalThis.fetch = realFetch
  globalThis.Event = realEvent
  globalThis.MouseEvent = realMouseEvent
  globalThis.KeyboardEvent = realKeyboardEvent
  globalThis.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  globals.requestAnimationFrame = realRaf
  globals.cancelAnimationFrame = realCancelRaf
  console.error = realConsoleError
})

beforeEach(() => {
  onlineManager.setOnline(true)
  appQueryClient.clear()
  __resetLifecycleFenceForTests()
  resetCloseQuiesceForTests()
  __resetRestoreOperationForTests()
  __setRestoreStartupReadyForTests()
  resetBackendLifecycleAdapterForTests()
  dom.window.document.body.innerHTML = ''
})

afterEach(() => {
  onlineManager.setOnline(true)
  __resetLifecycleFenceForTests()
  resetCloseQuiesceForTests()
  resetBackendLifecycleAdapterForTests()
  globalThis.fetch = realFetch
})
function PagesRestoreHarness({
  onController
}: {
  onController: (ctrl: ReturnType<typeof usePagesController>) => void
}): React.ReactElement | null {
  const ctrl = usePagesController()
  onController(ctrl)
  return null
}

function OfflineProbeHarness({
  onQuery,
  onMutation,
  onState
}: {
  onQuery: () => void
  onMutation: () => void
  onState: (data: string | undefined, trigger: () => Promise<string>) => void
}) {
  const q = useQuery({
    queryKey: ['wp2e-offline-probe'],
    queryFn: async () => {
      onQuery()
      return 'loopback-ok'
    }
  })
  const m = useMutation({
    mutationFn: async () => {
      onMutation()
      return 'mutation-ok'
    }
  })
  onState(q.data, () => m.mutateAsync())
  return null
}

function RecoveryHarness({
  onQuery,
  onMutation,
  onReady
}: {
  onQuery: () => number
  onMutation: () => void
  onReady: (runFailing: () => Promise<void>) => void
}) {
  useBackendLifecycle()
  useQuery({
    queryKey: ['wp2e-recovery-query'],
    queryFn: async () => ({ count: onQuery() })
  })
  const mut = useMutation({
    mutationFn: async () => {
      onMutation()
      throw new Error('simulated failure')
    }
  })
  onReady(async () => {
    try {
      await mut.mutateAsync()
    } catch {
      // expected
    }
  })
  return null
}

function PagesControllerHarness({
  onController
}: {
  onController: (ctrl: ReturnType<typeof usePagesController>) => void
}) {
  onController(usePagesController())
  return null
}

function MultiSurfaceHarness({
  counts,
  latestValues
}: {
  counts: { settings: number; schedule: number; trash: number; backup: number; disabled: number }
  latestValues: { settings?: number; schedule?: number; trash?: number; backup?: number }
}) {
  const settingsQ = useQuery({
    queryKey: settingsQueryKeys.server(),
    queryFn: async () => {
      counts.settings += 1
      return counts.settings
    }
  })
  const scheduleQ = useQuery({
    queryKey: scheduleQueryKeys.entries(),
    queryFn: async () => {
      counts.schedule += 1
      return counts.schedule
    }
  })
  const trashQ = useQuery({
    queryKey: pageQueryKeys.trash(),
    queryFn: async () => {
      counts.trash += 1
      return counts.trash
    }
  })
  const backupQ = useQuery({
    queryKey: backupQueryKeys.overview(),
    queryFn: async () => {
      counts.backup += 1
      return counts.backup
    }
  })
  useQuery({
    queryKey: settingsQueryKeys.aiTools(),
    enabled: false,
    queryFn: async () => {
      counts.disabled += 1
      return counts.disabled
    }
  })
  latestValues.settings = settingsQ.data
  latestValues.schedule = scheduleQ.data
  latestValues.trash = trashQ.data
  latestValues.backup = backupQ.data
  return null
}

function CloseFlushHarness({
  onController
}: {
  onController: (ctrl: ReturnType<typeof usePagesController>) => void
}) {
  onController(usePagesController())
  useQuery({
    queryKey: pageQueryKeys.linkList('backlinks', 'p1'),
    queryFn: ({ signal }) => requestJson('/api/pages/p1/backlinks', { signal })
  })
  useQuery({
    queryKey: pageQueryKeys.pageHistory('p1'),
    queryFn: ({ signal }) => requestJson('/api/pages/p1/revisions', { signal })
  })
  return null
}

function ScheduleControllerHarness({
  onController
}: {
  onController: (ctrl: ReturnType<typeof useScheduleController>) => void
}) {
  onController(useScheduleController())
  return null
}

describe('WP-2-E: Core QueryClient offline networkMode & lifecycle fence', () => {
  it('executes both queries and mutations when onlineManager reports offline (networkMode: always)', async () => {
    const client = createAppQueryClient()
    let queryRan = 0
    let mutationRan = 0
    const mutationBox: { trigger: (() => Promise<string>) | null } = { trigger: null }
    let latestData: string | undefined

    onlineManager.setOnline(false)
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(OfflineProbeHarness, {
              onQuery: () => {
                queryRan += 1
              },
              onMutation: () => {
                mutationRan += 1
              },
              onState: (data, trigger) => {
                latestData = data
                mutationBox.trigger = trigger
              }
            })
          )
        )
      })
      await flushUi()

      expect(queryRan).toBe(1)
      expect(latestData).toBe('loopback-ok')
      expect(mutationBox.trigger).not.toBeNull()
      const result = await mutationBox.trigger?.()
      expect(result).toBe('mutation-ok')
      expect(mutationRan).toBe(1)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
      onlineManager.setOnline(true)
    }
  })

  it('matches exact Rust RESTORE_EXEMPT_PREFIXES and rejects legacy/non-exempt paths', () => {
    // Exempt Rust endpoints (relative and absolute with query strings)
    expect(isRestoreExemptUrl('/api/backup/restore')).toBe(true)
    expect(isRestoreExemptUrl('/api/backup/restore/status?id=op-1')).toBe(true)
    expect(isRestoreExemptUrl('http://127.0.0.1:4317/health')).toBe(true)
    expect(isRestoreExemptUrl('/api/client-errors')).toBe(true)
    expect(isRestoreExemptUrl('/api/client-debug-events')).toBe(true)

    // Non-exempt and retired typo prefixes must remain blocked during restore
    expect(isRestoreExemptUrl('/api/backups/restore/status')).toBe(false)
    expect(isRestoreExemptUrl('/api/health')).toBe(false)
    expect(isRestoreExemptUrl('/api/diagnostics/events')).toBe(false)
    expect(isRestoreExemptUrl('/api/pages/tree')).toBe(false)
    expect(isRestoreExemptUrl('/api/settings/server')).toBe(false)
  })
})

describe('WP-2-E: One-shot backend restart recovery & close-quiesce safety', () => {
  it('invalidates active queries once on unavailable -> running+available transition (deduped by transitionId) and never replays failed mutations', async () => {
    const client = createAppQueryClient()
    const lifecycleBox: { emit: (() => void) | null } = { emit: null }
    let currentSnapshot: BackendLifecycleSnapshot = {
      transitionId: 1,
      state: 'running',
      initiatingCause: null,
      effectiveAction: null,
      fatal: false,
      serverAvailable: true,
      resourcesSettled: false,
      message: null,
      failureReason: null,
      at: '2026-12-28T12:00:00.000Z'
    }

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      invoke: async () => currentSnapshot,
      listen: async (_event, handler) => {
        lifecycleBox.emit = handler
        return () => {
          lifecycleBox.emit = null
        }
      }
    })

    let queryFetches = 0
    let mutationRuns = 0
    const failingBox: { run: (() => Promise<void>) | null } = { run: null }

    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(RecoveryHarness, {
              onQuery: () => {
                queryFetches += 1
                return queryFetches
              },
              onMutation: () => {
                mutationRuns += 1
              },
              onReady: (fn) => {
                failingBox.run = fn
              }
            })
          )
        )
      })
      await flushUi()

      // Initial running mount must NOT trigger extra invalidation.
      expect(queryFetches).toBe(1)

      // Trigger a failed mutation; recovery must NEVER replay it.
      await failingBox.run?.()
      expect(mutationRuns).toBe(1)

      // Transition to unavailable (stopping): no invalidation yet.
      currentSnapshot = {
        ...currentSnapshot,
        state: 'stopping',
        serverAvailable: false,
        transitionId: 2
      }
      lifecycleBox.emit?.()
      await flushUi()
      expect(queryFetches).toBe(1)

      // Transition back to running + serverAvailable (transitionId 3): one-shot invalidation fires.
      currentSnapshot = {
        ...currentSnapshot,
        state: 'running',
        serverAvailable: true,
        transitionId: 3
      }
      lifecycleBox.emit?.()
      await flushUi()
      expect(queryFetches).toBe(2)

      // Duplicate notification with same transitionId 3: deduped, no second refetch.
      lifecycleBox.emit?.()
      await flushUi()
      expect(queryFetches).toBe(2)

      // Steady running -> running (transitionId 4): not a recovery from unavailable, no refetch.
      currentSnapshot = {
        ...currentSnapshot,
        state: 'running',
        serverAvailable: true,
        transitionId: 4
      }
      lifecycleBox.emit?.()
      await flushUi()
      expect(queryFetches).toBe(2)

      // Failed mutation was never replayed.
      expect(mutationRuns).toBe(1)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('skips recovery invalidation when backend returns to running while restore fence is closed (isRestoreBlocked)', async () => {
    const client = createAppQueryClient()
    const lifecycleBox: { emit: (() => void) | null } = { emit: null }
    let currentSnapshot: BackendLifecycleSnapshot = {
      transitionId: 1,
      state: 'running',
      initiatingCause: null,
      effectiveAction: null,
      fatal: false,
      serverAvailable: true,
      resourcesSettled: false,
      message: null,
      failureReason: null,
      at: '2026-12-28T12:00:00.000Z'
    }

    setBackendLifecycleAdapterForTests({
      isNative: () => true,
      invoke: async () => currentSnapshot,
      listen: async (_event, handler) => {
        lifecycleBox.emit = handler
        return () => {
          lifecycleBox.emit = null
        }
      }
    })

    let queryFetches = 0
    let activeInvalidateCalls = 0
    const origInvalidate = client.invalidateQueries.bind(client)
    client.invalidateQueries = ((...args: Parameters<typeof client.invalidateQueries>) => {
      if (args[0]?.refetchType !== 'none') {
        activeInvalidateCalls += 1
      }
      return origInvalidate(...args)
    }) as typeof client.invalidateQueries

    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(RecoveryHarness, {
              onQuery: () => {
                queryFetches += 1
                return queryFetches
              },
              onMutation: () => {},
              onReady: () => {}
            })
          )
        )
      })
      await flushUi()
      expect(queryFetches).toBe(1)
      expect(activeInvalidateCalls).toBe(0)

      // Enter restore fence and simulate backend restart completing before completeRestoreFence().
      beginRestoreFence()
      currentSnapshot = {
        ...currentSnapshot,
        state: 'starting',
        serverAvailable: false,
        transitionId: 2
      }
      lifecycleBox.emit?.()
      await flushUi()
      expect(queryFetches).toBe(1)
      expect(activeInvalidateCalls).toBe(0)

      currentSnapshot = {
        ...currentSnapshot,
        state: 'running',
        serverAvailable: true,
        transitionId: 3
      }
      lifecycleBox.emit?.()
      await flushUi()

      // Must NOT fire recovery invalidation while restore fence is still closed.
      expect(queryFetches).toBe(1)
      expect(activeInvalidateCalls).toBe(0)
    } finally {
      completeRestoreFence()
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('close-quiesce cancels background queries silently without blocking FlushableSurface.flush()', async () => {
    let abortedSignal: AbortSignal | undefined
    const pendingRead = deferred<string>()

    const readPromise = appQueryClient
      .fetchQuery({
        queryKey: ['wp2e-bg-read'],
        queryFn: ({ signal }) => {
          abortedSignal = signal
          return pendingRead.promise
        }
      })
      .catch(() => 'cancelled')

    await flushUi(5)
    expect(abortedSignal?.aborted).toBe(false)

    const engage = await engageCloseQuiescence(200)
    expect(engage.ok).toBe(true)
    expect(abortedSignal?.aborted).toBe(true)

    // Dirty-editor flush save still runs and completes cleanly while quiesced.
    let flushExecuted = false
    const flushResult = await runDualSurfaceFlushAndVerify(
      [
        {
          flush: async () => {
            flushExecuted = true
            return true
          }
        }
      ],
      500
    )
    expect(flushResult).toEqual({ ok: true })
    expect(flushExecuted).toBe(true)

    pendingRead.resolve('late')
    await readPromise
  })

  it('restore lifecycle reset cancels in-flight queries silently via lifecycle-fence', async () => {
    let abortedSignal: AbortSignal | undefined
    const pendingRead = deferred<string>()

    const readPromise = appQueryClient
      .fetchQuery({
        queryKey: ['wp2e-restore-read'],
        queryFn: ({ signal }) => {
          abortedSignal = signal
          return pendingRead.promise
        }
      })
      .catch(() => 'cancelled')

    await flushUi(5)
    expect(abortedSignal?.aborted).toBe(false)

    beginRestoreFence()
    expect(abortedSignal?.aborted).toBe(true)
    completeRestoreFence()

    pendingRead.resolve('late')
    await readPromise
  })
})

describe('WP-2-E: Per-mutation cache reconciliation & isPlaceholderData search UX', () => {
  it('usePagesController optimistically reorders DnD move and rolls back on failure, and exposes isSearchPlaceholder during search transitions', async () => {
    const p1 = makeSummary('11111111-1111-4111-8111-111111111111', 'Alpha', 0)
    const p2 = makeSummary('22222222-2222-4222-8222-222222222222', 'Beta', 1)
    const moveDeferred = deferred<Response>()
    const secondSearchDeferred = deferred<Response>()
    let searchCount = 0

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url === '/api/pages/tree') {
        return Promise.resolve(jsonResponse({ pages: [p1, p2], total: 2 }))
      }
      if (url.startsWith('/api/pages') && url.includes('q=')) {
        searchCount += 1
        if (searchCount === 1) {
          return Promise.resolve(jsonResponse({ pages: [p1], total: 1 }))
        }
        return secondSearchDeferred.promise
      }
      if (url.includes('/move') && init?.method === 'POST') {
        return moveDeferred.promise
      }
      if (url.startsWith('/api/pages/')) {
        return Promise.resolve(jsonResponse(makeDoc(p1.id, p1.title, 0, 1)))
      }
      return Promise.resolve(jsonResponse({ pages: [], total: 0 }))
    }) as typeof fetch

    let controller!: ReturnType<typeof usePagesController>

    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(PagesControllerHarness, {
              onController: (next) => {
                controller = next
              }
            })
          )
        )
      })
      await flushUi(20)
      expect(controller.pages.map((p) => p.id)).toEqual([p1.id, p2.id])

      // Optimistic DnD move: immediately reorders tree cache before server responds.
      let movePromise!: Promise<boolean>
      await act(async () => {
        movePromise = controller.moveToPosition(p2.id, null, 0)
      })
      await flushUi(5)
      const optimisticTree = client.getQueryData<{ pages: PageSummary[] }>(pageQueryKeys.tree())
      expect(optimisticTree?.pages.find((p) => p.id === p2.id)?.position).toBe(0)

      // Server rejects move -> rolls back to pre-move snapshot.
      moveDeferred.resolve(jsonResponse({ error: 'conflict' }, 500))
      const moveOk = await movePromise
      await flushUi(10)
      expect(moveOk).toBe(false)
      const rolledBackTree = client.getQueryData<{ pages: PageSummary[] }>(pageQueryKeys.tree())
      expect(rolledBackTree?.pages.map((p) => p.id)).toEqual([p1.id, p2.id])

      // Search placeholder UX: first search settles, then second search keeps previous results with isSearchPlaceholder=true.
      await act(async () => {
        controller.setSearchQuery('Alpha')
      })
      await flushUi(360)
      await flushUi(20)
      expect(controller.pages.map((p) => p.title)).toEqual(['Alpha'])
      expect(controller.isSearchPlaceholder).toBe(false)

      await act(async () => {
        controller.setSearchQuery('Beta')
      })
      await flushUi(360)
      await flushUi(20)
      expect(controller.pages.map((p) => p.title)).toEqual(['Alpha'])
      expect(controller.isSearchPlaceholder).toBe(true)

      secondSearchDeferred.resolve(jsonResponse({ pages: [p2], total: 1 }))
      await flushUi(20)
      expect(controller.pages.map((p) => p.title)).toEqual(['Beta'])
      expect(controller.isSearchPlaceholder).toBe(false)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('useScheduleController applyPreset awaits invalidation of all three schedule slices', async () => {
    let entriesGets = 0
    let remindersGets = 0
    let presetsGets = 0

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url === '/api/schedule/entries') {
        entriesGets += 1
        return Promise.resolve(jsonResponse({ entries: [] }))
      }
      if (url === '/api/schedule/reminders') {
        remindersGets += 1
        return Promise.resolve(jsonResponse({ reminders: [] }))
      }
      if (url === '/api/schedule/presets') {
        presetsGets += 1
        return Promise.resolve(jsonResponse({ presets: [] }))
      }
      if (url.startsWith('/api/schedule/presets/') && init?.method === 'POST') {
        return Promise.resolve(
          jsonResponse({ applied: true, createdEntries: 1, createdReminders: 1 })
        )
      }
      return Promise.resolve(jsonResponse({}))
    }) as typeof fetch

    let ctrl!: ReturnType<typeof useScheduleController>

    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(ScheduleControllerHarness, {
              onController: (next) => {
                ctrl = next
              }
            })
          )
        )
      })
      await flushUi(20)
      expect(entriesGets).toBe(1)
      expect(remindersGets).toBe(1)
      expect(presetsGets).toBe(1)

      const res = await ctrl.applyPreset({ type: 'builtin', key: 'morning-routine' }, 'replace')
      expect(res).not.toBeNull()
      // By the time applyPreset resolves, all 3 slices must have been invalidated and refetched.
      expect(entriesGets).toBe(2)
      expect(remindersGets).toBe(2)
      expect(presetsGets).toBe(2)
      expect(client.getQueryState(scheduleQueryKeys.entries())?.dataUpdatedAt).toBeGreaterThan(0)
      expect(client.getQueryState(scheduleQueryKeys.reminders())?.dataUpdatedAt).toBeGreaterThan(0)
      expect(client.getQueryState(scheduleQueryKeys.presets())?.dataUpdatedAt).toBeGreaterThan(0)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('useScheduleController clears prior mutation errors on subsequent mutations and on refresh()', async () => {
    const client = createAppQueryClient()
    let failDelete = true
    let entriesGets = 0

    globals.fetch = async (input: unknown, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : (input as Request).url
      const method = init?.method ?? 'GET'
      if (url.endsWith('/api/schedule/entries') && method === 'GET') {
        entriesGets += 1
        return jsonResponse({ entries: [] })
      }
      if (url.endsWith('/api/schedule/reminders') && method === 'GET') {
        return jsonResponse({ reminders: [] })
      }
      if (url.endsWith('/api/schedule/presets') && method === 'GET') {
        return jsonResponse({ presets: [] })
      }
      if (url.includes('/api/schedule/entries/') && method === 'DELETE') {
        if (failDelete) {
          return jsonResponse({ error: 'Delete entry failed' }, 500)
        }
        return new Response(null, { status: 204 })
      }
      if (url.endsWith('/api/schedule/presets/apply') && method === 'POST') {
        return new Response(null, { status: 204 })
      }
      throw new Error(`Unexpected fetch: ${method} ${url}`)
    }

    let ctrl!: ReturnType<typeof useScheduleController>
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(ScheduleControllerHarness, {
              onController: (next) => {
                ctrl = next
              }
            })
          )
        )
      })
      await flushUi(20)
      expect(ctrl.error).toBeNull()

      // First mutation fails and surfaces the error.
      await act(async () => {
        await ctrl.deleteEntry('entry-1')
      })
      await flushUi()
      expect(ctrl.error).toContain('Delete entry failed')

      // A different succeeding mutation clears the prior error.
      await act(async () => {
        await ctrl.applyPreset({ type: 'builtin', key: 'morning-routine' }, 'replace')
      })
      await flushUi()
      expect(ctrl.error).toBeNull()

      // Fail again, then confirm refresh() clears the error and invalidates queries.
      const getsBeforeRefresh = entriesGets
      await act(async () => {
        await ctrl.deleteEntry('entry-2')
      })
      await flushUi()
      expect(ctrl.error).toContain('Delete entry failed')

      failDelete = false
      await act(async () => {
        ctrl.refresh()
      })
      await flushUi(20)
      expect(ctrl.error).toBeNull()
      expect(entriesGets).toBeGreaterThan(getsBeforeRefresh)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('BackupPanel keeps unsaved interval drafts out of the TanStack Query cache', async () => {
    const overview = {
      settings: {
        slots: {
          daily: { enabled: true, intervalHours: 24, lastRunAt: null },
          weekly: { enabled: false, intervalHours: 168, lastRunAt: null },
          monthly: { enabled: false, intervalHours: 720, lastRunAt: null }
        }
      },
      backups: [],
      due: [],
      filenames: {
        daily: 'rtwiki-daily.sqlite',
        weekly: 'rtwiki-weekly.sqlite',
        monthly: 'rtwiki-monthly.sqlite'
      },
      prePreset: []
    }
    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      if (url === '/api/backup') return Promise.resolve(jsonResponse(overview))
      return Promise.resolve(jsonResponse({}))
    }) as typeof fetch

    const { MantineProvider } = await import('@mantine/core')
    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(MantineProvider, null, React.createElement(BackupPanel))
          )
        )
      })
      await flushUi(25)

      const input = container.querySelector(
        '[data-testid="backup-interval-daily"]'
      ) as HTMLInputElement | null
      expect(input).not.toBeNull()

      const cachedBefore = client.getQueryData<typeof overview>(backupQueryKeys.overview())
      expect(cachedBefore?.settings.slots.daily.intervalHours).toBe(24)

      // Type a draft value without saving; query cache must remain untouched at 24.
      const valueSetter = Object.getOwnPropertyDescriptor(
        dom.window.HTMLInputElement.prototype,
        'value'
      )?.set
      await act(async () => {
        valueSetter?.call(input, '48')
        input?.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
        input?.dispatchEvent(new dom.window.Event('change', { bubbles: true }))
      })
      await flushUi(10)

      const cachedAfter = client.getQueryData<typeof overview>(backupQueryKeys.overview())
      expect(cachedAfter?.settings.slots.daily.intervalHours).toBe(24)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('QuickFinder renders data-placeholder-results="true" while the next search query is in flight', async () => {
    const p1 = makeSummary('33333333-3333-4333-8333-333333333333', 'Rust Notes', 0)
    const p2 = makeSummary('44444444-4444-4444-8444-444444444444', 'TanStack Guide', 1)
    const secondSearch = deferred<Response>()
    let searchHits = 0

    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      if (url.startsWith('/api/pages') && url.includes('q=')) {
        searchHits += 1
        if (searchHits === 1) {
          return Promise.resolve(jsonResponse({ pages: [p1], total: 1 }))
        }
        return secondSearch.promise
      }
      return Promise.resolve(jsonResponse({ pages: [p1, p2], total: 2 }))
    }) as typeof fetch

    const { MantineProvider } = await import('@mantine/core')
    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(
              MantineProvider,
              { env: 'test' },
              React.createElement(QuickFinder, {
                opened: true,
                pages: [p1, p2],
                onOpenPage: () => {},
                onClose: () => {}
              })
            )
          )
        )
      })
      await flushUi(20)

      const input = dom.window.document.querySelector(
        '[data-testid="quick-finder-input"]'
      ) as HTMLInputElement | null
      expect(input).not.toBeNull()
      const valueSetter = Object.getOwnPropertyDescriptor(
        dom.window.HTMLInputElement.prototype,
        'value'
      )?.set

      // First query settles with Rust Notes.
      await act(async () => {
        valueSetter?.call(input, 'Rust')
        input?.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
      })
      expect(input?.value).toBe('Rust')
      await flushUi(450)
      await flushUi(20)
      expect(searchHits).toBe(1)
      const listAfterFirst = dom.window.document.querySelector(
        '[data-testid="quick-finder-results"]'
      )
      expect(listAfterFirst?.getAttribute('data-placeholder-results')).toBeNull()

      // Second query is in flight -> keeps previous results with placeholder attribute.
      await act(async () => {
        valueSetter?.call(input, 'TanStack')
        input?.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
      })
      expect(input?.value).toBe('TanStack')
      await flushUi(450)
      await flushUi(20)
      expect(searchHits).toBe(2)
      const listDuringSecond = dom.window.document.querySelector(
        '[data-testid="quick-finder-results"]'
      )
      expect(listDuringSecond?.getAttribute('data-placeholder-results')).toBe('true')

      secondSearch.resolve(jsonResponse({ pages: [p2], total: 1 }))
      await flushUi(20)
      const listAfterSecond = dom.window.document.querySelector(
        '[data-testid="quick-finder-results"]'
      )
      expect(listAfterSecond?.getAttribute('data-placeholder-results')).toBeNull()
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
  it('usePagesController exposes loading=true during duplicatePage tree refresh while keeping cached pages mounted', async () => {
    const p1 = makeSummary('p1', 'Alpha', 0)
    const p2 = makeSummary('p2', 'Beta', 1)
    const copyDoc = makeDoc('p1-copy', 'Alpha - Copy', 1, 1)
    const shiftedP2 = makeSummary('p2', 'Beta', 2)
    let treeGets = 0
    const refreshDeferred = deferred<Response>()

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url === '/api/pages/tree') {
        treeGets += 1
        if (treeGets === 1) {
          return Promise.resolve(jsonResponse({ pages: [p1, p2], total: 2 }))
        }
        return refreshDeferred.promise
      }
      if (init?.method === 'POST' && url === '/api/pages/p1/duplicate') {
        return Promise.resolve(jsonResponse({ page: copyDoc }, 201))
      }
      if (url === '/api/pages/p1-copy') {
        return Promise.resolve(jsonResponse({ page: copyDoc }))
      }
      return Promise.resolve(jsonResponse({ pages: [], total: 0 }))
    }) as typeof fetch

    const client = createAppQueryClient()
    const ctrlRef: { current: ReturnType<typeof usePagesController> | null } = { current: null }
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(PagesControllerHarness, {
              onController: (ctrl) => {
                ctrlRef.current = ctrl
              }
            })
          )
        )
      })
      await flushUi(30)
      expect(treeGets).toBe(1)
      expect(ctrlRef.current?.loading).toBe(false)
      expect(ctrlRef.current?.pages.map((p) => p.id)).toEqual(['p1', 'p2'])

      // Trigger duplicatePage: should patch tree immediately and kick off a tree refresh
      // so loading becomes true while existing cached pages stay populated.
      await act(async () => {
        await ctrlRef.current?.duplicatePage('p1')
      })
      await flushUi(20)
      expect(treeGets).toBe(2)
      expect(ctrlRef.current?.loading).toBe(true)
      expect(ctrlRef.current?.pages.length).toBeGreaterThanOrEqual(2)

      // Resolve the refresh -> loading returns to false and shifted sibling positions reconcile.
      refreshDeferred.resolve(
        jsonResponse({ pages: [p1, pageDocumentToSummary(copyDoc), shiftedP2], total: 3 })
      )
      await flushUi(30)
      expect(ctrlRef.current?.loading).toBe(false)
      expect(ctrlRef.current?.pages.find((p) => p.id === 'p2')?.position).toBe(2)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
  it('restore refusal reconciles all active non-page queries (settings, schedule, trash, backup) without triggering disabled queries', async () => {
    const counts = { settings: 0, schedule: 0, trash: 0, backup: 0, disabled: 0 }
    const latestValues: {
      settings?: number
      schedule?: number
      trash?: number
      backup?: number
    } = {}

    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(MultiSurfaceHarness, { counts, latestValues })
          )
        )
      })
      await flushUi(30)
      expect(counts).toEqual({ settings: 1, schedule: 1, trash: 1, backup: 1, disabled: 0 })

      // Seed an inactive cached query to verify inactive entries are purged on restore start.
      client.setQueryData(['wp2e-inactive-cache'], 'stale-inactive')
      expect(client.getQueryData(['wp2e-inactive-cache'])).toBe('stale-inactive')

      // Restore starts (cancels reads, purges inactive cache, marks active queries stale)
      // then is refused before swapping DB.
      await act(async () => {
        beginRestoreFence()
      })
      await flushUi(20)
      expect(client.getQueryData(['wp2e-inactive-cache'])).toBeUndefined()
      expect(counts).toEqual({ settings: 1, schedule: 1, trash: 1, backup: 1, disabled: 0 })

      await act(async () => {
        releaseRestoreBlock()
      })
      await flushUi(40)

      expect(counts).toEqual({ settings: 2, schedule: 2, trash: 2, backup: 2, disabled: 0 })
      expect(latestValues).toEqual({ settings: 2, schedule: 2, trash: 2, backup: 2 })

      // Completed restore (DB swapped) resets and refetches all active queries without touching disabled ones.
      await act(async () => {
        beginRestoreFence()
        completeRestoreFence()
      })
      await flushUi(40)
      expect(counts).toEqual({ settings: 3, schedule: 3, trash: 3, backup: 3, disabled: 0 })
      expect(latestValues).toEqual({ settings: 3, schedule: 3, trash: 3, backup: 3 })
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('close quiescence suppresses invalidation-driven reads after flush saves until released while allowing flush mutations', async () => {
    const p1 = makeDoc('p1', 'Draft Page', 0, 1)
    const updatedP1 = makeDoc('p1', 'Draft Page', 0, 2)
    let patchCount = 0
    let backlinksGets = 0
    let revisionsGets = 0
    let settingsGets = 0

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'PATCH' && url === '/api/pages/p1') {
        patchCount += 1
        return Promise.resolve(jsonResponse({ page: updatedP1 }))
      }
      if (url === '/api/pages/tree') {
        return Promise.resolve(jsonResponse({ pages: [pageDocumentToSummary(p1)], total: 1 }))
      }
      if (url === '/api/pages/p1/backlinks') {
        backlinksGets += 1
        return Promise.resolve(jsonResponse({ pages: [] }))
      }
      if (url === '/api/pages/p1/revisions') {
        revisionsGets += 1
        return Promise.resolve(jsonResponse({ revisions: [] }))
      }
      if (url === '/api/settings/server') {
        settingsGets += 1
        return Promise.resolve(jsonResponse({ port: 8080, defaultPort: 8080 }))
      }
      return Promise.resolve(jsonResponse({ pages: [], total: 0 }))
    }) as typeof fetch

    const ctrlRef: { current: ReturnType<typeof usePagesController> | null } = { current: null }

    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(CloseFlushHarness, {
              onController: (ctrl) => {
                ctrlRef.current = ctrl
              }
            })
          )
        )
      })
      await flushUi(30)
      expect(backlinksGets).toBe(1)
      expect(revisionsGets).toBe(1)

      // Engage close quiescence, then run a dirty-editor flush save that calls
      // applyServerPage -> invalidateDerivedAfterPageWrite (links + pageHistory).
      const engage = await engageCloseQuiescence(200)
      expect(engage.ok).toBe(true)

      await act(async () => {
        const saved = await ctrlRef.current?.savePageContent('p1', 'updated content', 1, 'main')
        expect(saved?.version).toBe(2)
      })
      await flushUi(30)

      // Flush PATCH succeeded, while invalidation-driven GETs and manual refetches stay suppressed.
      expect(patchCount).toBe(1)
      expect(backlinksGets).toBe(1)
      expect(revisionsGets).toBe(1)

      await client.refetchQueries({ type: 'active' })
      await expect(requestJson('/api/settings/server')).rejects.toMatchObject({
        name: 'AbortError'
      })
      await flushUi(20)
      expect(backlinksGets).toBe(1)
      expect(revisionsGets).toBe(1)
      expect(settingsGets).toBe(0)

      // Releasing close quiescence reconciles the invalidated active queries.
      await act(async () => {
        releaseCloseQuiescence()
      })
      await flushUi(40)
      expect(backlinksGets).toBe(2)
      expect(revisionsGets).toBe(2)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
  it('restore completion clears selectedPage so downgraded restored versions re-hydrate while refusal keeps it intact', async () => {
    let activeDoc = makeDoc('p1', 'Page A v5', 0, 5)

    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      if (url === '/api/pages/tree') {
        return Promise.resolve(
          jsonResponse({ pages: [pageDocumentToSummary(activeDoc)], total: 1 })
        )
      }
      if (url === '/api/pages/p1') {
        return Promise.resolve(jsonResponse({ page: activeDoc }))
      }
      return Promise.resolve(jsonResponse({ pages: [], total: 0 }))
    }) as typeof fetch

    const ctrlRef: { current: ReturnType<typeof usePagesController> | null } = { current: null }

    const client = createAppQueryClient()
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRootFn(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client },
            React.createElement(PagesRestoreHarness, {
              onController: (ctrl) => {
                ctrlRef.current = ctrl
              }
            })
          )
        )
      })
      await flushUi(30)

      await act(async () => {
        ctrlRef.current?.selectPage('p1')
      })
      await flushUi(30)
      expect(ctrlRef.current?.selectedPage?.id).toBe('p1')
      expect(ctrlRef.current?.selectedPage?.version).toBe(5)

      // Refused restore leaves the open page intact.
      await act(async () => {
        beginRestoreFence()
      })
      await flushUi(15)
      await act(async () => {
        releaseRestoreBlock()
      })
      await flushUi(30)
      expect(ctrlRef.current?.selectedPage?.id).toBe('p1')
      expect(ctrlRef.current?.selectedPage?.version).toBe(5)

      // Completed restore against an older backup (version 2 < version 5)
      // clears React selectedPage state and re-hydrates to version 2.
      activeDoc = makeDoc('p1', 'Page A v2', 0, 2)
      await act(async () => {
        beginRestoreFence()
      })
      await flushUi(15)
      await act(async () => {
        completeRestoreFence()
      })
      await flushUi(40)
      expect(ctrlRef.current?.selectedPage?.id).toBe('p1')
      expect(ctrlRef.current?.selectedPage?.version).toBe(2)
      expect(ctrlRef.current?.selectedPage?.title).toBe('Page A v2')
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
})
