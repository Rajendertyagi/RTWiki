import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import { appQueryClient, pageQueryKeys } from '../src/web/services/query-client.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The shared TanStack Query page-links hooks behind the right sidebar's
 * backlinks and the status bar's backlinks/outgoing dropdowns.
 *
 * Key behaviours pinned:
 * 1. **Single flight.** Two surfaces mounted for the same page join one in-flight fetch.
 * 2. **Cache only on success.** A remount after a success does not refetch while fresh.
 * 3. **Failure does not poison.** A failed fetch degrades to `[]` and retries on remount
 *    or cache invalidation.
 * 4. **Targeted invalidation.** `pageQueryKeys.links()` refreshes active link consumers
 *    after confirmed page writes without needing a stale-prone `updatedAt` key.
 */

let dom: ReturnType<typeof sharedDom>
let reactModule: typeof import('react')
let linksModule: typeof import('../src/web/features/workspace/use-page-links.js')

const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

let fetchCounts: Record<string, number>
let backlinksShouldFail: boolean

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

async function settle(): Promise<void> {
  const { act } = reactModule as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, 0))
  })
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, 0))
  })
}

interface ProbeProps {
  pageId: string
  probeId: string
}

/** Module-level so React never remounts it between renders. */
function Probe({ pageId, probeId }: ProbeProps): JSX.Element {
  const React = reactModule
  const backlinks = linksModule.useBacklinks(pageId)
  const outgoing = linksModule.useOutgoingLinks(pageId)
  return React.createElement(
    'div',
    null,
    React.createElement(
      'span',
      { 'data-testid': `${probeId}-backlinks` },
      backlinks === null ? 'loading' : backlinks.map((e) => e.title).join(',')
    ),
    React.createElement(
      'span',
      { 'data-testid': `${probeId}-outgoing` },
      outgoing === null ? 'loading' : outgoing.map((e) => e.title).join(',')
    )
  )
}

interface Mount {
  text: (id: string) => string
  cleanup: () => void
}

async function mountProbes(pageId: string, probeIds: string[]): Promise<Mount> {
  const React = reactModule
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  const render = (): JSX.Element =>
    React.createElement(
      React.Fragment,
      null,
      probeIds.map((probeId) => React.createElement(Probe, { key: probeId, pageId, probeId }))
    )

  await act(async () => {
    root.render(render())
  })
  await settle()

  return {
    text: (id) => container.querySelector(`[data-testid="${id}"]`)?.textContent ?? '(missing)',
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

beforeAll(async () => {
  dom = sharedDom()
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number): void => dom.window.clearTimeout(id)
  globals.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
  if (typeof globals.ResizeObserver === 'undefined') {
    globals.ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
  }
  console.error = () => {}
  reactModule = await import('react')
  linksModule = await import('../src/web/features/workspace/use-page-links.js')
})

beforeEach(() => {
  appQueryClient.clear()
  fetchCounts = {}
  backlinksShouldFail = false
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = typeof input === 'string' ? input : String(input)
    fetchCounts[url] = (fetchCounts[url] ?? 0) + 1
    if (url.includes('/backlinks')) {
      if (backlinksShouldFail) return jsonResponse({ error: 'boom' }, 500)
      return jsonResponse({
        backlinks: [{ id: 'src-1', title: 'Linking Page', snippet: null }]
      })
    }
    if (url.includes('/links')) {
      return jsonResponse({ links: [{ id: 'dst-1', title: 'Linked Page', snippet: null }] })
    }
    throw new Error(`unexpected fetch ${url}`)
  }) as typeof fetch
})

afterAll(() => {
  console.error = realConsoleError
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
  globalThis.fetch = realFetch
  appQueryClient.clear()
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-')) root.removeAttribute(name)
  }
})

describe('usePageLinks TanStack Query hooks', () => {
  it('joins concurrent consumers into a single flight per kind', async () => {
    const mounted = await mountProbes('page-dedup', ['a', 'b'])
    try {
      expect(mounted.text('a-backlinks')).toBe('Linking Page')
      expect(mounted.text('b-backlinks')).toBe('Linking Page')
      expect(mounted.text('a-outgoing')).toBe('Linked Page')
      expect(fetchCounts['/api/pages/page-dedup/backlinks']).toBe(1)
      expect(fetchCounts['/api/pages/page-dedup/links']).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })

  it('serves a remount from the cache without refetching', async () => {
    const first = await mountProbes('page-cached', ['a'])
    expect(first.text('a-backlinks')).toBe('Linking Page')
    first.cleanup()

    const second = await mountProbes('page-cached', ['a'])
    try {
      expect(second.text('a-backlinks')).toBe('Linking Page')
      expect(fetchCounts['/api/pages/page-cached/backlinks']).toBe(1)
    } finally {
      second.cleanup()
    }
  })

  it('does not cache a failure: the next mount retries and succeeds', async () => {
    backlinksShouldFail = true
    const first = await mountProbes('page-retry', ['a'])
    // Failure degrades to the empty state, as both surfaces always did.
    expect(first.text('a-backlinks')).toBe('')
    first.cleanup()

    backlinksShouldFail = false
    const second = await mountProbes('page-retry', ['a'])
    try {
      expect(second.text('a-backlinks')).toBe('Linking Page')
      expect(fetchCounts['/api/pages/page-retry/backlinks']).toBe(2)
    } finally {
      second.cleanup()
    }
  })

  it('refetches active link consumers when pageQueryKeys.links() is invalidated', async () => {
    backlinksShouldFail = true
    const mounted = await mountProbes('page-refresh', ['a'])
    try {
      expect(mounted.text('a-backlinks')).toBe('')
      backlinksShouldFail = false
      await appQueryClient.invalidateQueries({ queryKey: pageQueryKeys.links() })
      await settle()
      expect(mounted.text('a-backlinks')).toBe('Linking Page')
      expect(fetchCounts['/api/pages/page-refresh/backlinks']).toBe(2)
    } finally {
      mounted.cleanup()
    }
  })
})
