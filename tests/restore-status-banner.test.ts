import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import { createElement } from 'react'
import { RestoreStatusBanner } from '../src/web/features/backup/restore-status-banner.js'
import { BackupPanel } from '../src/web/features/settings/backup-panel.js'
import {
  __resetRestoreOperationForTests,
  __setRestoreStartupReadyForTests
} from '../src/web/hooks/use-restore-operation.js'
import type { RestoreOperation, StartupRecoveryPayload } from '../src/web/services/backup-api.js'
import { appQueryClient } from '../src/web/services/query-client.js'
import { sharedDom } from './utils/dom-harness.js'

let dom: ReturnType<typeof sharedDom>
const globals = globalThis as unknown as Record<string, unknown>
const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realConsoleError = console.error

const BANNER_TEST_IDS = [
  'restore-startup-checking',
  'restore-startup-recovery',
  'restore-startup-blocked',
  'restore-status-unavailable',
  'backup-restore-running',
  'backup-restored',
  'backup-restore-needs-recovery',
  'backup-restore-outcome-unknown',
  'backup-restore-failed'
] as const

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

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

const baseOp: RestoreOperation = {
  operationId: 'op-1',
  stage: 'copying_candidate',
  state: 'running',
  candidateFilename: 'rtwiki-backup-daily',
  preRestoreFilename: null,
  workerState: 'open',
  updatedAt: '2026-12-26T00:00:00.000Z',
  detail: null
}

const startupRecoveryPayload: StartupRecoveryPayload = {
  kind: 'interrupted_restore',
  detail: 'Database swap was interrupted',
  dataDir: 'D:\\Temp\\RTWiki\\data',
  preservedFilename: 'pre-restore-backup'
}

async function actEnvironment(): Promise<{
  act: <T>(cb: () => T | Promise<T>) => Promise<T>
}> {
  const React = await import('react')
  return {
    act: (React as unknown as { act: <T>(cb: () => T | Promise<T>) => Promise<T> }).act
  }
}

async function flush(): Promise<void> {
  const { act } = await actEnvironment()
  await act(async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve()
    await new Promise<void>((r) => setTimeout(r, 0))
  })
}

async function mountTogether(
  restore: Parameters<typeof RestoreStatusBanner>[0]['restore']
): Promise<{ container: HTMLElement; cleanup: () => Promise<void> }> {
  const { act } = await actEnvironment()
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  await act(async () => {
    root.render(
      createElement(
        MantineProvider,
        { env: 'test' },
        createElement(
          'div',
          null,
          createElement(RestoreStatusBanner, { restore }),
          createElement(BackupPanel)
        )
      )
    )
  })
  await flush()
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

function visibleBannerIds(container: HTMLElement): string[] {
  return BANNER_TEST_IDS.filter((id) => container.querySelector(`[data-testid="${id}"]`) !== null)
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
  appQueryClient.clear()
  __resetRestoreOperationForTests()
  dom.window.document.body.innerHTML = ''
  globalThis.fetch = ((input: RequestInfo | URL) => {
    const url = String(input)
    if (url === '/api/backup') return Promise.resolve(jsonResponse(backupOverview()))
    if (url.startsWith('/api/backup/restore/status')) {
      return Promise.resolve(
        jsonResponse({ operation: null, restoreReady: true, bootId: 'test-boot' })
      )
    }
    return Promise.reject(new Error(`unexpected fetch: ${url}`))
  }) as typeof fetch
})

afterEach(() => {
  __resetRestoreOperationForTests()
})

describe('RestoreStatusBanner + BackupPanel single-banner contract', () => {
  const cases: {
    name: string
    restore: Omit<Parameters<typeof RestoreStatusBanner>[0]['restore'], 'retryReadOnlyStatus'>
    expectedBanner: string | null
    hasRetry?: boolean
    hasStaleBadge?: boolean
  }[] = [
    {
      name: 'checking',
      restore: {
        operation: null,
        startupOutcome: 'checking',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'restore-startup-checking',
      hasRetry: false
    },
    {
      name: 'blocked without operation',
      restore: {
        operation: null,
        startupOutcome: 'blocked',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'restore-startup-blocked',
      hasRetry: true
    },
    {
      name: 'blocked in browser mode with retained operation shows stale badge',
      restore: {
        operation: baseOp,
        startupOutcome: 'blocked',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'restore-startup-blocked',
      hasRetry: true,
      hasStaleBadge: true
    },
    {
      name: 'startupRecovery',
      restore: {
        operation: null,
        startupOutcome: 'blocked',
        startupRecovery: startupRecoveryPayload,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'restore-startup-recovery',
      hasRetry: false
    },
    {
      name: 'starting',
      restore: {
        operation: { ...baseOp, state: 'starting', stage: 'accepted' },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-running',
      hasRetry: false
    },
    {
      name: 'running',
      restore: {
        operation: baseOp,
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-running',
      hasRetry: false
    },
    {
      name: 'statusUnavailable on active op',
      restore: {
        operation: baseOp,
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: true,
        reconciling: false
      },
      expectedBanner: 'restore-status-unavailable',
      hasRetry: true
    },
    {
      name: 'succeeded',
      restore: {
        operation: { ...baseOp, state: 'succeeded', stage: 'succeeded' },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restored',
      hasRetry: false
    },
    {
      name: 'needs_recovery',
      restore: {
        operation: {
          ...baseOp,
          state: 'needs_recovery',
          stage: 'needs_recovery',
          detail: 'check disk'
        },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-needs-recovery',
      hasRetry: false
    },
    {
      name: 'outcome-unknown while reconciling hides Retry',
      restore: {
        operation: {
          operationId: 'op-unk',
          stage: 'unknown',
          state: 'outcome-unknown',
          candidateFilename: null,
          preRestoreFilename: null,
          workerState: 'unknown',
          updatedAt: null,
          detail: null
        },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: true
      },
      expectedBanner: 'backup-restore-outcome-unknown',
      hasRetry: false
    },
    {
      name: 'outcome-unknown after reconcile exhaustion shows Retry',
      restore: {
        operation: {
          operationId: 'op-unk',
          stage: 'unknown',
          state: 'outcome-unknown',
          candidateFilename: null,
          preRestoreFilename: null,
          workerState: 'unknown',
          updatedAt: null,
          detail: null
        },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-outcome-unknown',
      hasRetry: true
    },
    {
      name: 'failed with open worker and restoreReady=false shows Retry',
      restore: {
        operation: { ...baseOp, state: 'failed', stage: 'failed', workerState: 'open' },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-failed',
      hasRetry: true
    },
    {
      name: 'failed with reopened worker and restoreReady=true hides Retry',
      restore: {
        operation: { ...baseOp, state: 'failed', stage: 'failed', workerState: 'reopened' },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: true,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-failed',
      hasRetry: false
    },
    {
      name: 'failed with closed worker hides Retry',
      restore: {
        operation: { ...baseOp, state: 'failed', stage: 'failed', workerState: 'closed' },
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: false,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: 'backup-restore-failed',
      hasRetry: false
    },
    {
      name: 'idle ready renders no banner',
      restore: {
        operation: null,
        startupOutcome: 'ready',
        startupRecovery: null,
        restoreReady: true,
        statusUnavailable: false,
        reconciling: false
      },
      expectedBanner: null
    }
  ]

  for (const tc of cases) {
    it(tc.name, async () => {
      const m = await mountTogether({ ...tc.restore, retryReadOnlyStatus: async () => {} })
      try {
        const shown = visibleBannerIds(m.container)
        expect(shown.length).toBeLessThanOrEqual(1)
        if (tc.expectedBanner) {
          expect(shown).toEqual([tc.expectedBanner])
        } else {
          expect(shown).toEqual([])
        }
        if (typeof tc.hasRetry === 'boolean') {
          const banner = tc.expectedBanner
            ? m.container.querySelector(`[data-testid="${tc.expectedBanner}"]`)
            : null
          expect(banner?.textContent?.includes('Retry') ?? false).toBe(tc.hasRetry)
        }
        if (tc.hasStaleBadge) {
          expect(m.container.querySelector('[data-testid="restore-stale-badge"]')).not.toBeNull()
        }
      } finally {
        await m.cleanup()
      }
    })
  }

  it('disables Retry button while reconciling (F11)', async () => {
    const m = await mountTogether({
      operation: baseOp,
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: false,
      statusUnavailable: true,
      reconciling: true,
      retryReadOnlyStatus: async () => {}
    })
    try {
      const btn = m.container.querySelector(
        '[data-testid="restore-status-unavailable"] button'
      ) as HTMLButtonElement | null
      expect(btn).not.toBeNull()
      expect(btn?.disabled).toBe(true)
    } finally {
      await m.cleanup()
    }
  })

  it('shows recovery steps inside startupRecovery alert (F12)', async () => {
    const m = await mountTogether({
      operation: null,
      startupOutcome: 'blocked',
      startupRecovery: startupRecoveryPayload,
      restoreReady: false,
      statusUnavailable: false,
      reconciling: false,
      retryReadOnlyStatus: async () => {}
    })
    try {
      expect(
        m.container.querySelector('[data-testid="restore-recovery-steps"]')?.textContent
      ).toContain('Quit RTWiki')
    } finally {
      await m.cleanup()
    }
  })

  it('shows statusUnavailable warning with Retry on failed op (F11)', async () => {
    const m = await mountTogether({
      operation: { ...baseOp, state: 'failed', stage: 'failed', workerState: 'open' },
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: false,
      statusUnavailable: true,
      reconciling: false,
      retryReadOnlyStatus: async () => {}
    })
    try {
      const shown = visibleBannerIds(m.container)
      expect(shown).toEqual(['restore-status-unavailable'])
      expect(
        m.container.querySelector('[data-testid="restore-status-unavailable"]')?.textContent
      ).toContain('Retry')
    } finally {
      await m.cleanup()
    }
  })

  it('suppresses the BackupPanel refusal alert when restore.start resolves as superseded', async () => {
    let resolvePost!: (res: Response) => void
    const pendingPost = new Promise<Response>((resolve) => {
      resolvePost = resolve
    })
    let postCalled = false
    const overviewWithDaily = {
      ...(backupOverview() as Record<string, unknown>),
      backups: [
        {
          slot: 'daily',
          filename: 'rtwiki-backup-daily',
          path: 'D:\\Temp\\RTWiki\\backups\\rtwiki-backup-daily',
          byteSize: 1024,
          modifiedAt: '2026-12-26T00:00:00.000Z'
        }
      ]
    }
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url === '/api/backup') return Promise.resolve(jsonResponse(overviewWithDaily))
      if (url.startsWith('/api/backup/inspect')) {
        return Promise.resolve(
          jsonResponse({
            ok: true,
            candidate: {
              filename: 'rtwiki-backup-daily',
              byteSize: 1024,
              modifiedAt: '2026-12-26T00:00:00.000Z'
            }
          })
        )
      }
      if (url === '/api/shutdown/token') {
        return Promise.resolve(jsonResponse({ token: 'shutdown-token' }))
      }
      if (url === '/api/backup/restore' && init?.method === 'POST') {
        postCalled = true
        return pendingPost
      }
      if (url.startsWith('/api/backup/restore/status')) {
        return Promise.resolve(
          jsonResponse({ operation: null, restoreReady: true, bootId: 'test-boot' })
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    __setRestoreStartupReadyForTests('test-boot')
    const { act } = await actEnvironment()
    const m = await mountTogether({
      operation: null,
      startupOutcome: 'ready',
      startupRecovery: null,
      restoreReady: true,
      statusUnavailable: false,
      reconciling: false,
      retryReadOnlyStatus: async () => {}
    })
    try {
      const restoreBtn = m.container.querySelector(
        '[data-testid="backup-restore-daily"]'
      ) as HTMLButtonElement | null
      expect(restoreBtn).not.toBeNull()
      await act(async () => {
        restoreBtn?.click()
      })
      await flush()

      const confirmBtn = dom.window.document.body.querySelector(
        '[data-testid="backup-restore-confirm"]'
      ) as HTMLButtonElement | null
      expect(confirmBtn).not.toBeNull()
      await act(async () => {
        confirmBtn?.click()
      })
      await flush()
      expect(postCalled).toBe(true)

      // Supersede the in-flight POST before it resolves with a refusal.
      __resetRestoreOperationForTests()
      await act(async () => {
        resolvePost(jsonResponse({ ok: false, reason: { kind: 'invalid-candidate' } }, 400))
      })
      await flush()

      expect(m.container.querySelector('[data-testid="backup-panel-problem"]')).toBeNull()
    } finally {
      await m.cleanup()
    }
  })
})
