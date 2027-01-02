import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page } from '../src/shared/contracts/pages.js'
import { pageDocumentToSummary } from '../src/shared/schemas/pages.js'
import type { PagesController } from '../src/web/hooks/use-pages-controller.js'
import { usePagesController } from '../src/web/hooks/use-pages-controller.js'
import { appQueryClient } from '../src/web/services/query-client.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Flush-gate ordering in `usePagesController`.
 *
 * The gate must run BEFORE the creation API call, not only before
 * `setSelectedPage`: a refusal after the API call left an orphan page in
 * the tree, created but never selected, while the user stayed put. These
 * tests mount the real hook with a refusing gate and a counting `fetch`,
 * and assert no creation request is issued at all. A positive control
 * (gate passes) proves the harness can create and select, so the refusal
 * assertions cannot pass vacuously.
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

function page(id: string, title: string, parentId: string | null): Page {
  return {
    id,
    title,
    content: '',
    preview: '',
    pageType: 'rich',
    parentId,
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

const PARENT = page('parent', 'Parent', null)
const CREATED = page('created', 'Created', 'parent')
const OTHER = page('other', 'Other', null)

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { 'Content-Type': 'application/json' }
  })
}

let reactModule: typeof import('react') | null = null
let capturedController: PagesController | null = null
let gateAllows = false
let createPosts = 0
let duplicatePosts = 0

/** Module-level so React never remounts it between renders. */
function Harness(): JSX.Element {
  const React = reactModule
  if (!React) throw new Error('React module not loaded')
  const controller = usePagesController({
    flushBeforeNavigate: () => Promise.resolve(gateAllows)
  })
  capturedController = controller
  return React.createElement(
    'div',
    null,
    React.createElement(
      'span',
      { 'data-testid': 'titles' },
      controller.pages.map((p) => p.title).join('|')
    ),
    React.createElement(
      'span',
      { 'data-testid': 'selected' },
      controller.selectedPage?.id ?? 'none'
    )
  )
}

interface Mounted {
  titles: () => string
  selected: () => string
  controller: () => PagesController
  cleanup: () => void
}

async function settle(): Promise<void> {
  const React = reactModule
  if (!React) throw new Error('React not loaded')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, 0))
  })
}

async function mount(): Promise<Mounted> {
  const React = await import('react')
  reactModule = React
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { createRoot } = await import('react-dom/client')

  appQueryClient.clear()
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  await act(async () => {
    root.render(React.createElement(Harness))
  })
  await settle()

  const byTestId = (id: string): string =>
    dom.window.document.querySelector(`[data-testid="${id}"]`)?.textContent ?? '(missing)'

  return {
    titles: () => byTestId('titles'),
    selected: () => byTestId('selected'),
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

async function call<T>(fn: () => Promise<T>): Promise<T> {
  const React = reactModule
  if (!React) throw new Error('React not loaded')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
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
  console.error = () => {}
})

afterAll(() => {
  globalThis.fetch = realFetch
  globalThis.Event = realEvent
  globalThis.MouseEvent = realMouseEvent
  globalThis.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  console.error = realConsoleError
})

describe('flush gate runs before creation (no orphan on refusal)', () => {
  it('refusing gate: createChild issues no create request and selects nothing', async () => {
    gateAllows = false
    createPosts = 0
    duplicatePosts = 0
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url === '/api/pages') {
        createPosts += 1
        return Promise.resolve(jsonResponse({ page: CREATED }))
      }
      if (url.startsWith('/api/pages')) {
        return Promise.resolve(jsonResponse({ pages: [pageDocumentToSummary(PARENT)], total: 1 }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    const mounted = await mount()
    try {
      expect(mounted.titles()).toBe('Parent')
      await call(() => mounted.controller().createChild('parent'))
      expect(createPosts).toBe(0)
      expect(mounted.titles()).toBe('Parent')
      expect(mounted.selected()).toBe('none')
    } finally {
      mounted.cleanup()
    }
  })

  it('refusing gate: createPage returns null and issues no create request', async () => {
    gateAllows = false
    createPosts = 0
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url === '/api/pages') {
        createPosts += 1
        return Promise.resolve(jsonResponse({ page: CREATED }))
      }
      if (url.startsWith('/api/pages')) {
        return Promise.resolve(jsonResponse({ pages: [pageDocumentToSummary(PARENT)], total: 1 }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    const mounted = await mount()
    try {
      const result = await call(() => mounted.controller().createPage('New', 'rich'))
      expect(result).toBeNull()
      expect(createPosts).toBe(0)
      expect(mounted.titles()).toBe('Parent')
    } finally {
      mounted.cleanup()
    }
  })

  it('refusing gate: duplicatePage returns null and issues no duplicate request', async () => {
    gateAllows = false
    duplicatePosts = 0
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url.includes('/duplicate')) {
        duplicatePosts += 1
        return Promise.resolve(jsonResponse({ page: CREATED }))
      }
      if (url.startsWith('/api/pages')) {
        return Promise.resolve(jsonResponse({ pages: [pageDocumentToSummary(PARENT)], total: 1 }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    const mounted = await mount()
    try {
      const result = await call(() => mounted.controller().duplicatePage('parent'))
      expect(result).toBeNull()
      expect(duplicatePosts).toBe(0)
      expect(mounted.titles()).toBe('Parent')
    } finally {
      mounted.cleanup()
    }
  })

  it('passing gate: createChild creates and selects (positive control)', async () => {
    gateAllows = true
    createPosts = 0
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url === '/api/pages') {
        createPosts += 1
        return Promise.resolve(jsonResponse({ page: CREATED }))
      }
      if (url.startsWith('/api/pages')) {
        return Promise.resolve(jsonResponse({ pages: [pageDocumentToSummary(PARENT)], total: 1 }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    const mounted = await mount()
    try {
      await call(() => mounted.controller().createChild('parent'))
      expect(createPosts).toBe(1)
      expect(mounted.titles()).toContain('Created')
      expect(mounted.selected()).toBe('created')
    } finally {
      mounted.cleanup()
    }
  })

  it('refusing gate: movePagesBatch returns false, issues no request, and leaves mutationStatus idle', async () => {
    gateAllows = false
    let batchMovePosts = 0
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url === '/api/pages/batch-move') {
        batchMovePosts += 1
        return Promise.resolve(jsonResponse({ movedIds: ['parent'], total: 1 }))
      }
      if (url.startsWith('/api/pages')) {
        return Promise.resolve(jsonResponse({ pages: [pageDocumentToSummary(PARENT)], total: 1 }))
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch

    const mounted = await mount()
    try {
      const result = await call(() =>
        mounted.controller().movePagesBatch([{ id: 'parent', newParentId: null, newPosition: 0 }], {
          preserveSubtrees: false
        })
      )
      expect(result).toBe(false)
      expect(batchMovePosts).toBe(0)
      expect(mounted.controller().mutationStatus).toBe('idle')
    } finally {
      mounted.cleanup()
    }
  })
})

/**
 * `deletePages` returns the ids the server ACTUALLY trashed, not the raw
 * request: the server skips unknown/already-trashed ids, and the open page
 * must be cleared (and tabs closed by the caller) only for a page that was
 * really trashed. A skipped open page stays open.
 */
describe('deletePages returns the server-trashed ids', () => {
  interface FetchCounters {
    batchPosts: number
    listGets: number
  }

  function installFetch(trashedIds: string[], failBatch: boolean): FetchCounters {
    const counters: FetchCounters = { batchPosts: 0, listGets: 0 }
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'POST' && url === '/api/pages/batch-delete') {
        counters.batchPosts += 1
        if (failBatch) {
          return Promise.resolve(
            new Response(JSON.stringify({ error: 'boom' }), {
              status: 500,
              headers: { 'Content-Type': 'application/json' }
            })
          )
        }
        return Promise.resolve(jsonResponse({ trashedIds, total: trashedIds.length }))
      }
      if (url === '/api/pages/parent') {
        return Promise.resolve(jsonResponse({ page: PARENT }))
      }
      if (url === '/api/pages/other') {
        return Promise.resolve(jsonResponse({ page: OTHER }))
      }
      if (url.startsWith('/api/pages')) {
        counters.listGets += 1
        return Promise.resolve(
          jsonResponse({
            pages: [pageDocumentToSummary(PARENT), pageDocumentToSummary(OTHER)],
            total: 2
          })
        )
      }
      return Promise.reject(new Error(`unexpected fetch: ${url}`))
    }) as typeof fetch
    return counters
  }

  async function selectParent(mounted: {
    controller: () => PagesController
    selected: () => string
  }): Promise<void> {
    await call(async () => {
      mounted.controller().selectPage('parent')
    })
    await settle()
    expect(mounted.selected()).toBe('parent')
  }

  it('returns only the trashed ids and keeps the open page when the server skipped it', async () => {
    // 'parent' is requested but the server skips it (e.g. already trashed
    // elsewhere): only 'other' comes back, and the open page must NOT clear.
    const counters = installFetch(['other'], false)
    const mounted = await mount()
    try {
      await selectParent(mounted)
      const getsBefore = counters.listGets
      const result = await call(() => mounted.controller().deletePages(['parent', 'other']))
      expect(result).toEqual(['other'])
      expect(counters.batchPosts).toBe(1)
      expect(mounted.selected()).toBe('parent')
      // Exactly one authoritative refresh on the success path.
      expect(counters.listGets).toBe(getsBefore + 1)
    } finally {
      mounted.cleanup()
    }
  })

  it('clears the open page when it is among the trashed ids', async () => {
    const counters = installFetch(['parent', 'other'], false)
    const mounted = await mount()
    try {
      await selectParent(mounted)
      const getsBefore = counters.listGets
      const result = await call(() => mounted.controller().deletePages(['parent', 'other']))
      expect(result).toEqual(['parent', 'other'])
      expect(mounted.selected()).toBe('none')
      expect(counters.listGets).toBe(getsBefore + 1)
    } finally {
      mounted.cleanup()
    }
  })

  it('returns null on failure and leaves the open page selected', async () => {
    installFetch([], true)
    const mounted = await mount()
    try {
      await selectParent(mounted)
      const result = await call(() => mounted.controller().deletePages(['parent', 'other']))
      expect(result).toBeNull()
      expect(mounted.selected()).toBe('parent')
    } finally {
      mounted.cleanup()
    }
  })
})
