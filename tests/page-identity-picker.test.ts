import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page } from '../src/shared/contracts/pages.js'
import type { NoteColor, NoteIcon } from '../src/shared/schemas/note-identity.js'
import { NOTE_COLOR_LABELS, NOTE_ICON_LABELS } from '../src/web/config/index.js'
import type { PagesController } from '../src/web/hooks/use-pages-controller.js'
import { usePagesController } from '../src/web/hooks/use-pages-controller.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The icon/colour picker is the user-facing half of Phase 8. These tests mount
 * the real component in jsdom (MantineProvider + createRoot + act) so the
 * popover, the icon grid, the swatches and the Clear action are exercised as a
 * user would exercise them — a dictionary-only test would pass while a menu
 * item called the wrong handler or sent the wrong values.
 *
 * A second block mounts the real `usePagesController` with a mocked `fetch` to
 * prove the picker's save goes through the one versioned `updatePage` path: a
 * success re-baselines from the server page, and a 409 is surfaced through
 * `mutationError` without changing local identity state.
 *
 * The DOM is the process-wide shared one (`utils/dom-harness.ts` explains why)
 * and is never closed. Globals installed for React/Mantine are restored on
 * teardown so a later file sees the environment it would have without this one.
 */

let dom: ReturnType<typeof sharedDom>
let reactModule: typeof import('react')
let pickerModule: typeof import('../src/web/components/page-identity-picker.js')

const realFetch = globalThis.fetch
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator
const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

interface PickerMount {
  target: () => HTMLElement
  dropdown: () => HTMLElement | null
  clickTarget: () => void
  clickTestId: (id: string) => void
  text: () => string
  cleanup: () => void
}

interface HarnessProps {
  initialIcon: NoteIcon | null
  initialColor: NoteColor | null
  save: (icon: NoteIcon | null, color: NoteColor | null) => Promise<boolean>
}

/** Module-level so React never remounts it between renders. */
function PickerHarness({ initialIcon, initialColor, save }: HarnessProps): JSX.Element {
  const React = reactModule
  if (!React) throw new Error('React module not loaded')
  const [icon, setIcon] = React.useState<NoteIcon | null>(initialIcon)
  const [color, setColor] = React.useState<NoteColor | null>(initialColor)
  const onChange = async (nextIcon: NoteIcon | null, nextColor: NoteColor | null) => {
    const saved = await save(nextIcon, nextColor)
    // The real controller merges the server page on success. Mirror that here
    // so a rejected write (a 409) leaves the last server-known values on screen.
    if (saved) {
      setIcon(nextIcon)
      setColor(nextColor)
    }
    return saved
  }
  return React.createElement(pickerModule.PageIdentityPicker, {
    pageType: 'rich',
    icon,
    color,
    onChange
  })
}

async function mountPicker(props: HarnessProps): Promise<PickerMount> {
  const React = reactModule
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(PickerHarness, props)
      )
    )
  })

  const byTestId = (id: string): HTMLElement => {
    const found = dom.window.document.querySelector(`[data-testid="${id}"]`)
    if (!found) throw new Error(`missing element ${id}`)
    return found as HTMLElement
  }
  const click = (element: HTMLElement): void => {
    act(() => {
      element.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }))
    })
  }

  return {
    target: () => byTestId('page-identity-picker-target'),
    dropdown: () =>
      dom.window.document.querySelector(
        '[data-testid="page-identity-picker-dropdown"]'
      ) as HTMLElement | null,
    clickTarget: () => click(byTestId('page-identity-picker-target')),
    clickTestId: (id) => click(byTestId(id)),
    text: () => dom.window.document.body.textContent ?? '',
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

// --- Controller harness (versioned save path) ---

const now = new Date().toISOString()
let capturedController: PagesController | null = null

function controllerPage(id: string, icon: NoteIcon | null, color: NoteColor | null): Page {
  return {
    id,
    title: 'Identity page',
    content: '',
    preview: '',
    pageType: 'rich',
    parentId: null,
    position: 0,
    createdAt: now,
    updatedAt: now,
    deletedAt: null,
    version: 1,
    icon,
    color,
    isTemplate: false,
    isSnippet: false
  }
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

function ControllerHarness(): JSX.Element {
  const React = reactModule
  if (!React) throw new Error('React module not loaded')
  const controller = usePagesController()
  capturedController = controller
  return React.createElement(
    'div',
    null,
    React.createElement(
      'span',
      { 'data-testid': 'identity-icon' },
      controller.selectedPage?.icon ?? 'none'
    ),
    React.createElement(
      'span',
      { 'data-testid': 'identity-color' },
      controller.selectedPage?.color ?? 'none'
    ),
    React.createElement('span', { 'data-testid': 'mutation-error' }, controller.mutationError ?? '')
  )
}

interface ControllerMount {
  controller: () => PagesController
  text: (id: string) => string
  cleanup: () => void
}

async function mountController(page: Page, conflict: boolean): Promise<ControllerMount> {
  const React = reactModule
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')

  const { pageDocumentToSummary } = await import('../src/shared/schemas/pages.js')
  const { appQueryClient } = await import('../src/web/services/query-client.js')
  appQueryClient.clear()

  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : String(input)
    const method = init?.method ?? 'GET'
    if (method === 'GET' && url === `/api/pages/${page.id}`) {
      return jsonResponse({ page })
    }
    if (method === 'GET' && (url === '/api/pages/tree' || url.startsWith('/api/pages?'))) {
      return jsonResponse({ pages: [pageDocumentToSummary(page)], total: 1 })
    }
    if (method === 'PATCH' && url.includes('/api/pages/')) {
      if (conflict) return jsonResponse({ error: 'Page was changed elsewhere.' }, 409)
      const patch = JSON.parse(String(init?.body)) as {
        icon: NoteIcon | null
        color: NoteColor | null
      }
      return jsonResponse({
        page: { ...page, icon: patch.icon, color: patch.color, version: page.version + 1 }
      })
    }
    throw new Error(`unexpected fetch ${method} ${url}`)
  }) as typeof fetch

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(React.createElement(MantineProvider, null, React.createElement(ControllerHarness)))
  })
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, 0))
  })
  await act(async () => {
    capturedController?.selectPage(page.id)
  })
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, 0))
  })

  const byTestId = (id: string): HTMLElement => {
    const found = dom.window.document.querySelector(`[data-testid="${id}"]`)
    if (!found) throw new Error(`missing element ${id}`)
    return found as HTMLElement
  }

  return {
    controller: () => {
      if (!capturedController) throw new Error('controller not captured')
      return capturedController
    },
    text: (id) => byTestId(id).textContent ?? '',
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
      globalThis.fetch = realFetch
    }
  }
}

beforeAll(async () => {
  dom = sharedDom()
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
  reactModule = await import('react')
  pickerModule = await import('../src/web/components/page-identity-picker.js')
})

afterAll(() => {
  console.error = realConsoleError
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
  globalThis.fetch = realFetch
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-')) root.removeAttribute(name)
  }
})

describe('PageIdentityPicker (DOM)', () => {
  it('opens the popover from the header target', async () => {
    const mounted = await mountPicker({
      initialIcon: null,
      initialColor: null,
      save: async () => true
    })
    try {
      expect(mounted.dropdown()).toBeNull()
      mounted.clickTarget()
      expect(mounted.dropdown()).not.toBeNull()
      expect(mounted.text()).toContain('Icon')
      expect(mounted.text()).toContain('Colour')
    } finally {
      mounted.cleanup()
    }
  })

  it('sends the chosen icon with the current colour preserved', async () => {
    const calls: Array<[NoteIcon | null, NoteColor | null]> = []
    const mounted = await mountPicker({
      initialIcon: null,
      initialColor: 'grape',
      save: async (icon, color) => {
        calls.push([icon, color])
        return true
      }
    })
    try {
      mounted.clickTarget()
      mounted.clickTestId('page-identity-icon-star')
      expect(calls).toEqual([['star', 'grape']])
    } finally {
      mounted.cleanup()
    }
  })

  it('sends the chosen colour with the current icon preserved', async () => {
    const calls: Array<[NoteIcon | null, NoteColor | null]> = []
    const mounted = await mountPicker({
      initialIcon: 'rocket',
      initialColor: null,
      save: async (icon, color) => {
        calls.push([icon, color])
        return true
      }
    })
    try {
      mounted.clickTarget()
      mounted.clickTestId('page-identity-color-teal')
      expect(calls).toEqual([['rocket', 'teal']])
    } finally {
      mounted.cleanup()
    }
  })

  it('clears both values to null', async () => {
    const calls: Array<[NoteIcon | null, NoteColor | null]> = []
    const mounted = await mountPicker({
      initialIcon: 'star',
      initialColor: 'grape',
      save: async (icon, color) => {
        calls.push([icon, color])
        return true
      }
    })
    try {
      mounted.clickTarget()
      mounted.clickTestId('page-identity-clear')
      expect(calls).toEqual([[null, null]])
    } finally {
      mounted.cleanup()
    }
  })

  it('keeps the last server-known values when the save is refused (409)', async () => {
    const mounted = await mountPicker({
      initialIcon: 'star',
      initialColor: 'grape',
      save: async () => false
    })
    try {
      mounted.clickTarget()
      mounted.clickTestId('page-identity-icon-rocket')
      // The rejected choice is never rendered as saved: the picker re-baselines
      // from the server page it was last given.
      expect(mounted.target().querySelector('.tabler-icon-star')).not.toBeNull()
      expect(mounted.target().querySelector('.tabler-icon-rocket')).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('uses friendly dictionary labels for icon and colour aria-labels', async () => {
    const mounted = await mountPicker({
      initialIcon: null,
      initialColor: null,
      save: async () => true
    })
    try {
      mounted.clickTarget()
      for (const [key, label] of Object.entries(NOTE_ICON_LABELS)) {
        const button = dom.window.document.querySelector(
          `[data-testid="page-identity-icon-${key}"]`
        )
        expect(button?.getAttribute('aria-label')).toBe(label)
        expect(label).not.toBe(key)
      }
      for (const [key, label] of Object.entries(NOTE_COLOR_LABELS)) {
        const button = dom.window.document.querySelector(
          `[data-testid="page-identity-color-${key}"]`
        )
        expect(button?.getAttribute('aria-label')).toBe(label)
        expect(label).not.toBe(key)
      }
    } finally {
      mounted.cleanup()
    }
  })
})

describe('savePageIdentity (versioned save path)', () => {
  it('re-baselines the picker from the server page on success', async () => {
    const mounted = await mountController(controllerPage('p-success', null, null), false)
    try {
      let savedPage: unknown = null
      const { act } = reactModule as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      await act(async () => {
        savedPage = await mounted.controller().savePageIdentity('p-success', 'heart', 'blue')
      })
      expect(savedPage).not.toBeNull()
      expect(mounted.text('identity-icon')).toBe('heart')
      expect(mounted.text('identity-color')).toBe('blue')
      expect(mounted.text('mutation-error')).toBe('')
    } finally {
      mounted.cleanup()
    }
  })

  it('surfaces a 409 and leaves local identity state unchanged', async () => {
    const mounted = await mountController(controllerPage('p-conflict', 'star', 'grape'), true)
    try {
      let savedPage: unknown = 'unset'
      const { act } = reactModule as unknown as {
        act: (cb: () => void | Promise<void>) => Promise<void>
      }
      await act(async () => {
        savedPage = await mounted.controller().savePageIdentity('p-conflict', 'rocket', 'red')
      })
      expect(savedPage).toBeNull()
      expect(mounted.text('mutation-error')).toBe('Page was changed elsewhere.')
      expect(mounted.text('identity-icon')).toBe('star')
      expect(mounted.text('identity-color')).toBe('grape')
    } finally {
      mounted.cleanup()
    }
  })
})
