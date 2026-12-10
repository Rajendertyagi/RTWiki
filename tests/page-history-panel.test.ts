import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { PageRevision } from '../src/web/features/page-history/page-history-api.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * DOM render test for the page history panel (B6 follow-up).
 *
 * The panel renders a revision's page type through the registry: a known type
 * gets its icon and label, an unknown string is shown as the raw value so the
 * row stays readable without guessing. This mounts the real component in jsdom
 * with a mocked fetch so the rendered output is exercised, not just the helper.
 */

let dom: ReturnType<typeof sharedDom>
let reactModule: typeof import('react')
let panelModule: typeof import('../src/web/features/page-history/page-history-panel.js')

const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

function revision(
  overrides: Partial<PageRevision> & Pick<PageRevision, 'id' | 'pageType'>
): PageRevision {
  return {
    pageId: 'page-1',
    version: 1,
    title: 'Title',
    content: '',
    parentId: null,
    position: 0,
    searchContent: null,
    childrenSnapshot: null,
    linksSnapshot: null,
    captureKind: 'before_update',
    actor: 'local-client',
    capturedAt: '2026-01-01T00:00:00.000Z',
    createdAt: '2026-01-01T00:00:00.000Z',
    ...overrides
  }
}

async function flush(): Promise<void> {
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
  panelModule = await import('../src/web/features/page-history/page-history-panel.js')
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
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-')) root.removeAttribute(name)
  }
})

describe('PageHistoryPanel (DOM)', () => {
  it('renders icon+label for a known page type and raw string for an unknown one', async () => {
    const revisions: PageRevision[] = [
      revision({ id: 'rev-known', pageType: 'rich', version: 2 }),
      revision({ id: 'rev-unknown', pageType: 'future-type', version: 1 })
    ]

    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : String(input)
      if (url.includes('/revisions')) {
        return new Response(JSON.stringify({ revisions }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' }
        })
      }
      throw new Error(`unexpected fetch ${url}`)
    }) as typeof fetch

    const React = reactModule
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }
    const { MantineProvider } = await import('@mantine/core')
    const { createRoot } = await import('react-dom/client')
    const { PageHistoryPanel } = panelModule

    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)

    try {
      await act(async () => {
        root.render(
          React.createElement(
            MantineProvider,
            { env: 'test' },
            React.createElement(PageHistoryPanel, {
              pageId: 'page-1',
              opened: true,
              onClose: () => {}
            })
          )
        )
      })
      await flush()
      await flush()

      const body = dom.window.document.body
      const text = body.textContent ?? ''

      // Known type: the registry label is rendered and the type icon is present.
      expect(text).toContain('Rich Note')
      expect(body.querySelector('.tabler-icon-file-text')).not.toBeNull()

      // Unknown type: the raw string is rendered as the fallback, not guessed.
      expect(text).toContain('future-type')
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
      globalThis.fetch = realFetch
    }
  })
})
