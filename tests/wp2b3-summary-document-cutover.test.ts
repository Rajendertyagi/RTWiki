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
  isPageDocumentCurrent,
  MAX_STALE_DOCUMENT_RETRIES,
  pageDocumentQueryOptions,
  pageQueryKeys,
  reconcileDocumentCacheWithSummaries,
  StaleDocumentVersionError,
  setPageDocumentCache
} from '../src/web/services/query-client.js'
import { exportMarkdownPageById } from '../src/web/util/file-download.js'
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
    expect(isRestoreExemptUrl('/api/backup/restore/status')).toBe(true)
    expect(isRestoreExemptUrl('/health')).toBe(true)
    expect(isRestoreExemptUrl('/api/client-errors')).toBe(true)
    expect(isRestoreExemptUrl('/api/client-debug-events')).toBe(true)
    expect(isRestoreExemptUrl('/api/backups/restore/status')).toBe(false)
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

function StaleConsumerHarness({
  summary,
  pageId,
  useMdIncludes,
  renderMd,
  onReport
}: {
  summary: PageSummary
  pageId: string
  useMdIncludes: typeof import('../src/web/features/markdown/use-markdown-include-documents.js').useMarkdownIncludeDocuments
  renderMd: typeof import('../src/web/features/markdown/markdown-render.js').renderMarkdownWithBuiltOptions
  onReport: (snippet: string | undefined, html: string) => void
}): JSX.Element | null {
  const React = domReact
  if (!React) throw new Error('React not loaded')
  const snippets = useSnippetDocuments([summary], 'markdown')
  const snippetContent = snippets.find((p) => p.id === pageId)?.content
  const mdIncludes = useMdIncludes([summary], 'host-page')
  mdIncludes.resetRenderTracking()
  const renderedHtml = renderMd(`:::include\n[[${pageId}]]\n:::`, mdIncludes.markdownOptions)
  onReport(snippetContent, renderedHtml)
  React.useEffect(() => {
    mdIncludes.syncReferencedIncludes()
  })
  return null
}

function MockDashboard({ onMount }: { onMount: () => void }): JSX.Element {
  const React = domReact
  if (!React) throw new Error('React not loaded')
  React.useEffect(() => {
    onMount()
  }, [onMount])
  return React.createElement('div', { 'data-testid': 'mock-dashboard' })
}

function AppGateHarness({
  isDirtyRef,
  onController,
  onObservePair,
  onDashboardMount
}: {
  isDirtyRef: { current: boolean }
  onController: (ctrl: PagesController) => void
  onObservePair: (selectedId: string | null, pageId: string | null) => void
  onDashboardMount: () => void
}): JSX.Element {
  const React = domReact
  if (!React) throw new Error('React not loaded')
  const ctrl = usePagesController({ isSelectedPageDirty: () => isDirtyRef.current })
  onController(ctrl)
  onObservePair(ctrl.selectedPageId, ctrl.selectedPage?.id ?? null)
  if (ctrl.selectedPage) {
    return React.createElement('div', { 'data-testid': 'mock-workspace' }, ctrl.selectedPage.id)
  }
  if (ctrl.selectedPageId !== null) {
    return React.createElement('div', {
      'data-testid': ctrl.selectedPageError ? 'mock-error' : 'mock-loading'
    })
  }
  return React.createElement(MockDashboard, { onMount: onDashboardMount })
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

  it('retries past a still-stale second fetch and converges across successive version advances (v1 -> v2 -> v3)', async () => {
    const pageId = '44000000-0000-4000-8000-000000000002'
    const docV1 = makeDoc(pageId, { version: 1, content: 'Stale v1' })
    const docV2 = makeDoc(pageId, { version: 2, content: 'Intermediate v2' })
    const docV3 = makeDoc(pageId, { version: 3, content: 'Latest v3' })
    const firstFetch = deferred<Response>()
    const secondFetch = deferred<Response>()
    let fetchCalls = 0

    globalThis.fetch = ((input: RequestInfo | URL) => {
      if (String(input) === `/api/pages/${pageId}`) {
        fetchCalls += 1
        if (fetchCalls === 1) return firstFetch.promise
        if (fetchCalls === 2) return secondFetch.promise
        return Promise.resolve(jsonResponse({ page: docV3 }))
      }
      throw new Error(`unexpected fetch: ${String(input)}`)
    }) as typeof fetch

    const pendingDoc = appQueryClient.fetchQuery(pageDocumentQueryOptions(pageId, appQueryClient))

    // Tree advances to v2 while attempt 1 is in flight.
    reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docV2)], {
      isUnfiltered: true
    })
    firstFetch.resolve(jsonResponse({ page: docV1 }))

    // Wait for retry attempt 2 to start, then advance tree again to v3 while attempt 2 is in flight.
    await new Promise<void>((r) => setTimeout(r, 10))
    expect(fetchCalls).toBe(2)
    reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docV3)], {
      isUnfiltered: true
    })
    // Attempt 2 returns v2 (older than latest known v3) -> must NOT be accepted!
    secondFetch.resolve(jsonResponse({ page: docV2 }))

    const settled = await pendingDoc
    expect(fetchCalls).toBe(3)
    expect(settled.version).toBe(3)
    expect(settled.content).toBe('Latest v3')
    expect(appQueryClient.getQueryData<PageDocument>(pageQueryKeys.document(pageId))?.version).toBe(
      3
    )
  })

  it('bounds stale retries on an initially empty cache and never populates stale content', async () => {
    const pageId = '44000000-0000-4000-8000-000000000003'
    const docV1 = makeDoc(pageId, { version: 1, content: 'Always stale v1' })
    const docV2 = makeDoc(pageId, { version: 2, content: 'Known v2' })
    let fetchCalls = 0

    reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docV2)], {
      isUnfiltered: true
    })

    globalThis.fetch = ((input: RequestInfo | URL) => {
      if (String(input) === `/api/pages/${pageId}`) {
        fetchCalls += 1
        return Promise.resolve(jsonResponse({ page: docV1 }))
      }
      throw new Error(`unexpected fetch: ${String(input)}`)
    }) as typeof fetch

    await expect(
      appQueryClient.fetchQuery(pageDocumentQueryOptions(pageId, appQueryClient))
    ).rejects.toBeInstanceOf(StaleDocumentVersionError)

    expect(fetchCalls).toBe(1 + MAX_STALE_DOCUMENT_RETRIES)
    expect(appQueryClient.getQueryData(pageQueryKeys.document(pageId))).toBeUndefined()
  })

  it('halts retries immediately on query cancellation and lifecycle generation bump', async () => {
    const pageId = '44000000-0000-4000-8000-000000000004'
    const docV1 = makeDoc(pageId, { version: 1 })
    const docV2 = makeDoc(pageId, { version: 2 })
    const attempt1 = deferred<Response>()
    let fetchCalls = 0

    reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docV2)], {
      isUnfiltered: true
    })

    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input) === `/api/pages/${pageId}`) {
        fetchCalls += 1
        if (fetchCalls === 1) {
          return new Promise<Response>((resolve, reject) => {
            init?.signal?.addEventListener('abort', () =>
              reject(new DOMException('Aborted', 'AbortError'))
            )
            void attempt1.promise.then(resolve, reject)
          })
        }
        return Promise.resolve(jsonResponse({ page: docV1 }))
      }
      throw new Error(`unexpected fetch: ${String(input)}`)
    }) as typeof fetch

    const pending = appQueryClient.fetchQuery(pageDocumentQueryOptions(pageId, appQueryClient))
    await appQueryClient.cancelQueries({ queryKey: pageQueryKeys.document(pageId), exact: true })
    await expect(pending).rejects.toThrow()
    expect(fetchCalls).toBe(1)
    expect(appQueryClient.getQueryData(pageQueryKeys.document(pageId))).toBeUndefined()

    // Lifecycle generation bump mid-retry: attempt 1 returns stale v1, restore bumps generation
    // before retry fires -> must not retry or populate cache.
    const pageId2 = '44000000-0000-4000-8000-000000000005'
    const doc2V1 = makeDoc(pageId2, { version: 1 })
    const doc2V2 = makeDoc(pageId2, { version: 2 })
    const genAttempt1 = deferred<Response>()
    let genCalls = 0

    reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(doc2V2)], {
      isUnfiltered: true
    })

    globalThis.fetch = ((input: RequestInfo | URL) => {
      if (String(input) === `/api/pages/${pageId2}`) {
        genCalls += 1
        if (genCalls === 1) return genAttempt1.promise
        return Promise.resolve(jsonResponse({ page: doc2V2 }))
      }
      throw new Error(`unexpected fetch: ${String(input)}`)
    }) as typeof fetch

    const genPending = appQueryClient.fetchQuery(pageDocumentQueryOptions(pageId2, appQueryClient))
    beginRestoreFence()
    completeRestoreFence()
    genAttempt1.resolve(jsonResponse({ page: doc2V1 }))
    await expect(genPending).rejects.toThrow()
    expect(genCalls).toBe(1)
    expect(appQueryClient.getQueryData(pageQueryKeys.document(pageId2))).toBeUndefined()
  })

  describe('WP-2-B4 DOM regressions', () => {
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

    it('previously populated cache with exhausted retries never serves stale content to exports, snippets, or markdown includes', async () => {
      const React = await import('react')
      domReact = React
      const { useMarkdownIncludeDocuments } = await import(
        '../src/web/features/markdown/use-markdown-include-documents.js'
      )
      const { renderMarkdownWithBuiltOptions } = await import(
        '../src/web/features/markdown/markdown-render.js'
      )
      const { act } = React as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      const { createRoot } = await import('react-dom/client')

      const pageId = '44000000-0000-4000-8000-000000000006'
      const docV1 = makeDoc(pageId, {
        version: 1,
        title: 'Shared Target',
        pageType: 'markdown',
        isSnippet: true,
        content: JSON.stringify({ markdown: 'Stale v1 body' })
      })
      const docV2Summary = pageDocumentToSummary(
        makeDoc(pageId, {
          version: 2,
          title: 'Shared Target',
          pageType: 'markdown',
          isSnippet: true,
          content: JSON.stringify({ markdown: 'Fresh v2 body' })
        })
      )

      // Populate cache with v1 first, then advance summary to v2.
      setPageDocumentCache(appQueryClient, docV1)
      reconcileDocumentCacheWithSummaries(appQueryClient, [docV2Summary], { isUnfiltered: true })
      expect(isPageDocumentCurrent(appQueryClient, docV1)).toBe(false)

      // Server persistently returns stale v1 across all bounded retries.
      let fetchCalls = 0
      globalThis.fetch = ((input: RequestInfo | URL) => {
        if (String(input) === `/api/pages/${pageId}`) {
          fetchCalls += 1
          return Promise.resolve(jsonResponse({ page: docV1 }))
        }
        throw new Error(`unexpected fetch: ${String(input)}`)
      }) as typeof fetch

      // 1. Export rejects rather than downloading stale v1.
      await expect(exportMarkdownPageById(pageId, 'Untitled')).rejects.toBeInstanceOf(
        StaleDocumentVersionError
      )
      expect(fetchCalls).toBe(1 + MAX_STALE_DOCUMENT_RETRIES)

      // 2. Snippets & Markdown includes never treat stale cached v1 as current after exhausted retries.
      let snippetContent: string | undefined = 'sentinel'
      let renderedIncludeHtml = ''

      const container = dom.window.document.createElement('div')
      dom.window.document.body.appendChild(container)
      const root = createRoot(container)
      try {
        await act(async () => {
          root.render(
            React.createElement(
              QueryClientProvider,
              { client: appQueryClient },
              React.createElement(StaleConsumerHarness, {
                summary: docV2Summary,
                pageId,
                useMdIncludes: useMarkdownIncludeDocuments,
                renderMd: renderMarkdownWithBuiltOptions,
                onReport: (snippet, html) => {
                  snippetContent = snippet
                  renderedIncludeHtml = html
                }
              })
            )
          )
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 30))
        })

        expect(snippetContent).toBeUndefined()
        expect(renderedIncludeHtml).not.toContain('Stale v1 body')
        expect(renderedIncludeHtml).toContain('rtwiki-include--error')
      } finally {
        await act(async () => {
          root.unmount()
        })
        container.remove()
      }
    })

    it('never mounts Dashboard during uncached document transitions, never exposes previous doc as new selection, and protects dirty drafts', async () => {
      const React = await import('react')
      domReact = React
      const { act } = React as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      const { createRoot } = await import('react-dom/client')

      const idA = '55000000-0000-4000-8000-000000000001'
      const idB = '55000000-0000-4000-8000-000000000002'
      const docA = makeDoc(idA, { version: 1, title: 'Page A', content: 'Body A' })
      const docBV1 = makeDoc(idB, { version: 1, title: 'Page B', content: 'Body B v1' })
      const docBV2 = makeDoc(idB, { version: 2, title: 'Page B', content: 'Body B v2' })
      const fetchA = deferred<Response>()
      const fetchB = deferred<Response>()
      let bCalls = 0
      const isDirtyRef = { current: false }

      globalThis.fetch = ((input: RequestInfo | URL) => {
        const url = String(input)
        if (url === '/api/pages/tree') {
          return Promise.resolve(
            jsonResponse({
              pages: [pageDocumentToSummary(docA), pageDocumentToSummary(docBV1)],
              total: 2
            })
          )
        }
        if (url === `/api/pages/${idA}`) return fetchA.promise
        if (url === `/api/pages/${idB}`) {
          bCalls += 1
          return bCalls === 1 ? fetchB.promise : Promise.resolve(jsonResponse({ page: docBV2 }))
        }
        throw new Error(`unexpected fetch: ${url}`)
      }) as typeof fetch

      const latestCtrlRef: { current: PagesController | null } = { current: null }
      let dashboardMountCount = 0
      const observedPairs: Array<{ selectedId: string | null; pageId: string | null }> = []

      const onDashboardMount = () => {
        dashboardMountCount += 1
      }

      const container = dom.window.document.createElement('div')
      dom.window.document.body.appendChild(container)
      const root = createRoot(container)
      try {
        await act(async () => {
          root.render(
            React.createElement(
              QueryClientProvider,
              { client: appQueryClient },
              React.createElement(AppGateHarness, {
                isDirtyRef,
                onController: (ctrl) => {
                  latestCtrlRef.current = ctrl
                },
                onObservePair: (selectedId, pageId) => {
                  observedPairs.push({ selectedId, pageId })
                },
                onDashboardMount
              })
            )
          )
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 20))
        })
        // Initial landing on Dashboard (no page selected).
        expect(dashboardMountCount).toBe(1)

        // Open uncached Page A -> Dashboard must NOT remount while loading or resolving.
        await act(async () => {
          latestCtrlRef.current?.selectPage(idA)
        })
        expect(dashboardMountCount).toBe(1)
        expect(latestCtrlRef.current?.selectedPage).toBeNull()
        expect(latestCtrlRef.current?.selectedPageLoading).toBe(true)

        await act(async () => {
          fetchA.resolve(jsonResponse({ page: docA }))
          await new Promise<void>((r) => setTimeout(r, 20))
        })
        expect(dashboardMountCount).toBe(1)
        expect(latestCtrlRef.current?.selectedPage?.id).toBe(idA)

        // Switch from Page A to uncached Page B -> Dashboard must NOT mount, and Page A must NEVER
        // be exposed as selectedPage while selectedPageId === idB.
        observedPairs.length = 0
        await act(async () => {
          latestCtrlRef.current?.selectPage(idB)
        })
        expect(dashboardMountCount).toBe(1)
        expect(latestCtrlRef.current?.selectedPage).toBeNull()

        await act(async () => {
          fetchB.resolve(jsonResponse({ page: docBV1 }))
          await new Promise<void>((r) => setTimeout(r, 20))
        })
        expect(dashboardMountCount).toBe(1)
        expect(latestCtrlRef.current?.selectedPage?.id).toBe(idB)
        expect(latestCtrlRef.current?.selectedPage?.version).toBe(1)
        for (const pair of observedPairs) {
          if (pair.selectedId === idB) {
            expect(pair.pageId).not.toBe(idA)
          }
        }

        // Dirty draft protection: mark Page B dirty, advance server to v2 -> selectedPage stays v1
        // and main-editor version conflict is recorded.
        isDirtyRef.current = true
        await act(async () => {
          reconcileDocumentCacheWithSummaries(
            appQueryClient,
            [pageDocumentToSummary(docA), pageDocumentToSummary(docBV2)],
            { isUnfiltered: true }
          )
          await appQueryClient.refetchQueries({
            queryKey: pageQueryKeys.document(idB),
            exact: true
          })
          await new Promise<void>((r) => setTimeout(r, 20))
        })
        expect(latestCtrlRef.current?.selectedPage?.version).toBe(1)
        expect(latestCtrlRef.current?.selectedPage?.content).toBe('Body B v1')
        expect(getConflictRecord(idB, 'main')?.serverVersion).toBe(2)
      } finally {
        await act(async () => {
          root.unmount()
        })
        container.remove()
      }
    })

    it('rejects stale setPageDocumentCache against knownSummaryVersions and never hydrates stale cached docs into main editor or QuickEditDialog on retry exhaustion', async () => {
      const React = await import('react')
      domReact = React
      const { act } = React as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      const { createRoot } = await import('react-dom/client')
      const { MantineProvider } = await import('@mantine/core')
      const { QuickEditDialog } = await import('../src/web/features/workspace/quick-edit-dialog.js')

      const idS = '56000000-0000-4000-8000-000000000001'
      const idEmpty = '56000000-0000-4000-8000-000000000002'
      const docSV1 = makeDoc(idS, {
        version: 1,
        title: 'Stale Page',
        content: JSON.stringify({ markdown: 'STALE_V1_BODY' })
      })
      const docSV2 = makeDoc(idS, {
        version: 2,
        title: 'Stale Page',
        content: JSON.stringify({ markdown: 'FRESH_V2_BODY' })
      })
      const docEmptyV1 = makeDoc(idEmpty, { version: 1, title: 'Empty Cache Page' })
      const docEmptyV2 = makeDoc(idEmpty, { version: 2, title: 'Empty Cache Page' })

      // 1. Empty cache + knownSummaryVersions at v2 -> setPageDocumentCache(v1) must be rejected.
      reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docEmptyV2)], {
        isUnfiltered: false
      })
      expect(setPageDocumentCache(appQueryClient, docEmptyV1)).toBe(false)
      expect(appQueryClient.getQueryData(pageQueryKeys.document(idEmpty))).toBeUndefined()
      expect(setPageDocumentCache(appQueryClient, docEmptyV2)).toBe(true)

      // 2. Previously populated cache at v1, tree advances to v2, GET /api/pages/:id keeps returning stale v1.
      setPageDocumentCache(appQueryClient, docSV1)
      let getCalls = 0
      globalThis.fetch = ((input: RequestInfo | URL) => {
        const url = String(input)
        if (url === '/api/pages/tree') {
          return Promise.resolve(
            jsonResponse({
              pages: [pageDocumentToSummary(docSV2)],
              total: 1
            })
          )
        }
        if (url === `/api/pages/${idS}`) {
          getCalls += 1
          return Promise.resolve(jsonResponse({ page: docSV1 }))
        }
        throw new Error(`unexpected fetch: ${url}`)
      }) as typeof fetch

      const latestCtrlRef: { current: PagesController | null } = { current: null }
      const observedPairs: Array<{ selectedId: string | null; pageId: string | null }> = []
      const container = dom.window.document.createElement('div')
      dom.window.document.body.appendChild(container)
      const root = createRoot(container)
      try {
        await act(async () => {
          root.render(
            React.createElement(
              MantineProvider,
              null,
              React.createElement(
                QueryClientProvider,
                { client: appQueryClient },
                React.createElement(AppGateHarness, {
                  isDirtyRef: { current: false },
                  onController: (ctrl) => {
                    latestCtrlRef.current = ctrl
                  },
                  onObservePair: (selectedId, pageId) => {
                    observedPairs.push({ selectedId, pageId })
                  },
                  onDashboardMount: () => {}
                })
              )
            )
          )
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 30))
        })

        // Select previously cached stale page -> must NEVER hydrate v1 into selectedPage.
        await act(async () => {
          latestCtrlRef.current?.selectPage(idS)
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 60))
        })

        expect(getCalls).toBe(1 + MAX_STALE_DOCUMENT_RETRIES)
        expect(latestCtrlRef.current?.selectedPage).toBeNull()
        expect(latestCtrlRef.current?.selectedPageError).toContain('stale version 1')
        for (const pair of observedPairs) {
          if (pair.selectedId === idS) {
            expect(pair.pageId).toBeNull()
          }
        }

        // 3. QuickEditDialog opening the same stale-cached page must NOT mount stale v1 PageWorkspace;
        // it must surface quick-edit-load-error instead.
        const prevRaf = globalThis.requestAnimationFrame
        const prevCancelRaf = globalThis.cancelAnimationFrame
        const prevResizeObserver = globalThis.ResizeObserver
        const prevGetComputedStyle = globalThis.getComputedStyle
        globalThis.requestAnimationFrame =
          prevRaf ?? ((cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0) as never)
        globalThis.cancelAnimationFrame =
          prevCancelRaf ?? ((id: number) => clearTimeout(id as never))
        globalThis.ResizeObserver =
          prevResizeObserver ??
          (class {
            observe(): void {}
            unobserve(): void {}
            disconnect(): void {}
          } as unknown as typeof ResizeObserver)
        globalThis.getComputedStyle =
          prevGetComputedStyle ?? dom.window.getComputedStyle.bind(dom.window)
        const qeContainer = dom.window.document.createElement('div')
        dom.window.document.body.appendChild(qeContainer)
        const qeRoot = createRoot(qeContainer)
        try {
          await act(async () => {
            qeRoot.render(
              React.createElement(
                MantineProvider,
                null,
                React.createElement(
                  QueryClientProvider,
                  { client: appQueryClient },
                  React.createElement(QuickEditDialog, {
                    initialStack: [idS],
                    pages: [pageDocumentToSummary(docSV2)],
                    linkablePages: [pageDocumentToSummary(docSV2)],
                    onClose: () => {},
                    onSaveContent: async () => docSV2,
                    onPageReplaced: () => {},
                    onRenamePage: async () => docSV2,
                    onSaveIdentity: async () => docSV2,
                    onDeleteRequest: () => {},
                    onDuplicate: () => {},
                    refreshPages: () => {},
                    mainPageId: null,
                    onOpenInTab: async () => true
                  })
                )
              )
            )
          })
          await act(async () => {
            await new Promise<void>((r) => setTimeout(r, 60))
          })

          expect(
            dom.window.document.querySelector('[data-testid="quick-edit-load-error"]')
          ).not.toBeNull()
          expect(dom.window.document.body.textContent ?? '').not.toContain('STALE_V1_BODY')
        } finally {
          await act(async () => {
            qeRoot.unmount()
          })
          qeContainer.remove()
          globalThis.requestAnimationFrame = prevRaf
          globalThis.cancelAnimationFrame = prevCancelRaf
          globalThis.ResizeObserver = prevResizeObserver
          globalThis.getComputedStyle = prevGetComputedStyle
        }
      } finally {
        await act(async () => {
          root.unmount()
        })
        container.remove()
      }
    })

    it('evicts stale already-open clean editors on refresh failure, preserves dirty drafts, and rejects stale applyServerPage writes', async () => {
      const React = await import('react')
      domReact = React
      const { act } = React as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      const { createRoot } = await import('react-dom/client')
      const { MantineProvider } = await import('@mantine/core')
      const { QuickEditDialog } = await import('../src/web/features/workspace/quick-edit-dialog.js')

      const idOpen = '57000000-0000-4000-8000-000000000001'
      const docV1 = makeDoc(idOpen, {
        version: 1,
        title: 'Open Page',
        content: JSON.stringify({ markdown: 'STALE_OPEN_V1' })
      })
      const docV2 = makeDoc(idOpen, {
        version: 2,
        title: 'Open Page v2',
        content: JSON.stringify({ markdown: 'FRESH_OPEN_V2' })
      })
      let treeVersion = 1
      let returnV2 = false
      const isDirtyRef = { current: false }

      globalThis.fetch = ((input: RequestInfo | URL) => {
        const url = String(input)
        if (url === '/api/pages/tree') {
          const summary = pageDocumentToSummary(treeVersion === 1 ? docV1 : docV2)
          return Promise.resolve(jsonResponse({ pages: [summary], total: 1 }))
        }
        if (url === `/api/pages/${idOpen}`) {
          return Promise.resolve(jsonResponse({ page: returnV2 ? docV2 : docV1 }))
        }
        throw new Error(`unexpected fetch: ${url}`)
      }) as typeof fetch

      const latestCtrlRef: { current: PagesController | null } = { current: null }
      const container = dom.window.document.createElement('div')
      dom.window.document.body.appendChild(container)
      const root = createRoot(container)
      try {
        await act(async () => {
          root.render(
            React.createElement(
              MantineProvider,
              null,
              React.createElement(
                QueryClientProvider,
                { client: appQueryClient },
                React.createElement(AppGateHarness, {
                  isDirtyRef,
                  onController: (ctrl) => {
                    latestCtrlRef.current = ctrl
                  },
                  onObservePair: () => {},
                  onDashboardMount: () => {}
                })
              )
            )
          )
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 25))
        })

        // Open v1 cleanly in main editor.
        await act(async () => {
          latestCtrlRef.current?.selectPage(idOpen)
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 25))
        })
        expect(latestCtrlRef.current?.selectedPage?.version).toBe(1)

        // Advance server tree to v2 while GET /api/pages/:id stays stuck on stale v1.
        // Clean already-open main editor must evict stale v1 and surface selectedPageError.
        treeVersion = 2
        await act(async () => {
          latestCtrlRef.current?.refreshPages()
        })
        await act(async () => {
          await new Promise<void>((r) => setTimeout(r, 60))
        })
        expect(latestCtrlRef.current?.selectedPage).toBeNull()
        expect(latestCtrlRef.current?.selectedPageError).toContain('stale version 1')

        // applyServerPage must ignore stale v1 when knownSummaryVersions is v2,
        // and settle cleanly when given current v2.
        await act(async () => {
          latestCtrlRef.current?.applyServerPage(docV1, 'main')
        })
        expect(latestCtrlRef.current?.selectedPage).toBeNull()
        expect(latestCtrlRef.current?.pages[0]?.version).toBe(2)

        returnV2 = true
        await act(async () => {
          await appQueryClient.refetchQueries({
            queryKey: pageQueryKeys.document(idOpen),
            exact: true
          })
          await new Promise<void>((r) => setTimeout(r, 25))
        })
        expect(latestCtrlRef.current?.selectedPage?.version).toBe(2)
        await act(async () => {
          latestCtrlRef.current?.applyServerPage(docV1, 'main')
        })
        expect(latestCtrlRef.current?.selectedPage?.version).toBe(2)
        expect(latestCtrlRef.current?.selectedPage?.title).toBe('Open Page v2')

        // Clean already-open QuickEditDialog at v2 -> tree advances to v3 while GET keeps returning v2
        // -> QuickEditDialog must evict stale v2 and show quick-edit-load-error.
        const docV3 = makeDoc(idOpen, {
          version: 3,
          title: 'Open Page v3',
          content: JSON.stringify({ markdown: 'FRESH_OPEN_V3' })
        })
        const prevRaf = globalThis.requestAnimationFrame
        const prevCancelRaf = globalThis.cancelAnimationFrame
        const prevResizeObserver = globalThis.ResizeObserver
        const prevGetComputedStyle = globalThis.getComputedStyle
        globalThis.requestAnimationFrame =
          prevRaf ?? ((cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0) as never)
        globalThis.cancelAnimationFrame =
          prevCancelRaf ?? ((id: number) => clearTimeout(id as never))
        globalThis.ResizeObserver =
          prevResizeObserver ??
          (class {
            observe(): void {}
            unobserve(): void {}
            disconnect(): void {}
          } as unknown as typeof ResizeObserver)
        globalThis.getComputedStyle =
          prevGetComputedStyle ?? dom.window.getComputedStyle.bind(dom.window)
        const qeContainer = dom.window.document.createElement('div')
        dom.window.document.body.appendChild(qeContainer)
        const qeRoot = createRoot(qeContainer)
        try {
          await act(async () => {
            qeRoot.render(
              React.createElement(
                MantineProvider,
                null,
                React.createElement(
                  QueryClientProvider,
                  { client: appQueryClient },
                  React.createElement(QuickEditDialog, {
                    initialStack: [idOpen],
                    pages: [pageDocumentToSummary(docV2)],
                    linkablePages: [pageDocumentToSummary(docV2)],
                    onClose: () => {},
                    onSaveContent: async () => docV2,
                    onPageReplaced: () => {},
                    onRenamePage: async () => docV2,
                    onSaveIdentity: async () => docV2,
                    onDeleteRequest: () => {},
                    onDuplicate: () => {},
                    refreshPages: () => {},
                    mainPageId: null,
                    onOpenInTab: async () => true
                  })
                )
              )
            )
          })
          await act(async () => {
            await new Promise<void>((r) => setTimeout(r, 30))
          })
          expect(
            dom.window.document.querySelector('[data-testid="quick-edit-load-error"]')
          ).toBeNull()

          // Advance knownSummaryVersions to v3 while GET keeps returning v2 -> retries exhaust -> error shown.
          await act(async () => {
            reconcileDocumentCacheWithSummaries(appQueryClient, [pageDocumentToSummary(docV3)], {
              isUnfiltered: false
            })
            await new Promise<void>((r) => setTimeout(r, 60))
          })
          expect(
            dom.window.document.querySelector('[data-testid="quick-edit-load-error"]')
          ).not.toBeNull()
        } finally {
          await act(async () => {
            qeRoot.unmount()
          })
          qeContainer.remove()
          globalThis.requestAnimationFrame = prevRaf
          globalThis.cancelAnimationFrame = prevCancelRaf
          globalThis.ResizeObserver = prevResizeObserver
          globalThis.getComputedStyle = prevGetComputedStyle
        }
      } finally {
        await act(async () => {
          root.unmount()
        })
        container.remove()
      }
    })
  })
})
