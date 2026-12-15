import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { UI_TEXT } from '../src/web/config/index.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The shortcut help modal is the only place a keyboard user can discover the
 * page-tree gestures, so the Page Tree rows added for the tree upgrade
 * (indent/outdent, cut/paste, select-visible, Space toggle, Esc, Delete)
 * must actually render — a dictionary-only assertion would pass while the
 * modal still omitted a row. Mounts the real component in the shared jsdom
 * (see `utils/dom-harness.ts`) following `import-preview-modal.test.ts`.
 */

let dom: ReturnType<typeof sharedDom>
let helpModule: typeof import('../src/web/features/shortcuts/shortcut-help.js')
let preexistingRootDataAttrs: string[] = []
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator

interface Mounted {
  text: () => string
  cleanup: () => void
}

async function mount(): Promise<Mounted> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const { ShortcutHelpModal } = helpModule

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        null,
        React.createElement(ShortcutHelpModal, { opened: true, onClose: (): void => {} })
      )
    )
  })

  return {
    text: (): string => dom.window.document.body.textContent ?? '',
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
  // React logs an act/environment warning per render; it is not a test signal.
  console.error = () => {}
  helpModule = await import('../src/web/features/shortcuts/shortcut-help.js')
})

afterAll(() => {
  console.error = realConsoleError
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.navigator = realNavigator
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

describe('ShortcutHelpModal page-tree rows', () => {
  it('renders the tree shortcut keys with their UI_TEXT descriptions', async () => {
    const mounted = await mount()
    try {
      const text = mounted.text()
      expect(text).toContain('Page Tree')
      const rows: Array<[string, string]> = [
        ['Ctrl + →', UI_TEXT.shortcutTreeIndent],
        ['Ctrl + ←', UI_TEXT.shortcutTreeOutdent],
        ['Ctrl + X', UI_TEXT.shortcutTreeCut],
        ['Ctrl + V', UI_TEXT.shortcutTreePaste],
        ['Ctrl + A', UI_TEXT.shortcutTreeSelectAllVisible],
        ['Space', UI_TEXT.shortcutTreeToggleSelection],
        ['Esc', UI_TEXT.shortcutTreeClearSelectionOrCancelCut],
        ['Delete', UI_TEXT.shortcutTreeDelete]
      ]
      for (const [key, description] of rows) {
        expect(text, `shortcut help must render the ${key} key`).toContain(key)
        expect(text, `shortcut help must render the ${key} description`).toContain(description)
      }
    } finally {
      mounted.cleanup()
    }
  })
})
