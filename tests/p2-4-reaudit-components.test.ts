import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'bun:test'
import type { Page } from '@rtwiki/shared/contracts/pages'
import FileNoteWorkspace from '../src/web/features/file-note/file-note-workspace.js'
import { QuickEditDialog } from '../src/web/features/workspace/quick-edit-dialog.js'
import { __resetPageVersionsForTests } from '../src/web/services/pages-api.js'
import { __resetConflictRegistryForTests } from '../src/web/services/pages-conflict-registry.js'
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
    ...overrides
  }
}

interface FileNoteHostProps {
  React: typeof import('react')
  pageId: string
  version: number
}

function FileNoteHost({ React, pageId, version }: FileNoteHostProps): import('react').ReactElement {
  const [toolbar, setToolbar] = React.useState<import('react').ReactNode>(null)
  const onToolbarReady = React.useCallback((node: import('react').ReactNode | null): void => {
    setToolbar(node)
  }, [])
  return React.createElement(
    'div',
    null,
    React.createElement('div', { 'data-testid': 'host-toolbar' }, toolbar),
    React.createElement(FileNoteWorkspace, {
      pageId,
      version,
      storedContent: '',
      onToolbarReady
    })
  )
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
  it('QuickEditDialog preserves dirty snapshot across external version updates and filtered search', async () => {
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

    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)
    let onCloseCalled = 0

    let registeredHandle: { flush: () => Promise<boolean>; isDirty: () => boolean } | null = null
    let resolveSave: ((page: Page) => void) | null = null

    const renderWithPages = async (pages: Page[]): Promise<void> => {
      await act(async () => {
        root.render(
          React.createElement(
            MantineProvider,
            null,
            React.createElement(QuickEditDialog, {
              initialStack: [pageV1.id],
              pages,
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
      })
      await flushTimers(40)
    }

    try {
      await renderWithPages([pageV1])
      expect(dom.window.document.body.textContent).toContain('Draft Title v1')

      // Wait for lazy-loaded CodeNoteWorkspace / CodeMirror to mount inside QuickEditDialog.
      let cmContent: HTMLElement | null = null
      for (let i = 0; i < 40; i += 1) {
        cmContent = dom.window.document.querySelector('.cm-content') as HTMLElement | null
        if (cmContent) break
        await flushTimers(25)
      }
      expect(cmContent).not.toBeNull()

      // Edit the CodeMirror buffer through the view's dispatch seam if available,
      // otherwise via DOM input mutation.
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

      // External v2 update arrives while the editor is dirty -> snapshot must stay on v1.
      const dirtyBeforeExternal =
        (registeredHandle as { isDirty: () => boolean } | null)?.isDirty() ?? false
      expect(dirtyBeforeExternal).toBe(true)

      await renderWithPages([pageV2])
      expect(dom.window.document.body.textContent).toContain('Draft Title v1')
      expect(dom.window.document.body.textContent).not.toContain('External Title v2')

      // Filtered search hides the page -> dirty dialog must stay mounted with v1 snapshot.
      await renderWithPages([])
      expect(onCloseCalled).toBe(0)
      expect(dom.window.document.body.textContent).toContain('Draft Title v1')

      // Flush the pending save and resolve it so dirty clears, then re-render with v2.
      const flushPromise = (registeredHandle as { flush: () => Promise<boolean> } | null)?.flush()
      await flushTimers(20)
      const finishSave = resolveSave as ((page: Page) => void) | null
      if (finishSave) {
        await act(async () => {
          finishSave(pageV2)
        })
      }
      if (flushPromise) await flushPromise
      await flushTimers(40)

      // Clean state accepts external higher version.
      await renderWithPages([pageV2])
      expect(dom.window.document.body.textContent).toContain('External Title v2')
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })

  it('FileNoteWorkspace retry upload reuses the original expectedVersion after prop version advances', async () => {
    const React = await import('react')
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }
    const { MantineProvider } = await import('@mantine/core')
    const { createRoot } = await import('react-dom/client')

    const seenExpectedVersions: string[] = []
    let attempt = 0
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString()
      if (url.includes('/api/import/file-note-revision')) {
        attempt += 1
        const body = init?.body
        if (body instanceof FormData) {
          seenExpectedVersions.push(String(body.get('expectedVersion')))
        }
        if (attempt === 1) {
          return new Response(JSON.stringify({ error: 'Temporary server error' }), {
            status: 500,
            headers: { 'Content-Type': 'application/json' }
          })
        }
        return new Response(
          JSON.stringify({
            page: makeCodePage({
              id: '00000000-0000-4000-8000-000000000020',
              pageType: 'file',
              version: 4,
              content: JSON.stringify({
                attachmentUrl: '/api/attachments/test.txt',
                displayName: 'note.txt',
                detectedFormat: 'text/plain',
                byteSize: 5
              })
            }),
            extractedLength: 5
          }),
          {
            status: 200,
            headers: { 'Content-Type': 'application/json' }
          }
        )
      }
      return new Response('hello', {
        status: 200,
        headers: { 'Content-Type': 'text/plain' }
      })
    }) as unknown as typeof fetch

    const container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
    const root = createRoot(container)
    const pageId = '00000000-0000-4000-8000-000000000020'

    const renderWorkspace = async (version: number): Promise<void> => {
      await act(async () => {
        root.render(
          React.createElement(
            MantineProvider,
            null,
            React.createElement(FileNoteHost, { React, pageId, version })
          )
        )
      })
      await flushTimers(30)
    }

    try {
      await renderWorkspace(3)
      const fileInput = dom.window.document.querySelector(
        '[data-testid="file-note-file-input"]'
      ) as HTMLInputElement | null
      if (!fileInput) throw new Error('missing file-note-file-input')

      const file = new File(['hello'], 'note.txt', { type: 'text/plain' })
      Object.defineProperty(fileInput, 'files', {
        configurable: true,
        value: [file]
      })

      await act(async () => {
        fileInput.dispatchEvent(new dom.window.Event('change', { bubbles: true }))
      })
      await flushTimers(50)

      expect(seenExpectedVersions).toEqual(['3'])

      // External update advances the version prop before retry.
      await renderWorkspace(5)

      const retryButton = dom.window.document.querySelector(
        '[data-testid="file-note-retry-upload"]'
      ) as HTMLElement | null
      if (!retryButton) throw new Error('missing file-note-retry-upload')

      await act(async () => {
        retryButton.dispatchEvent(
          new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })
        )
      })
      await flushTimers(50)

      expect(seenExpectedVersions).toEqual(['3', '3'])
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  })
})
