import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page, PageSummary } from '../src/shared/contracts/pages.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Finding 1 regression: after a confirmed import, the committed pages must be
 * inserted into the controller's local list and the first page must become
 * selectable immediately (before any async refetch resolves).
 */

let dom: ReturnType<typeof sharedDom>
let controllerModule: typeof import('../src/web/hooks/use-pages-controller.js')
let preexistingRootDataAttrs: string[] = []
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realFetch = globalThis.fetch

function makePage(id: string, title: string): Page {
  const now = new Date().toISOString()
  return {
    id,
    title,
    content: '',
    preview: '',
    pageType: 'markdown',
    parentId: null,
    position: 0,
    createdAt: now,
    updatedAt: now,
    deletedAt: null,
    version: 1,
    icon: null,
    color: null,
    isTemplate: false,
    isSnippet: false
  }
}

interface Harness {
  getPages: () => PageSummary[]
  getSelected: () => Page | null
  insertPages: (pages: Page[]) => void
  selectPage: (id: string | null) => void
  /** Runs `fn` inside React act so state updates flush before assertions. */
  act: (fn: () => void | Promise<void>) => Promise<void>
  /** Direct controller access for tests that must batch calls in one act. */
  getController: () => Controller
  cleanup: () => void
}

type Controller = ReturnType<
  typeof import('../src/web/hooks/use-pages-controller.js').usePagesController
>

let currentController: Controller | null = null
let probeCreateElement: typeof import('react').createElement | null = null

function Probe(): JSX.Element {
  // controllerModule is loaded in beforeAll; tests call mountHarness after that.
  const { usePagesController } = controllerModule
  currentController = usePagesController()
  return probeCreateElement?.('div') as JSX.Element
}

async function mountHarness(): Promise<Harness> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  currentController = null
  probeCreateElement = React.createElement

  await act(async () => {
    root.render(React.createElement(Probe))
  })
  // Flush the initial loadPages effect.
  await act(async () => {
    await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 0))
  })

  return {
    getPages: () => currentController?.pages ?? [],
    getSelected: () => currentController?.selectedPage ?? null,
    insertPages: (pages) => {
      void act(() => {
        currentController?.insertPages(pages)
      })
    },
    selectPage: (id) => {
      void act(() => {
        currentController?.selectPage(id)
      })
    },
    act: (fn) => act(fn),
    getController: () => {
      if (!currentController) throw new Error('Controller not mounted')
      return currentController
    },
    cleanup: () => {
      void act(() => {
        root.unmount()
      })
      container.remove()
      currentController = null
    }
  }
}

beforeAll(async () => {
  dom = sharedDom()
  preexistingRootDataAttrs = dom.window.document.documentElement
    .getAttributeNames()
    .filter((name) => name.startsWith('data-'))

  const globals = globalThis as unknown as Record<string, unknown>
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
  globals.fetch = async () =>
    new Response(JSON.stringify({ pages: [], total: 0 }), {
      status: 200,
      headers: { 'content-type': 'application/json' }
    })
  console.error = () => {}
  controllerModule = await import('../src/web/hooks/use-pages-controller.js')
})

afterAll(() => {
  console.error = realConsoleError
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.navigator = realNavigator
  globals.fetch = realFetch
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-') && !preexistingRootDataAttrs.includes(name)) {
      root.removeAttribute(name)
    }
  }
})

describe('import confirm controller integration', () => {
  it('inserted imported pages appear in the tree and the first is selectable immediately', async () => {
    const harness = await mountHarness()
    try {
      const imported = [makePage('imp-1', 'Imported One'), makePage('imp-2', 'Imported Two')]
      const controller = harness.getController()

      // One act matters: insertPages updates pagesRef.current synchronously but
      // the React `pages` state (and the closure selectPage would read if it used
      // pages.find instead of pagesRef.current.find) only commits after re-render.
      // Two separate acts would let a re-render between them, masking a regression
      // where selectPage ignores the synchronous ref mirror. Batching both calls
      // in the same act proves the Finding 1 fix: selection resolves immediately
      // from pagesRef.current, before any re-render.
      await harness.act(() => {
        controller.insertPages(imported)
        controller.selectPage('imp-1')
      })

      expect(harness.getPages().some((p) => p.id === 'imp-1')).toBe(true)
      expect(harness.getPages().some((p) => p.id === 'imp-2')).toBe(true)
      expect(harness.getSelected()?.id).toBe('imp-1')
    } finally {
      harness.cleanup()
    }
  })
})
