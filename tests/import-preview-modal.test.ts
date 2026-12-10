import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { ImportItemFields } from '../src/shared/schemas/import.js'
import { UI_TEXT } from '../src/web/config/index.js'
import type { ImportPreview, ImportPreviewPage } from '../src/web/services/import-api.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The preview modal is the user's last look before a confirm writes to disk, so
 * what it renders and what it sends are both part of its contract. These tests
 * mount the real component in jsdom and drive its real inputs and buttons:
 * a dictionary-only test would pass while the confirm button still sent the
 * wrong payload or an invalid rename still committed.
 *
 * The DOM is the process-wide shared one (`utils/dom-harness.ts` explains why)
 * and is never closed. Mantine's colour-scheme attributes are restored on
 * teardown so a later file sees the document it would have seen without this
 * one — the same reason `mermaid-block-view.test.ts` restores them.
 */

let dom: ReturnType<typeof sharedDom>
let modalModule: typeof import('../src/web/features/pages/import-preview-modal.js')
let preexistingRootDataAttrs: string[] = []
const realConsoleError = console.error
// These are installed for this file's React/Mantine mount and restored on
// teardown. Leaving jsdom's `Event` installed would break a later file whose
// native `AbortSignal` rejects a jsdom `Event` passed to `dispatchEvent`.
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator

function page(overrides: Partial<ImportPreviewPage> = {}): ImportPreviewPage {
  return {
    title: 'Default title',
    pageType: 'markdown',
    byteSize: 12,
    originalName: 'default.md',
    mimeType: 'text/markdown',
    warnings: [],
    intent: 'convert',
    targetType: 'markdown',
    ...overrides
  }
}

function preview(pages: ImportPreviewPage[]): ImportPreview {
  return { previewId: '00000000-0000-4000-8000-000000000001', pages }
}

interface Mounted {
  /** All text in the portal, which Mantine appends to `document.body`. */
  text: () => string
  inputs: () => HTMLInputElement[]
  comboboxes: () => HTMLInputElement[]
  confirmButton: () => HTMLButtonElement
  setTitle: (index: number, value: string) => void
  selectComboboxOption: (index: number, optionLabel: string) => Promise<void>
  clickConfirm: () => void
  confirmCalls: () => ImportItemFields[][]
  cleanup: () => void
}

async function mount(
  previewValue: ImportPreview,
  confirming = false,
  onRepreview?: (items: ImportItemFields[]) => void
): Promise<Mounted> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const { ImportPreviewModal } = modalModule

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  const calls: ImportItemFields[][] = []

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        null,
        React.createElement(ImportPreviewModal, {
          opened: true,
          preview: previewValue,
          confirming,
          onConfirm: (items: ImportItemFields[]): void => {
            calls.push(items)
          },
          onCancel: (): void => {},
          ...(onRepreview ? { onRepreview } : {})
        })
      )
    )
  })

  const body = (): HTMLElement => dom.window.document.body
  // Mantine Select renders a combobox input plus a hidden value input; rename
  // fields are plain text inputs.
  const queryInputs = (): HTMLInputElement[] => [
    ...body().querySelectorAll<HTMLInputElement>(
      'input:not([role="combobox"]):not([type="hidden"])'
    )
  ]
  const queryComboboxes = (): HTMLInputElement[] => [
    ...body().querySelectorAll<HTMLInputElement>('input[role="combobox"]')
  ]
  const buttons = (): HTMLButtonElement[] => [...body().querySelectorAll('button')]
  const confirmButton = (): HTMLButtonElement => {
    const found = buttons().find((button) =>
      button.textContent?.includes(UI_TEXT.importPreviewConfirm)
    )
    if (!found) throw new Error('confirm button not rendered')
    return found
  }

  return {
    text: (): string => body().textContent ?? '',
    inputs: queryInputs,
    comboboxes: queryComboboxes,
    confirmButton,
    setTitle: (index, value) => {
      const input = queryInputs()[index]
      if (!input) throw new Error(`no title input at index ${index}`)
      const setter = Object.getOwnPropertyDescriptor(
        dom.window.HTMLInputElement.prototype,
        'value'
      )?.set
      setter?.call(input, value)
      input.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
    },
    selectComboboxOption: async (index, optionLabel) => {
      const input = queryComboboxes()[index]
      if (!input) throw new Error(`no combobox at index ${index}`)
      await act(async () => {
        input.dispatchEvent(new dom.window.MouseEvent('mousedown', { bubbles: true, button: 0 }))
        input.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, button: 0 }))
      })
      await act(async () => {
        await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 0))
      })
      const options = [...body().querySelectorAll<HTMLElement>('[role="option"]')]
      const option = options.find((node) => node.textContent?.includes(optionLabel))
      if (!option) throw new Error(`option "${optionLabel}" not found`)
      await act(async () => {
        option.dispatchEvent(new dom.window.MouseEvent('mousedown', { bubbles: true, button: 0 }))
        option.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, button: 0 }))
      })
      await act(async () => {
        await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 0))
      })
    },
    clickConfirm: () => {
      act(() => {
        confirmButton().dispatchEvent(
          new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })
        )
      })
    },
    confirmCalls: (): ImportItemFields[][] => calls,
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
  modalModule = await import('../src/web/features/pages/import-preview-modal.js')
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

describe('ImportPreviewModal', () => {
  it('renders an intent badge for every item', async () => {
    const mounted = await mount(
      preview([
        page({ title: 'Convert me', intent: 'convert', targetType: 'markdown' }),
        page({ title: 'Attach me', intent: 'attach', targetType: null, pageType: 'file' }),
        page({ title: 'File note', intent: 'file-note', targetType: 'file', pageType: 'file' })
      ])
    )
    try {
      const text = mounted.text()
      expect(text).toContain(UI_TEXT.importPreviewIntentConvert)
      expect(text).toContain(UI_TEXT.importPreviewIntentAttach)
      expect(text).toContain(UI_TEXT.importPreviewIntentFileNote)
    } finally {
      mounted.cleanup()
    }
  })

  it('renders every warning, not just the first', async () => {
    const messages = ['first warning', 'second warning', 'third warning']
    const mounted = await mount(
      preview([
        page({
          warnings: messages.map((message, index) => ({ code: `w${index}`, message }))
        })
      ])
    )
    try {
      const text = mounted.text()
      for (const message of messages) {
        expect(text).toContain(message)
      }
    } finally {
      mounted.cleanup()
    }
  })

  it('validates each rename and disables confirm while any title is invalid', async () => {
    const mounted = await mount(
      preview([
        page({ title: 'First' }),
        page({ title: 'Second', intent: 'attach', targetType: null, pageType: 'file' })
      ])
    )
    try {
      // The attach item has no rename field; only the convert item does.
      expect(mounted.inputs().length).toBe(1)
      expect(mounted.confirmButton().disabled).toBe(false)

      mounted.setTitle(0, '')
      expect(mounted.text()).toContain(UI_TEXT.importPreviewRenameInvalid)
      expect(mounted.confirmButton().disabled).toBe(true)

      mounted.setTitle(0, 'A valid title')
      expect(mounted.text()).not.toContain(UI_TEXT.importPreviewRenameInvalid)
      expect(mounted.confirmButton().disabled).toBe(false)
    } finally {
      mounted.cleanup()
    }
  })

  it('sends only changed titles plus the echoed intent and target', async () => {
    const mounted = await mount(
      preview([
        page({ title: 'Original', intent: 'convert', targetType: 'markdown' }),
        page({ title: 'Attached', intent: 'attach', targetType: null, pageType: 'file' })
      ])
    )
    try {
      mounted.setTitle(0, 'Renamed')
      mounted.clickConfirm()
      const calls = mounted.confirmCalls()
      expect(calls.length).toBe(1)
      expect(calls[0]).toEqual([
        { title: 'Renamed', intent: 'convert', targetType: 'markdown' },
        { intent: 'attach' }
      ])
    } finally {
      mounted.cleanup()
    }
  })

  it('selecting an intent or target sends it in the preview request and re-runs preview', async () => {
    const repreviewCalls: ImportItemFields[][] = []
    const mounted = await mount(
      preview([page({ title: 'Doc', intent: 'convert', targetType: 'markdown' })]),
      false,
      (items) => {
        repreviewCalls.push(items)
      }
    )
    try {
      // Comboboxes for one convert item: [intent, target].
      expect(mounted.comboboxes().length).toBe(2)

      await mounted.selectComboboxOption(0, UI_TEXT.importPreviewIntentAttach)
      expect(repreviewCalls.length).toBe(1)
      expect(repreviewCalls[0]).toEqual([{ intent: 'attach' }])

      // Re-mount with a fresh convert preview to test target change independently.
      mounted.cleanup()
      const targetCalls: ImportItemFields[][] = []
      const mounted2 = await mount(
        preview([page({ title: 'Doc', intent: 'convert', targetType: 'markdown' })]),
        false,
        (items) => {
          targetCalls.push(items)
        }
      )
      try {
        await mounted2.selectComboboxOption(1, 'HTML')
        expect(targetCalls.length).toBe(1)
        expect(targetCalls[0]).toEqual([{ intent: 'convert', targetType: 'html' }])
      } finally {
        mounted2.cleanup()
      }
    } finally {
      // mounted may already be cleaned up in the target-change branch.
      try {
        mounted.cleanup()
      } catch {
        // ignore double cleanup
      }
    }
  })
})
