import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import type { Page } from '@rtwiki/shared/contracts/pages'
import { QueryClientProvider } from '@tanstack/react-query'
import { pageDocumentToSummary } from '../src/shared/schemas/pages.js'
import {
  QuickEditDialog,
  type QuickEditHandle
} from '../src/web/features/workspace/quick-edit-dialog.js'
import { __resetPageVersionsForTests } from '../src/web/services/pages-api.js'
import { __resetConflictsForTests, getConflictRecord } from '../src/web/services/pages-conflict.js'
import { __resetConflictRegistryForTests } from '../src/web/services/pages-conflict-registry.js'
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
const realGetComputedStyle = globals.getComputedStyle
const realResizeObserver = globals.ResizeObserver
const realConsoleError = console.error
let preexistingRootDataAttrs: string[] = []

function makeCodePage(overrides: Partial<Page> = {}): Page {
  return {
    id: '00000000-0000-4000-8000-000000000010',
    title: 'Draft Title v1',
    content: JSON.stringify({ version: 1, language: 'js', source: 'const a = 1' }),
    pageType: 'code',
    parentId: null,
    position: 0,
    version: 1,
    icon: null,
    color: null,
    isSnippet: false,
    isTemplate: false,
    deletedAt: null,
    createdAt: '2026-12-20T10:00:00.000Z',
    updatedAt: '2026-12-20T10:00:00.000Z',
    ...overrides,
    preview: overrides.preview ?? ''
  }
}

beforeAll(() => {
  dom = sharedDom()
  preexistingRootDataAttrs = dom.window.document.documentElement
    .getAttributeNames()
    .filter((name) => name.startsWith('data-'))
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
})

beforeEach(() => {
  __resetPageVersionsForTests()
  __resetConflictRegistryForTests()
  appQueryClient.clear()
})

afterAll(() => {
  console.error = realConsoleError
  globalThis.fetch = realFetch
  globalThis.Event = realEvent
  globalThis.MouseEvent = realMouseEvent
  globalThis.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  globals.requestAnimationFrame = realRaf
  globals.cancelAnimationFrame = realCancelRaf
  globals.getComputedStyle = realGetComputedStyle
  if (realResizeObserver === undefined) {
    delete globals.ResizeObserver
  } else {
    globals.ResizeObserver = realResizeObserver
  }
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-') && !preexistingRootDataAttrs.includes(name)) {
      root.removeAttribute(name)
    }
  }
})

async function flushTimers(ms = 30): Promise<void> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, ms))
  })
}

describe('P2-4 re-audit component regressions', () => {
  it('QuickEditDialog exposes active pageId, preserves dirty snapshot, and adopts confirmed saves even when filtered out of pages', async () => {
    const React = await import('react')
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }
    const { MantineProvider } = await import('@mantine/core')
    const { createRoot } = await import('react-dom/client')

    const pageV1 = makeCodePage({ title: 'Draft Title v1', version: 1 })
    const pageV2 = makeCodePage({
      title: 'External Title v2',
      content: JSON.stringify({ version: 1, language: 'js', source: 'const a = 2' }),
      version: 2
    })
    const pageV3Confirmed = makeCodePage({
      title: 'Confirmed Saved v3',
      content: JSON.stringify({ version: 1, language: 'js', source: 'const a = 1 // edited' }),
      version: 3
    })

    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)
    let onCloseCalled = 0

    let registeredHandle: QuickEditHandle | null = null
    let resolveSave: ((page: Page) => void) | null = null
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : String(input)
      if (url === `/api/pages/${pageV1.id}`) {
        return new Response(JSON.stringify({ page: pageV1 }), {
          status: 200,
          headers: { 'content-type': 'application/json' }
        })
      }
      return new Response(JSON.stringify({ error: 'Not found' }), { status: 404 })
    }) as typeof fetch

    const renderWithPages = async (pages: Page[]): Promise<void> => {
      await act(async () => {
        root.render(
          React.createElement(
            QueryClientProvider,
            { client: appQueryClient },
            React.createElement(
              MantineProvider,
              null,
              React.createElement(QuickEditDialog, {
                initialStack: [pageV1.id],
                pages: pages.map(pageDocumentToSummary),
                linkablePages: [],
                onClose: () => {
                  onCloseCalled += 1
                },
                onSaveContent: (_id, _content, _expectedVersion) =>
                  new Promise<Page>((resolve) => {
                    resolveSave = resolve
                  }),
                onPageReplaced: () => {},
                onRenamePage: async () => null,
                onSaveIdentity: async () => null,
                onRegisterHandle: (handle) => {
                  registeredHandle = handle
                },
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
      await flushTimers(40)
    }

    try {
      await renderWithPages([pageV1])
      expect(dom.window.document.body.textContent).toContain('Draft Title v1')
      expect((registeredHandle as QuickEditHandle | null)?.getActivePageId()).toBe(pageV1.id)

      // Wait for lazy-loaded CodeNoteWorkspace / CodeMirror to mount inside QuickEditDialog.
      let cmContent: HTMLElement | null = null
      for (let i = 0; i < 40; i += 1) {
        cmContent = dom.window.document.querySelector('.cm-content') as HTMLElement | null
        if (cmContent) break
        await flushTimers(25)
      }
      expect(cmContent).not.toBeNull()

      const cmEditorEl = dom.window.document.querySelector('.cm-editor') as
        | (HTMLElement & {
            cmView?: {
              view?: { dispatch: (tr: unknown) => void; state: { doc: { length: number } } }
            }
          })
        | null
      await act(async () => {
        const view = cmEditorEl?.cmView?.view
        if (view) {
          view.dispatch({ changes: { from: view.state.doc.length, insert: ' // edited' } })
        } else if (cmContent) {
          const textNode = dom.window.document.createTextNode(' // edited')
          cmContent.appendChild(textNode)
          cmContent.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
        }
      })
      await flushTimers(40)

      // External v2 update arrives while dirty -> snapshot must stay on v1 and record a conflict.
      expect((registeredHandle as QuickEditHandle | null)?.isDirty()).toBe(true)
      await renderWithPages([pageV2])
      expect(dom.window.document.body.textContent).toContain('Draft Title v1')
      expect(dom.window.document.body.textContent).not.toContain('External Title v2')
      expect(getConflictRecord(pageV1.id, 'quick-edit')?.serverVersion).toBe(2)

      // Clear the external conflict to exercise filtered-empty flush adoption below.
      await act(async () => {
        __resetConflictsForTests()
      })
      await flushTimers(20)

      // Filtered search hides the page -> dirty dialog must stay mounted with v1 snapshot.
      await renderWithPages([])
      expect(onCloseCalled).toBe(0)
      expect(dom.window.document.body.textContent).toContain('Draft Title v1')

      // Flush and confirm v3 while `pages` is STILL filtered empty -> dialog directly adopts v3.
      const flushPromise = (registeredHandle as QuickEditHandle | null)?.flush()
      await flushTimers(20)
      const finishSave = resolveSave as ((page: Page) => void) | null
      if (finishSave) {
        await act(async () => {
          finishSave(pageV3Confirmed)
        })
      }
      if (flushPromise) await flushPromise
      await flushTimers(40)

      expect(onCloseCalled).toBe(0)
      expect(dom.window.document.body.textContent).toContain('Confirmed Saved v3')
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
})
