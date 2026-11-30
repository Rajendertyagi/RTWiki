import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { UI_TEXT } from '../src/web/config/index.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The active-content badge is a status/control surface over state the HTML
 * editor already owns. These tests mount the real component in jsdom so the
 * badge text, its active colour state and the menu's toggle wiring are all
 * exercised — a dictionary-only test would pass while the menu item called the
 * wrong handler or the badge reported the wrong state.
 *
 * The DOM is the process-wide shared one (`utils/dom-harness.ts` explains why)
 * and is never closed. Globals installed for React/Mantine are restored on
 * teardown so a later file sees the environment it would have without this one.
 */

let dom: ReturnType<typeof sharedDom>
let badgeModule: typeof import('../src/web/components/active-content-badge.js')
let preexistingRootDataAttrs: string[] = []
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator

interface Mounted {
  badge: () => HTMLElement
  text: () => string
  menuItem: () => HTMLElement | null
  clickBadge: () => void
  clickMenuItem: () => void
  cleanup: () => void
}

async function mount(enabled: boolean, onToggle: () => void): Promise<Mounted> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  const { ActiveContentBadge } = badgeModule

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(ActiveContentBadge, {
          entries: [
            {
              id: 'js',
              label: UI_TEXT.activeContentJsItem,
              enabled,
              onToggle
            }
          ],
          summary: enabled ? UI_TEXT.activeContentJsOn : UI_TEXT.activeContentJsOff,
          label: UI_TEXT.activeContentBadgeLabel
        })
      )
    )
  })

  const body = (): HTMLElement => dom.window.document.body
  const badge = (): HTMLElement => {
    const found = body().querySelector('[data-testid="active-content-badge"]')
    if (!found) throw new Error('badge target not rendered')
    return found as HTMLElement
  }
  const click = (element: HTMLElement): void => {
    act(() => {
      element.click()
    })
  }

  return {
    badge,
    text: (): string => body().textContent ?? '',
    menuItem: (): HTMLElement | null =>
      body().querySelector('[data-testid="active-content-badge-js"]') as HTMLElement | null,
    clickBadge: () => click(badge()),
    clickMenuItem: () => {
      const item = body().querySelector('[data-testid="active-content-badge-js"]')
      if (!item) throw new Error('menu item not rendered')
      click(item as HTMLElement)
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
  console.error = () => {}
  badgeModule = await import('../src/web/components/active-content-badge.js')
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
  // MantineProvider writes `data-mantine-color-scheme` onto the shared
  // document element. Remove anything this file added so later files that
  // assert the document is clean see the environment they would have without
  // this one — the same contract import-preview-modal.test.ts honours.
  const root = dom.window.document.documentElement
  for (const name of root.getAttributeNames()) {
    if (name.startsWith('data-') && !preexistingRootDataAttrs.includes(name)) {
      root.removeAttribute(name)
    }
  }
})

describe('active-content badge state derivation', () => {
  it('is inactive when no active content is enabled', () => {
    expect(
      badgeModule.deriveActiveContentState([
        { id: 'js', label: 'JavaScript', enabled: false, onToggle: () => {} }
      ]).active
    ).toBe(false)
  })

  it('is active when at least one kind of active content is enabled', () => {
    expect(
      badgeModule.deriveActiveContentState([
        { id: 'js', label: 'JavaScript', enabled: false, onToggle: () => {} },
        { id: 'render', label: 'Render', enabled: true, onToggle: () => {} }
      ]).active
    ).toBe(true)
  })
})

describe('ActiveContentBadge', () => {
  it('reports the disabled JavaScript state on the badge', async () => {
    const mounted = await mount(false, () => {})
    try {
      expect(mounted.text()).toContain(UI_TEXT.activeContentJsOff)
      expect(mounted.badge().getAttribute('data-active')).toBe('false')
      expect(mounted.badge().getAttribute('aria-label')).toBe(UI_TEXT.activeContentBadgeLabel)
    } finally {
      mounted.cleanup()
    }
  })

  it('reports the enabled JavaScript state on the badge', async () => {
    const mounted = await mount(true, () => {})
    try {
      expect(mounted.text()).toContain(UI_TEXT.activeContentJsOn)
      expect(mounted.badge().getAttribute('data-active')).toBe('true')
    } finally {
      mounted.cleanup()
    }
  })

  it('calls the owner-supplied toggle when its menu item is clicked', async () => {
    let calls = 0
    const mounted = await mount(false, () => {
      calls += 1
    })
    try {
      mounted.clickBadge()
      expect(mounted.menuItem()).not.toBeNull()
      mounted.clickMenuItem()
      expect(calls).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })
})
