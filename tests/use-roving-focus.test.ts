import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { sharedDom } from './utils/dom-harness.js'

/**
 * `useRovingFocus` in jsdom, through a probe bar that renders exactly the
 * focusable controls the hook is told about.
 *
 * The regression this guards: the hook was handed the *resolved* control
 * count, so when the enabled set shrank below the tracked index while the
 * resolved list kept its length, no rendered control matched the index and
 * every control sat at `tabIndex` -1 — the bar lost its only tab stop. The
 * probe's `count` prop is the rendered focusable count, so shrinking it here
 * is the availability/overflow shrink the shell now passes.
 */

let dom: ReturnType<typeof sharedDom>
let reactModule: typeof import('react')
let hookModule: typeof import('../src/web/features/workspace/use-roving-focus.js')

const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realKeyboardEvent = globals.KeyboardEvent
const realNavigator = globals.navigator

/** Module-level so React never remounts it between renders. */
function Probe({ count }: { count: number }): JSX.Element {
  const React = reactModule
  if (!React || !hookModule) throw new Error('React/hook module not loaded')
  const roving = hookModule.useRovingFocus(count)
  return React.createElement(
    'div',
    { role: 'toolbar', ref: roving.setContainer, onKeyDown: roving.onKeyDown },
    Array.from({ length: count }, (_, index) =>
      React.createElement(
        'button',
        { key: index, 'data-toolbar-item': '', tabIndex: roving.tabIndexAt(index) },
        `Item ${index}`
      )
    )
  )
}

interface ProbeMount {
  tabIndexes: () => number[]
  buttons: () => HTMLElement[]
  keydown: (key: string) => void
  rerender: (count: number) => Promise<void>
  cleanup: () => void
}

async function mountProbe(initialCount: number): Promise<ProbeMount> {
  const React = reactModule
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  const render = async (count: number): Promise<void> => {
    await act(async () => {
      root.render(React.createElement(Probe, { count }))
    })
  }
  await render(initialCount)

  const buttons = (): HTMLElement[] =>
    Array.from(container.querySelectorAll<HTMLElement>('button[data-toolbar-item]'))

  return {
    tabIndexes: () => buttons().map((button) => button.tabIndex),
    buttons,
    keydown: (key: string) => {
      const target = dom.window.document.activeElement as HTMLElement | null
      if (!target) throw new Error('no focused element to send the key to')
      act(() => {
        target.dispatchEvent(
          new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
        )
      })
    },
    rerender: render,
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
  globals.KeyboardEvent = dom.window.KeyboardEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number): void => dom.window.clearTimeout(id)
  globals.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
  console.error = () => {}
  reactModule = await import('react')
  hookModule = await import('../src/web/features/workspace/use-roving-focus.js')
})

afterAll(() => {
  console.error = realConsoleError
  globals.KeyboardEvent = realKeyboardEvent
  globals.navigator = realNavigator
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
})

describe('useRovingFocus (DOM)', () => {
  it('starts with the first control as the only tab stop', async () => {
    const probe = await mountProbe(5)
    try {
      expect(probe.tabIndexes()).toEqual([0, -1, -1, -1, -1])
    } finally {
      probe.cleanup()
    }
  })

  it('does not rove on ArrowDown/ArrowUp — those keys belong to menu buttons', async () => {
    const probe = await mountProbe(5)
    try {
      probe.buttons()[0]?.focus()
      probe.keydown('ArrowDown')
      // Focus stayed put and the tab stop did not move: the handler must not
      // claim ArrowDown, so a menu trigger can use it to open its panel.
      expect(dom.window.document.activeElement).toBe(probe.buttons()[0])
      expect(probe.tabIndexes()).toEqual([0, -1, -1, -1, -1])

      probe.keydown('ArrowUp')
      expect(dom.window.document.activeElement).toBe(probe.buttons()[0])
      expect(probe.tabIndexes()).toEqual([0, -1, -1, -1, -1])

      // Horizontal navigation is unaffected.
      probe.keydown('ArrowRight')
      expect(dom.window.document.activeElement).toBe(probe.buttons()[1])
      expect(probe.tabIndexes()).toEqual([-1, 0, -1, -1, -1])
    } finally {
      probe.cleanup()
    }
  })

  it('keeps a tab stop when the rendered set shrinks below the tracked index', async () => {
    const probe = await mountProbe(5)
    try {
      probe.buttons()[0]?.focus()
      probe.keydown('End')
      expect(probe.tabIndexes()).toEqual([-1, -1, -1, -1, 0])

      // Availability shrink: the rendered focusable count drops from 5 to 2
      // while the tracked index is 4. Exactly one control — the last
      // rendered one — must hold the tab stop.
      await probe.rerender(2)
      expect(probe.tabIndexes()).toEqual([-1, 0])
      expect(probe.tabIndexes().filter((value) => value === 0)).toHaveLength(1)

      // Arrow navigation still works from the clamped position. The focused
      // button unmounted in the shrink, so re-enter through the tab stop
      // first, as a keyboard user tabbing back into the bar would.
      probe.buttons()[1]?.focus()
      probe.keydown('ArrowLeft')
      expect(probe.tabIndexes()).toEqual([0, -1])
    } finally {
      probe.cleanup()
    }
  })
})
