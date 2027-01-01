import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import { BackupPanel } from '../src/web/features/settings/backup-panel.js'
import {
  __resetRestoreOperationForTests,
  __setRestoreStartupReadyForTests
} from '../src/web/hooks/use-restore-operation.js'
import { appQueryClient } from '../src/web/services/query-client.js'
import { sharedDom } from './utils/dom-harness.js'

let dom: ReturnType<typeof sharedDom>
const globals = globalThis as unknown as Record<string, unknown>
const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realRaf = globals.requestAnimationFrame
const realCancelRaf = globals.cancelAnimationFrame

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

const BASE_OVERVIEW = {
  settings: {
    slots: {
      daily: { enabled: true, intervalHours: 24, lastRunAt: '2026-12-20T10:00:00.000Z' },
      weekly: { enabled: false, intervalHours: 168, lastRunAt: null },
      monthly: { enabled: false, intervalHours: 720, lastRunAt: null }
    }
  },
  backups: [
    {
      slot: 'daily',
      filename: 'rtwiki-daily.sqlite',
      path: 'backups/rtwiki-daily.sqlite',
      byteSize: 4096,
      modifiedAt: '2026-12-20T10:00:00.000Z'
    }
  ],
  due: [],
  filenames: {
    daily: 'rtwiki-daily.sqlite',
    weekly: 'rtwiki-weekly.sqlite',
    monthly: 'rtwiki-monthly.sqlite'
  },
  prePreset: [
    {
      filename: 'rtwiki.pre-preset-20261221.sqlite',
      path: 'backups/rtwiki.pre-preset-20261221.sqlite',
      byteSize: 8192,
      modifiedAt: '2026-12-21T12:00:00.000Z'
    },
    {
      filename: 'rtwiki.pre-preset-unknown-time.sqlite',
      path: 'backups/rtwiki.pre-preset-unknown-time.sqlite',
      byteSize: 2048,
      modifiedAt: null
    }
  ]
}

async function mountPanel() {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  await act(async () => {
    root.render(React.createElement(MantineProvider, null, React.createElement(BackupPanel)))
  })
  await act(async () => {
    await new Promise<void>((r) => setTimeout(r, 20))
  })
  return {
    query: (testId: string) =>
      dom.window.document.querySelector(`[data-testid="${testId}"]`) as HTMLElement | null,
    click: async (testId: string) => {
      const el = dom.window.document.querySelector(
        `[data-testid="${testId}"]`
      ) as HTMLElement | null
      if (!el) throw new Error(`missing element ${testId}`)
      await act(async () => {
        el.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }))
        await new Promise<void>((r) => setTimeout(r, 20))
      })
    },
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

beforeAll(() => {
  dom = sharedDom()
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0)
  globals.cancelAnimationFrame = (id: number) => clearTimeout(id)
  __resetRestoreOperationForTests()
  __setRestoreStartupReadyForTests()
})

beforeEach(() => {
  appQueryClient.clear()
})
afterAll(() => {
  globalThis.fetch = realFetch
  globalThis.Event = realEvent
  globalThis.MouseEvent = realMouseEvent
  globalThis.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  globals.requestAnimationFrame = realRaf
  globals.cancelAnimationFrame = realCancelRaf
  __resetRestoreOperationForTests()
})

describe('BackupPanel pre-preset snapshots (A6)', () => {
  it('renders overview.prePreset rows, handles modifiedAt: null, and inspects on Restore', async () => {
    const inspected: string[] = []
    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      if (url.includes('/api/backup/inspect')) {
        const parsed = new URL(url, 'http://localhost')
        const filename = parsed.searchParams.get('file') ?? ''
        inspected.push(filename)
        return Promise.resolve(
          jsonResponse({
            ok: true,
            candidate: {
              path: `backups/${filename}`,
              byteSize: 2048,
              modifiedAt: '2026-12-21T12:00:00.000Z'
            }
          })
        )
      }
      if (url.includes('/api/backup/restore/status')) {
        return Promise.resolve(
          jsonResponse({
            restoreReady: true,
            workerState: 'idle',
            operation: null
          })
        )
      }
      if (url === '/api/backup') {
        return Promise.resolve(jsonResponse(BASE_OVERVIEW))
      }
      return Promise.resolve(jsonResponse({}))
    }) as typeof fetch

    const mounted = await mountPanel()
    try {
      const section = mounted.query('backup-pre-preset-section')
      expect(section).not.toBeNull()

      const datedRow = mounted.query('backup-pre-preset-row-rtwiki.pre-preset-20261221.sqlite')
      expect(datedRow?.textContent).toContain('rtwiki.pre-preset-20261221.sqlite')

      const nullDateRow = mounted.query(
        'backup-pre-preset-row-rtwiki.pre-preset-unknown-time.sqlite'
      )
      expect(nullDateRow?.textContent).toContain('—')
      expect(nullDateRow?.textContent).toContain('rtwiki.pre-preset-unknown-time.sqlite')

      await mounted.click('backup-pre-preset-restore-rtwiki.pre-preset-unknown-time.sqlite')
      expect(inspected).toEqual(['rtwiki.pre-preset-unknown-time.sqlite'])
    } finally {
      mounted.cleanup()
    }
  })

  it('omits the pre-preset section when overview.prePreset is empty', async () => {
    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      if (url.includes('/api/backup/restore/status')) {
        return Promise.resolve(
          jsonResponse({
            restoreReady: true,
            workerState: 'idle',
            operation: null
          })
        )
      }
      if (url === '/api/backup') {
        return Promise.resolve(jsonResponse({ ...BASE_OVERVIEW, prePreset: [] }))
      }
      return Promise.resolve(jsonResponse({}))
    }) as typeof fetch

    const mounted = await mountPanel()
    try {
      expect(mounted.query('backup-pre-preset-section')).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })
})
