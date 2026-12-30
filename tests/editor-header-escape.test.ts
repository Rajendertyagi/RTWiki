import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page } from '../src/shared/contracts/pages.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Escape must cancel a title rename, not commit it.
 *
 * The header used to restore the title state and then blur the input,
 * expecting the blur handler to see no change. But `blur()` runs that
 * handler synchronously with the pre-update closure, so it still saw the
 * typed title and issued the rename (PATCH) the user had just cancelled.
 * These tests mount the real `EditorHeader` in jsdom and drive its real
 * input: Escape asserts no rename call and the original title restored;
 * Enter asserts the rename still commits (the cancel flag must not eat it).
 */

let dom: ReturnType<typeof sharedDom>
let reactModule: typeof import('react')
let headerModule: typeof import('../src/web/features/pages/editor-header.js')

const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realKeyboardEvent = globalThis.KeyboardEvent
const realNavigator = globalThis.navigator
const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

function makePage(title: string): Page {
  const now = new Date().toISOString()
  return {
    id: 'header-page',
    title,
    content: '',
    preview: '',
    pageType: 'rich',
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

interface HeaderMount {
  renames: string[]
  titleText: () => string
  startEditing: () => Promise<void>
  typeTitle: (value: string) => Promise<void>
  pressKey: (key: string) => Promise<void>
  cleanup: () => void
}

async function mountHeader(originalTitle: string): Promise<HeaderMount> {
  const React = reactModule
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')

  const renames: string[] = []
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(headerModule.EditorHeader, {
          page: makePage(originalTitle),
          onBack: () => undefined,
          onRename: async (title: string) => {
            renames.push(title)
            return true
          },
          onIdentityChange: async () => true,
          onDuplicate: () => undefined,
          onDelete: () => undefined
        })
      )
    )
  })

  const titleInput = (): HTMLInputElement => {
    const input = container.querySelector<HTMLInputElement>('input')
    if (!input) throw new Error('title input not rendered')
    return input
  }

  return {
    renames,
    titleText: () => container.querySelector('[data-testid="editor-title"]')?.textContent ?? '',
    startEditing: async () => {
      const button = container.querySelector<HTMLElement>('[data-testid="editor-title"]')
      if (!button) throw new Error('title button not rendered')
      await act(async () => {
        button.dispatchEvent(
          new dom.window.MouseEvent('dblclick', { bubbles: true, cancelable: true })
        )
      })
    },
    typeTitle: async (value) => {
      const input = titleInput()
      await act(async () => {
        const setter = Object.getOwnPropertyDescriptor(
          dom.window.HTMLInputElement.prototype,
          'value'
        )?.set
        setter?.call(input, value)
        input.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
      })
    },
    pressKey: async (key) => {
      const input = titleInput()
      await act(async () => {
        input.dispatchEvent(
          new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
        )
      })
      // The blur handler is async (it awaits onRename); let it settle.
      await act(async () => {
        await new Promise<void>((resolve) => setTimeout(resolve, 0))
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

beforeAll(async () => {
  dom = sharedDom()
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.KeyboardEvent = dom.window.KeyboardEvent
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
  headerModule = await import('../src/web/features/pages/editor-header.js')
})

afterAll(() => {
  console.error = realConsoleError
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.KeyboardEvent = realKeyboardEvent
  globals.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-')) root.removeAttribute(name)
  }
})

describe('EditorHeader title rename (DOM)', () => {
  it('Escape restores the original title and never calls onRename', async () => {
    const mounted = await mountHeader('Original Title')
    try {
      await mounted.startEditing()
      await mounted.typeTitle('Typed Replacement')
      await mounted.pressKey('Escape')
      expect(mounted.renames).toEqual([])
      expect(mounted.titleText()).toBe('Original Title')
    } finally {
      mounted.cleanup()
    }
  })

  it('Enter still commits the typed title through onRename', async () => {
    const mounted = await mountHeader('Original Title')
    try {
      await mounted.startEditing()
      await mounted.typeTitle('Committed Title')
      await mounted.pressKey('Enter')
      expect(mounted.renames).toEqual(['Committed Title'])
    } finally {
      mounted.cleanup()
    }
  })
})
