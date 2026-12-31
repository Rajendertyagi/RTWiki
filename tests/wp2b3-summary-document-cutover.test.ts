import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import type { PageDocument, PageSummary } from '@rtwiki/shared/contracts/pages'
import { QueryClientProvider } from '@tanstack/react-query'
import { pageDocumentToSummary } from '../src/shared/schemas/pages.js'
import { sortPagesByRecentlyUpdated } from '../src/web/features/dashboard/dashboard.js'
import {
  MAX_INCLUDE_DEPTH,
  resolveInclude
} from '../src/web/features/rich-editor/blocks/include-resolution.js'
import { useSnippetDocuments } from '../src/web/features/snippets/use-snippet-documents.js'
import { mergeSummariesPreservingNewer } from '../src/web/hooks/pages-controller-reconcile.js'
import type { PagesController } from '../src/web/hooks/use-pages-controller.js'
import { usePagesController } from '../src/web/hooks/use-pages-controller.js'
import { ApiError } from '../src/web/services/http.js'
import {
  __resetLifecycleFenceForTests,
  beginRestoreFence,
  completeRestoreFence,
  getLifecycleGeneration,
  isRestoreBlocked,
  isRestoreExemptUrl,
  onRestoreFenceReleased,
  releaseRestoreBlock
} from '../src/web/services/lifecycle-fence.js'
import * as api from '../src/web/services/pages-api.js'
import { __resetConflictsForTests, getConflictRecord } from '../src/web/services/pages-conflict.js'
import {
  __resetKnownSummaryVersionsForTests,
  appQueryClient,
  pageDocumentQueryOptions,
  pageQueryKeys,
  reconcileDocumentCacheWithSummaries,
  setPageDocumentCache
} from '../src/web/services/query-client.js'
import { sharedDom } from './utils/dom-harness.js'

const realFetch = globalThis.fetch
const now = '2026-12-30T12:00:00.000Z'

function makeDoc(id: string, overrides: Partial<PageDocument> = {}): PageDocument {
  return {
    id,
    title: 'Sample Page',
    content: '# Hello\n\nBody text.',
    preview: 'Hello Body text.',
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
    isSnippet: false,
    ...overrides
  }
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' }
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
    resolve: (v: T) => {
      if (!resolveFn) throw new Error('deferred not initialized')
      resolveFn(v)
    }
  }
}

beforeEach(() => {
  __resetLifecycleFenceForTests()
  __resetKnownSummaryVersionsForTests(appQueryClient)
  api.__resetPageVersionsForTests()
  __resetConflictsForTests()
  appQueryClient.clear()
})

afterEach(() => {
  globalThis.fetch = realFetch
  __resetLifecycleFenceForTests()
})

describe('WP-2-B3: Summary/Document isolation & monotonic TanStack Query cache', () => {
  it('listPages and listTreePages never seed observedVersions (only getPage/mutations do)', async () => {
    const id = 'a1000000-0000-4000-8000-000000000001'
    const doc = makeDoc(id, { version: 3 })
    const summary: PageSummary = pageDocumentToSummary(doc)
    let fetchCount = 0

    globalThis.fetch = (async (input: RequestInfo | URL) => {
      fetchCount += 1
      const url = String(input)
      if (url === '/api/pages' || url === '/api/pages/tree' || url.startsWith('/api/pages?')) {
        return jsonResponse({ pages: [summary], total: 1 })
      }
      if (url === `/api/pages/${id}`) {
        return jsonResponse({ page: doc })
      }
      throw new Error(`unexpected fetch: ${url}`)
    }) as typeof fetch

    await api.listTreePages()
    await api.listPages(undefined)
    const countAfterLists = fetchCount

    // Without getPage or explicit version, updatePage must refuse before hitting the network.
    await expect(api.updatePage(id, { title: 'Blind' })).rejects.toThrow(/version is unknown/i)
    expect(fetchCount).toBe(countAfterLists)

    // After getPage(id), observedVersions is seeded and PATCH carries version: 3.
    await api.getPage(id)
    let sentVersion: number | undefined
    globalThis.fetch = (async (_input: RequestInfo | URL, init?: RequestInit) => {
      sentVersion = (JSON.parse(String(init?.body)) as { version?: number }).version
      return jsonResponse({ page: makeDoc(id, { version: 4, title: 'Updated' }) })
    }) as typeof fetch
    const saved = await api.updatePage(id, { title: 'Updated' })
    expect(sentVersion).toBe(3)
    expect(saved.version).toBe(4)
  })

  it('setPageDocumentCache and pageDocumentQueryOptions reject stale older versions', async () => {
    const id = 'a1000000-0000-4000-8000-000000000002'
    const v5 = makeDoc(id, { version: 5, title: 'Newer v5' })
    const v3 = makeDoc(id, { version: 3, title: 'Stale v3' })

    expect(setPageDocumentCache(appQueryClient, v5)).toBe(true)
    expect(setPageDocumentCache(appQueryClient, v3)).toBe(false)
    expect(appQueryClient.getQueryData<PageDocument>(pageQueryKeys.document(id))?.version).toBe(5)

    // Even if a background query fetch returns v3, pageDocumentQueryOptions keeps v5.
    globalThis.fetch = (async () => jsonResponse({ page: v3 })) as unknown as typeof fetch
    const fetched = await appQueryClient.fetchQuery({
      ...pageDocumentQueryOptions(id, appQueryClient),
      staleTime: 0
    })
    expect(fetched.version).toBe(5)
    expect(fetched.title).toBe('Newer v5')
  })

  it('setPageDocumentCache rejects writes whose lifecycle generation is superseded', () => {
    const id = 'a1000000-0000-4000-8000-000000000003'
    const genBefore = getLifecycleGeneration()
    beginRestoreFence()
    completeRestoreFence()

    expect(setPageDocumentCache(appQueryClient, makeDoc(id, { version: 2 }), genBefore)).toBe(false)
    expect(appQueryClient.getQueryData(pageQueryKeys.document(id))).toBeUndefined()
  })
})

describe('WP-2-B3: Restore lifecycle fence (pre-start block & generation fencing)', () => {
  it('blocks reads and writes before restore starts and clears caches/versions', async () => {
    const id = 'b1000000-0000-4000-8000-000000000001'
    const doc = makeDoc(id, { version: 2 })
    setPageDocumentCache(appQueryClient, doc)
    api.observeServerPage(doc)

    let fetchCalls = 0
    globalThis.fetch = (async () => {
      fetchCalls += 1
      return jsonResponse({ page: doc })
    }) as unknown as typeof fetch

    beginRestoreFence()
    expect(isRestoreBlocked()).toBe(true)
    expect(appQueryClient.getQueryData(pageQueryKeys.document(id))).toBeUndefined()

    await expect(api.listTreePages()).rejects.toMatchObject({
      name: 'ApiError',
      code: 'restore_in_progress',
      retryable: false
    })
    await expect(api.getPage(id)).rejects.toMatchObject({
      name: 'ApiError',
      code: 'restore_in_progress',
      retryable: false
    })
    await expect(api.updatePage(id, { title: 'Blocked', version: 2 })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'restore_in_progress',
      retryable: false
    })
    await expect(api.createPage({ title: 'Blocked', pageType: 'rich' })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'restore_in_progress',
      retryable: false
    })
    expect(fetchCalls).toBe(0)

    // Restore-exempt endpoints stay callable while blocked.
    expect(isRestoreExemptUrl('/api/backups/restore/status')).toBe(true)
    expect(isRestoreExemptUrl('/api/health')).toBe(true)
    expect(isRestoreExemptUrl('/api/diagnostics/events')).toBe(true)
    expect(isRestoreExemptUrl('/api/pages/tree')).toBe(false)

    completeRestoreFence()
    expect(isRestoreBlocked()).toBe(false)

    // Observed version was cleared on restore, so blind update without explicit version still fails.
    await expect(api.updatePage(id, { title: 'Post-restore' })).rejects.toThrow(
      /version is unknown/i
    )
  })

  it('fences in-flight reads and mutations that settle after restoration begins', async () => {
    const id = 'b1000000-0000-4000-8000-000000000002'
    const docV1 = makeDoc(id, { version: 1 })
    const docV2 = makeDoc(id, { version: 2, title: 'Pre-restore mutation' })
    const readDeferred = deferred<Response>()
    const writeDeferred = deferred<Response>()

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const method = init?.method ?? 'GET'
      if (method === 'GET' && String(input) === `/api/pages/${id}`) return readDeferred.promise
      if (method === 'PATCH' && String(input) === `/api/pages/${id}`) return writeDeferred.promise
      throw new Error(`unexpected ${method} ${String(input)}`)
    }) as typeof fetch

    // Start both a read and a mutation BEFORE restoration begins.
    const inFlightRead = api.getPage(id)
    const inFlightWrite = api.updatePage(id, { title: 'Pre-restore mutation', version: 1 })

    // Restoration starts while both requests are in flight.
    beginRestoreFence()

    // Now the pre-restore server responses arrive late.
    readDeferred.resolve(jsonResponse({ page: docV1 }))
    writeDeferred.resolve(jsonResponse({ page: docV2 }))

    const [readResult, writeResult] = await Promise.allSettled([inFlightRead, inFlightWrite])
    expect(readResult.status).toBe('rejected')
    expect(writeResult.status).toBe('rejected')
    if (readResult.status === 'rejected') {
      expect(readResult.reason).toBeInstanceOf(ApiError)
      expect((readResult.reason as ApiError).code).toBe('lifecycle_fenced')
    }
    if (writeResult.status === 'rejected') {
      expect(writeResult.reason).toBeInstanceOf(ApiError)
      expect((writeResult.reason as ApiError).code).toBe('lifecycle_fenced')
    }

    // Neither stale response polluted observedVersions or TanStack Query cache.
    releaseRestoreBlock()
    expect(appQueryClient.getQueryData(pageQueryKeys.document(id))).toBeUndefined()
    await expect(api.updatePage(id, { title: 'After fence' })).rejects.toThrow(
      /version is unknown/i
    )
  })

  it('fences a late 409 response after restoration begins without latching a transport conflict', async () => {
    const id = 'b1000000-0000-4000-8000-000000000003'
    const writeDeferred = deferred<Response>()

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      if ((init?.method ?? 'GET') === 'PATCH' && String(input) === `/api/pages/${id}`) {
        return writeDeferred.promise
      }
      throw new Error(`unexpected ${String(input)}`)
    }) as typeof fetch

    const inFlightWrite = api.updatePage(id, { title: 'Pre-restore 409', version: 1 })
    beginRestoreFence()
    writeDeferred.resolve(jsonResponse({ code: 'version_conflict', error: 'Conflict' }, 409))

    await expect(inFlightWrite).rejects.toMatchObject({
      name: 'ApiError',
      code: 'lifecycle_fenced'
    })
    expect(api.isPageConflicted(id)).toBe(false)
    releaseRestoreBlock()
  })
})

describe('WP-2-B3: Async includes (Rich + Markdown) & snippet document hydration', () => {
  it('Rich resolveInclude distinguishes loading, error, missing, cycle, depth limit, and ok', () => {
    const hostId = 'c1000000-0000-4000-8000-000000000001'
    const targetId = 'c1000000-0000-4000-8000-000000000002'

    expect(
      resolveInclude(
        targetId,
        [{ id: targetId, title: 'T', pageType: 'markdown', loadState: 'loading' }],
        { ancestorIds: [hostId], depth: 1 }
      ).kind
    ).toBe('loading')

    expect(
      resolveInclude(
        targetId,
        [{ id: targetId, title: 'T', pageType: 'markdown', loadState: 'error' }],
        { ancestorIds: [hostId], depth: 1 }
      ).kind
    ).toBe('error')

    expect(resolveInclude(targetId, [], { ancestorIds: [hostId], depth: 1 }).kind).toBe('missing')

    expect(
      resolveInclude(hostId, [{ id: hostId, title: 'H', pageType: 'markdown', content: 'hi' }], {
        ancestorIds: [hostId],
        depth: 1
      }).kind
    ).toBe('cycle')

    expect(
      resolveInclude(
        targetId,
        [{ id: targetId, title: 'T', pageType: 'markdown', content: 'hi' }],
        { ancestorIds: [hostId], depth: MAX_INCLUDE_DEPTH + 1 }
      ).kind
    ).toBe('too-deep')

    const ok = resolveInclude(
      targetId,
      [
        {
          id: targetId,
          title: 'T',
          pageType: 'markdown',
          content: JSON.stringify({ version: 1, markdown: 'Included body' })
        }
      ],
      { ancestorIds: [hostId], depth: 1 }
    )
    expect(ok.kind).toBe('ok')
    if (ok.kind === 'ok') {
      expect(ok.preview.text).toContain('Included body')
    }
  })

  it('Markdown :::include preserves parser semantics and distinguishes loading, error, missing, and fragments', async () => {
    sharedDom()
    const { renderMarkdownWithOptions } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    const hostId = 'd1000000-0000-4000-8000-000000000001'
    const loadingId = 'd1000000-0000-4000-8000-000000000002'
    const errorId = 'd1000000-0000-4000-8000-000000000003'
    const missingId = 'd1000000-0000-4000-8000-000000000004'
    const readyId = 'd1000000-0000-4000-8000-000000000005'
    const referenced: string[] = []

    const source = [
      `:::include\n[[${loadingId}]]\n:::`,
      `:::include\n[[${errorId}]]\n:::`,
      `:::include\n[[${missingId}]]\n:::`,
      `:::include\n[[${readyId}#sec]]\n:::`
    ].join('\n\n')

    const html = renderMarkdownWithOptions(source, {
      hostPageId: hostId,
      resolvePageTitle: (id) => (id === readyId ? 'Ready Page' : undefined),
      resolvePageContent: () => undefined,
      onTargetReferenced: (id) => {
        referenced.push(id)
      },
      resolveInclude: (id) => {
        if (id === loadingId) return { status: 'loading' }
        if (id === errorId) return { status: 'error' }
        if (id === readyId) {
          return {
            status: 'ready',
            content: '## Intro\nIgnored\n\n## Section {#sec}\nTargeted paragraph\n'
          }
        }
        return { status: 'missing' }
      }
    })

    expect(referenced).toEqual([loadingId, errorId, missingId, readyId])
    expect(html).toContain('Loading included page')
    expect(html).toContain('Failed to load included page')
    expect(html).toContain('Included page not found')
    expect(html).toContain('Targeted paragraph')
    expect(html).not.toContain('Ignored')
  })
})

let domReact: typeof import('react') | null = null
const controllerBox: { current: PagesController | null } = { current: null }

function DirtyControllerHarness(): JSX.Element {
  const React = domReact
  if (!React) throw new Error('React not loaded')
  const controller = usePagesController({ isSelectedPageDirty: () => true })
  controllerBox.current = controller
  return React.createElement('div', null, controller.selectedPage?.title ?? '')
}

function SnippetHarness({
  summaries,
  snippetId,
  onHydrated
}: {
  summaries: readonly PageSummary[]
  snippetId: string
  onHydrated: (content: string | undefined) => void
}): JSX.Element {
  const React = domReact
  if (!React) throw new Error('React not loaded')
  const hydrated = useSnippetDocuments(summaries, 'markdown')
  const content = hydrated.find((p) => p.id === snippetId)?.content
  onHydrated(content)
  return React.createElement('div', null, content ?? '')
}

describe('WP-2-B3: Sidebar mutation dirty protection & useSnippetDocuments (DOM)', () => {
  const globals = globalThis as unknown as Record<string, unknown>
  let dom: ReturnType<typeof sharedDom>
  const realEvent = globals.Event
  const realMouseEvent = globals.MouseEvent
  const realNavigator = globals.navigator
  const realActEnv = globals.IS_REACT_ACT_ENVIRONMENT
  const realConsoleError = console.error

  beforeAll(() => {
    dom = sharedDom()
    globals.Event = dom.window.Event
    globals.MouseEvent = dom.window.MouseEvent
    globals.navigator = dom.window.navigator
    globals.IS_REACT_ACT_ENVIRONMENT = true
    console.error = () => {}
  })

  afterAll(() => {
    globals.Event = realEvent
    globals.MouseEvent = realMouseEvent
    globals.navigator = realNavigator
    globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
    console.error = realConsoleError
  })

  it('sidebar renamePage never bypasses dirty main-editor protection and sends captured expectedVersion', async () => {
    const React = await import('react')
    domReact = React
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }
    const { createRoot } = await import('react-dom/client')

    const pageId = 'e1000000-0000-4000-8000-000000000001'
    const docV1 = makeDoc(pageId, { version: 1, title: 'Original' })
    const docV2 = makeDoc(pageId, { version: 2, title: 'Sidebar Renamed' })
    let patchVersion: number | undefined

    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      const method = init?.method ?? 'GET'
      if (method === 'GET' && url === '/api/pages/tree') {
        return jsonResponse({ pages: [pageDocumentToSummary(docV1)], total: 1 })
      }
      if (method === 'GET' && url === `/api/pages/${pageId}`) {
        return jsonResponse({ page: docV1 })
      }
      if (method === 'PATCH' && url === `/api/pages/${pageId}`) {
        patchVersion = (JSON.parse(String(init?.body)) as { version?: number }).version
        return jsonResponse({ page: docV2 })
      }
      throw new Error(`unexpected ${method} ${url}`)
    }) as typeof fetch

    controllerBox.current = null
    const getController = () => controllerBox.current
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)
    try {
      await act(async () => {
        root.render(React.createElement(DirtyControllerHarness))
      })
      await act(async () => {
        await new Promise<void>((r) => setTimeout(r, 0))
      })
      await act(async () => {
        getController()?.selectPage(pageId)
      })
      await act(async () => {
        await new Promise<void>((r) => setTimeout(r, 0))
      })

      expect(getController()?.selectedPage?.version).toBe(1)

      // Sidebar rename (no 'main' source bypass) passes explicit expectedVersion=1.
      await act(async () => {
        await getController()?.renamePage(pageId, 'Sidebar Renamed', 1)
      })
      await act(async () => {
        await new Promise<void>((r) => setTimeout(r, 0))
      })

      expect(patchVersion).toBe(1)
      // Dirty main editor keeps its v1 draft mounted and records a conflict on 'main'.
      expect(getController()?.selectedPage?.version).toBe(1)
      expect(getConflictRecord(pageId, 'main')?.serverVersion).toBe(2)
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('useSnippetDocuments fetches only living snippets of the requested pageType via appQueryClient', async () => {
    const React = await import('react')
    domReact = React
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }
    const { createRoot } = await import('react-dom/client')

    const snippetId = 'f1000000-0000-4000-8000-000000000001'
    const normalId = 'f1000000-0000-4000-8000-000000000002'
    const otherTypeSnippetId = 'f1000000-0000-4000-8000-000000000003'
    const snippetDoc = makeDoc(snippetId, {
      title: 'MD Snippet',
      pageType: 'markdown',
      isSnippet: true,
      content: 'Reusable snippet text'
    })
    const fetchedUrls: string[] = []

    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input)
      fetchedUrls.push(url)
      if (url === `/api/pages/${snippetId}`) {
        return jsonResponse({ page: snippetDoc })
      }
      throw new Error(`unexpected fetch: ${url}`)
    }) as typeof fetch

    const summaries = [
      pageDocumentToSummary(snippetDoc),
      pageDocumentToSummary(makeDoc(normalId, { pageType: 'markdown', isSnippet: false })),
      pageDocumentToSummary(makeDoc(otherTypeSnippetId, { pageType: 'code', isSnippet: true }))
    ]

    let hydratedContent: string | undefined
    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)
    try {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client: appQueryClient },
            React.createElement(SnippetHarness, {
              summaries,
              snippetId,
              onHydrated: (c) => {
                hydratedContent = c
              }
            })
          )
        )
      })
      await act(async () => {
        await new Promise<void>((r) => setTimeout(r, 20))
      })

      expect(fetchedUrls).toEqual([`/api/pages/${snippetId}`])
      expect(hydratedContent).toBe('Reusable snippet text')
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
})

describe('WP-2-B4 audit regressions', () => {
  it('mergeSummariesPreservingNewer preserves strictly newer local versions', () => {
    const idA = '11000000-0000-4000-8000-000000000001'
    const idB = '11000000-0000-4000-8000-000000000002'
    const localA = pageDocumentToSummary(makeDoc(idA, { version: 4, title: 'Newer Local' }))
    const localB = pageDocumentToSummary(makeDoc(idB, { version: 2, title: 'Old Local' }))
    const staleA = pageDocumentToSummary(makeDoc(idA, { version: 3, title: 'Stale Server' }))
    const freshB = pageDocumentToSummary(makeDoc(idB, { version: 3, title: 'Fresh Server' }))

    const merged = mergeSummariesPreservingNewer([localA, localB], [staleA, freshB])
    expect(merged.find((p) => p.id === idA)?.title).toBe('Newer Local')
    expect(merged.find((p) => p.id === idA)?.version).toBe(4)
    expect(merged.find((p) => p.id === idB)?.title).toBe('Fresh Server')
    expect(merged.find((p) => p.id === idB)?.version).toBe(3)
  })

  it('reconcileDocumentCacheWithSummaries invalidates stale cached docs and removes absent unfiltered docs', () => {
    const staleId = '22000000-0000-4000-8000-000000000001'
    const sameId = '22000000-0000-4000-8000-000000000002'
    const deletedId = '22000000-0000-4000-8000-000000000003'
    setPageDocumentCache(appQueryClient, makeDoc(staleId, { version: 1, content: 'Old include' }))
    setPageDocumentCache(appQueryClient, makeDoc(sameId, { version: 2, content: 'Current' }))
    setPageDocumentCache(appQueryClient, makeDoc(deletedId, { version: 1, content: 'Removed' }))

    const summaries = [
      pageDocumentToSummary(makeDoc(staleId, { version: 2, content: 'Updated include' })),
      pageDocumentToSummary(makeDoc(sameId, { version: 2, content: 'Current' }))
    ]

    // Filtered list must not evict absent cached documents.
    reconcileDocumentCacheWithSummaries(appQueryClient, summaries, { isUnfiltered: false })
    expect(appQueryClient.getQueryData(pageQueryKeys.document(deletedId))).toBeDefined()
    expect(appQueryClient.getQueryState(pageQueryKeys.document(staleId))?.isInvalidated).toBe(true)
    expect(appQueryClient.getQueryState(pageQueryKeys.document(sameId))?.isInvalidated).toBe(false)

    // Unfiltered tree snapshot evicts absent cached documents.
    reconcileDocumentCacheWithSummaries(appQueryClient, summaries, { isUnfiltered: true })
    expect(appQueryClient.getQueryData(pageQueryKeys.document(deletedId))).toBeUndefined()
  })

  it('onRestoreFenceReleased fires for both completeRestoreFence and releaseRestoreBlock', () => {
    let releases = 0
    const unsub = onRestoreFenceReleased(() => {
      releases += 1
    })
    try {
      beginRestoreFence()
      expect(releases).toBe(0)
      releaseRestoreBlock()
      expect(releases).toBe(1)
      beginRestoreFence()
      expect(releases).toBe(1)
      completeRestoreFence()
      expect(releases).toBe(2)
    } finally {
      unsub()
    }
  })

  it('sortPagesByRecentlyUpdated sorts dashboard cards newest-first without mutating input', () => {
    const id1 = '33000000-0000-4000-8000-000000000001'
    const id2 = '33000000-0000-4000-8000-000000000002'
    const id3 = '33000000-0000-4000-8000-000000000003'
    const input = [
      pageDocumentToSummary(makeDoc(id1, { updatedAt: '2026-12-01T10:00:00.000Z' })),
      pageDocumentToSummary(makeDoc(id2, { updatedAt: '2026-12-30T10:00:00.000Z' })),
      pageDocumentToSummary(makeDoc(id3, { updatedAt: '2026-12-15T10:00:00.000Z' }))
    ]
    const sorted = sortPagesByRecentlyUpdated(input)
    expect(sorted.map((p) => p.id)).toEqual([id2, id3, id1])
    expect(input.map((p) => p.id)).toEqual([id1, id2, id3])
  })

  it('refetches when a pending initial document fetch resolves older than a newer tree summary', async () => {
    const pageId = '44000000-0000-4000-8000-000000000001'
    const docV1 = makeDoc(pageId, { version: 1, content: 'Stale v1 body' })
    const docV2 = makeDoc(pageId, { version: 2, content: 'Fresh v2 body' })
    const firstFetch = deferred<Response>()
    let fetchCalls = 0

    globalThis.fetch = ((input: RequestInfo | URL) => {
      if (String(input) === `/api/pages/${pageId}`) {
        fetchCalls += 1
        if (fetchCalls === 1) return firstFetch.promise
        return Promise.resolve(jsonResponse({ page: docV2 }))
      }
      throw new Error(`unexpected fetch: ${String(input)}`)
    }) as typeof fetch

    // Start initial document fetch before any data is cached.
    const pendingDoc = appQueryClient.fetchQuery(pageDocumentQueryOptions(pageId, appQueryClient))

    // While the initial fetch is still pending, a newer tree snapshot arrives with version 2.
    reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docV2)], {
      isUnfiltered: true
    })

    // Now the older v1 response arrives late; queryFn must detect v1 < known v2 and refetch v2.
    firstFetch.resolve(jsonResponse({ page: docV1 }))
    const settled = await pendingDoc

    expect(fetchCalls).toBe(2)
    expect(settled.version).toBe(2)
    expect(settled.content).toBe('Fresh v2 body')
    expect(appQueryClient.getQueryData<PageDocument>(pageQueryKeys.document(pageId))?.version).toBe(
      2
    )
  })
})
