import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page } from '../src/shared/contracts/pages.js'
import { pageDocumentToSummary } from '../src/shared/schemas/pages.js'
import { SearchInput } from '../src/web/components/search-input.js'
import type { PagesController } from '../src/web/hooks/use-pages-controller.js'
import { usePagesController } from '../src/web/hooks/use-pages-controller.js'
import { __resetConflictsForTests, getConflictRecord } from '../src/web/services/pages-conflict.js'
import { appQueryClient } from '../src/web/services/query-client.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Phase 3 (Search) — controller-level behaviour for the two independent query
 * states. These tests mount the real `usePagesController` hook in jsdom with a
 * mocked `fetch`, so they observe the actual state transitions rather than a
 * dictionary-level imitation of them.
 *
 * The DOM is the process-wide shared one (`utils/dom-harness.ts` explains why)
 * and is never closed. Globals React/Mantine install are restored on teardown.
 */

let dom: ReturnType<typeof sharedDom>
const globals = globalThis as unknown as Record<string, unknown>
const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realConsoleError = console.error

const now = new Date().toISOString()

function page(id: string, title: string, parentId: string | null, position = 0): Page {
  return {
    id,
    title,
    content: '',
    preview: '',
    pageType: 'rich',
    parentId,
    position,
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

const TREE: Page[] = [
  page('root', 'Root', null, 0),
  page('parent', 'Parent', 'root', 0),
  page('child', 'Child Target', 'parent', 0),
  page('sibling', 'Sibling', 'root', 1),
  page('other', 'Other Branch', null, 1)
]
const TREE_SUMMARIES = TREE.map(pageDocumentToSummary)

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { 'Content-Type': 'application/json' }
  })
}

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
}

function deferred<T>(): Deferred<T> {
  let resolveFn: ((value: T) => void) | null = null
  const promise = new Promise<T>((resolve) => {
    resolveFn = resolve
  })
  return {
    promise,
    resolve: (value: T): void => {
      if (resolveFn === null) throw new Error('deferred resolver not initialized')
      resolveFn(value)
    }
  }
}

interface Mounted {
  text: (testId: string) => string
  type: (value: string) => void
  click: (testId: string) => void
  controller: () => PagesController
  cleanup: () => void
}

let reactModule: typeof import('react') | null = null
let capturedController: PagesController | null = null

let harnessDirty = false

/** Module-level so React never remounts it between renders. */
function Harness(): JSX.Element {
  const React = reactModule
  if (!React) throw new Error('React module not loaded')
  const controller = usePagesController({
    isSelectedPageDirty: () => harnessDirty
  })
  capturedController = controller
  return React.createElement(
    'div',
    null,
    React.createElement('span', { 'data-testid': 'global-query' }, controller.searchQuery),
    React.createElement('span', { 'data-testid': 'sidebar-filter' }, controller.sidebarFilter),
    React.createElement(
      'span',
      { 'data-testid': 'all-titles' },
      controller.pages.map((p) => p.title).join('|')
    ),
    React.createElement(SearchInput, {
      value: controller.sidebarFilter,
      onChange: controller.setSidebarFilter
    }),
    React.createElement(
      'button',
      { 'data-testid': 'refresh', onClick: () => controller.refreshPages() },
      'refresh'
    ),
    React.createElement(
      'button',
      {
        'data-testid': 'create',
        onClick: () => {
          void controller.createPage('New Page', 'rich')
        }
      },
      'create'
    )
  )
}

async function mount(): Promise<Mounted> {
  const React = await import('react')
  reactModule = React
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')

  appQueryClient.clear()
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(React.createElement(MantineProvider, null, React.createElement(Harness)))
  })

  const byTestId = (id: string): HTMLElement => {
    const found = dom.window.document.querySelector(`[data-testid="${id}"]`)
    if (!found) throw new Error(`missing element ${id}`)
    return found as HTMLElement
  }

  return {
    text: (id) => byTestId(id).textContent ?? '',
    type: (value) => {
      const input = dom.window.document.querySelector('input')
      if (!input) throw new Error('no search input')
      const setter = Object.getOwnPropertyDescriptor(
        dom.window.HTMLInputElement.prototype,
        'value'
      )?.set
      setter?.call(input, value)
      input.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
    },
    click: (id) => {
      act(() => {
        byTestId(id).dispatchEvent(
          new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })
        )
      })
    },
    controller: () => {
      if (!capturedController) throw new Error('controller not captured')
      return capturedController
    },
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

async function settle(): Promise<void> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, 0))
  })
}

beforeAll(() => {
  dom = sharedDom()
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
})

afterAll(() => {
  globalThis.fetch = realFetch
  globalThis.Event = realEvent
  globalThis.MouseEvent = realMouseEvent
  globalThis.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  console.error = realConsoleError
})

describe('sidebar filter is local and independent of global search', () => {
  it('types without any q request, keeps global state empty, and restores on clear', async () => {
    const urls: string[] = []
    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      urls.push(url)
      return Promise.resolve(jsonResponse({ pages: TREE_SUMMARIES, total: TREE_SUMMARIES.length }))
    }) as typeof fetch

    const mounted = await mount()
    try {
      await settle()
      expect(mounted.text('all-titles')).toBe(TREE.map((p) => p.title).join('|'))

      mounted.type('child')
      await settle()

      // No server query was issued for the sidebar filter.
      expect(urls.some((url) => url.includes('q='))).toBe(false)
      // The global query state is untouched.
      expect(mounted.text('global-query')).toBe('')
      expect(mounted.text('sidebar-filter')).toBe('child')
      // The real collection is unchanged: filtering is a view inside the
      // tree (Phase 5, filterNodes), never a mutation of `pages`.
      expect(mounted.text('all-titles')).toBe(TREE.map((p) => p.title).join('|'))

      const beforeClear = urls.length
      mounted.type('')
      await settle()

      expect(urls.length).toBe(beforeClear)
      expect(urls.some((url) => url.includes('q='))).toBe(false)
      expect(mounted.text('sidebar-filter')).toBe('')
      expect(mounted.text('all-titles')).toBe(TREE.map((p) => p.title).join('|'))
    } finally {
      mounted.cleanup()
    }
  })
})

describe('sequence tokens protect a newly created page', () => {
  it('a stale in-flight list response cannot erase a just-created page', async () => {
    const newPage = page('new', 'New Page', null, 0)
    const listDeferreds: Array<Deferred<Response>> = []

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url === '/api/pages') {
        return Promise.resolve(jsonResponse({ page: newPage }))
      }
      if (url.startsWith('/api/pages')) {
        const d = deferred<Response>()
        listDeferreds.push(d)
        return d.promise
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    const mounted = await mount()
    try {
      // Initial load is in flight (deferred #1).
      expect(listDeferreds.length).toBeGreaterThanOrEqual(1)

      // A newer refresh starts (deferred #2).
      mounted.click('refresh')
      await settle()
      expect(listDeferreds.length).toBeGreaterThanOrEqual(2)

      // Create resolves immediately and inserts the page locally.
      mounted.click('create')
      await settle()
      expect(mounted.text('all-titles')).toContain('New Page')

      // The OLDER list resolves with a snapshot that lacks the new page.
      listDeferreds[0]?.resolve(
        jsonResponse({ pages: TREE_SUMMARIES, total: TREE_SUMMARIES.length })
      )
      await settle()
      expect(mounted.text('all-titles')).toContain('New Page')

      // The NEWEST list resolves with the authoritative snapshot including it.
      listDeferreds[1]?.resolve(
        jsonResponse({
          pages: [pageDocumentToSummary(newPage), ...TREE_SUMMARIES],
          total: TREE_SUMMARIES.length + 1
        })
      )
      await settle()
      expect(mounted.text('all-titles')).toContain('New Page')
    } finally {
      mounted.cleanup()
    }
  })
})

describe('dirty-safe reconciliation and deletion confirmation', () => {
  it('never clears selectedPage when absent from filtered search results', async () => {
    harnessDirty = false
    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      const matched = TREE.find((p) => url === `/api/pages/${p.id}`)
      if (matched) {
        return Promise.resolve(jsonResponse({ page: matched }))
      }
      if (url.includes('q=other')) {
        return Promise.resolve(jsonResponse({ pages: [TREE_SUMMARIES[4]], total: 1 }))
      }
      return Promise.resolve(jsonResponse({ pages: TREE_SUMMARIES, total: TREE_SUMMARIES.length }))
    }) as typeof fetch

    const mounted = await mount()
    try {
      await settle()
      const { act } = reactModule as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      await act(async () => {
        mounted.controller().selectPage('root')
      })
      await settle()
      expect(mounted.controller().selectedPage?.id).toBe('root')

      await act(async () => {
        mounted.controller().setSearchQuery('other')
      })
      await new Promise<void>((r) => setTimeout(r, 350))
      await settle()

      // Selected page is absent from filtered results, yet remains mounted.
      expect(mounted.controller().selectedPage?.id).toBe('root')
    } finally {
      mounted.cleanup()
    }
  })

  it('keeps dirty selectedPage mounted and records a conflict when a newer server version arrives', async () => {
    __resetConflictsForTests()
    harnessDirty = true
    globalThis.fetch = ((input: RequestInfo | URL) => {
      const url = String(input)
      const matched = TREE.find((p) => url === `/api/pages/${p.id}`)
      if (matched) {
        return Promise.resolve(jsonResponse({ page: matched }))
      }
      return Promise.resolve(jsonResponse({ pages: TREE_SUMMARIES, total: TREE_SUMMARIES.length }))
    }) as typeof fetch

    const mounted = await mount()
    try {
      await settle()
      const { act } = reactModule as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      await act(async () => {
        mounted.controller().selectPage('root')
      })
      await settle()
      expect(mounted.controller().selectedPage?.version).toBe(1)

      await act(async () => {
        mounted
          .controller()
          .applyServerPage({ ...TREE[0], version: 2, content: 'from quick-edit' }, 'quick-edit')
      })
      await settle()

      expect(mounted.controller().selectedPage?.version).toBe(1)
      expect(getConflictRecord('root', 'main')).not.toBeNull()
    } finally {
      harnessDirty = false
      __resetConflictsForTests()
      mounted.cleanup()
    }
  })
})
