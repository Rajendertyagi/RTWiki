import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { sharedDom } from './utils/dom-harness.js'

/**
 * `useToolbarOverflow` in jsdom, through a probe bar.
 *
 * The regression this guards: the width cache was keyed by array index and
 * never cleared, so when the control list changed (a page-type switch, a
 * language switch) the width measured for the control that *was* at an
 * index was assigned to whatever control moved into that index, and the
 * split was computed from another control's width. Widths are now keyed by
 * the item's stable React key, pruned to the current list on every measure,
 * and invalidated by a theme `cacheKey` change.
 *
 * jsdom has no layout, so `offsetWidth`/`clientWidth` are patched on the
 * prototype to read `data-w`/`data-barw` attributes the probe sets, and
 * `ResizeObserver` is a stub the test fires manually — the same signal a
 * browser sends when a slot mounts, unmounts or resizes.
 */

let dom: ReturnType<typeof sharedDom>
let reactModule: typeof import('react')
let hookModule: typeof import('../src/web/hooks/use-toolbar-overflow.js')

const realConsoleError = console.error
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT
const realResizeObserver = globals.ResizeObserver

interface ProbeItem {
  key: string
  w: number
}

interface ProbeProps {
  items: ProbeItem[]
  barWidth: number
  cacheKey?: string
}

/** Module-level so React never remounts it between renders. */
function Probe({ items, barWidth, cacheKey }: ProbeProps): JSX.Element {
  const React = reactModule
  if (!React || !hookModule) throw new Error('React/hook module not loaded')
  const measured = items.map((item) =>
    React.createElement('span', { key: item.key, 'data-w': item.w }, item.key)
  )
  const { split, barRef, slotProps } = hookModule.useToolbarOverflow(measured, {
    moreButtonWidth: 28,
    cacheKey
  })
  const visible = split === null ? items : items.slice(0, split)
  return React.createElement(
    'div',
    {
      ref: barRef,
      'data-barw': barWidth,
      'data-split': split === null ? 'null' : String(split)
    },
    visible.map((item, index) =>
      React.createElement(
        'span',
        { key: item.key, 'data-w': item.w, ...slotProps(index) },
        item.key
      )
    )
  )
}

interface ProbeMount {
  split: () => string
  visibleKeys: () => string[]
  observedKeys: () => string[]
  rerender: (props: ProbeProps) => Promise<void>
  fireResize: () => Promise<void>
  cleanup: () => void
}

const resizeCallbacks: Array<() => void> = []
const observedElements: HTMLElement[] = []

async function mountProbe(initial: ProbeProps): Promise<ProbeMount> {
  const React = reactModule
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  const observedStart = observedElements.length

  const render = async (props: ProbeProps): Promise<void> => {
    await act(async () => {
      root.render(React.createElement(Probe, props))
    })
  }
  await render(initial)

  const bar = (): HTMLElement | null => container.querySelector('[data-barw]')

  return {
    split: () => bar()?.getAttribute('data-split') ?? 'missing',
    visibleKeys: () =>
      Array.from(container.querySelectorAll<HTMLElement>('[data-w]')).map(
        (el) => el.textContent ?? ''
      ),
    observedKeys: () => observedElements.slice(observedStart).map((el) => el.textContent ?? ''),
    rerender: render,
    fireResize: async () => {
      await act(async () => {
        for (const cb of resizeCallbacks) cb()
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
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number): void => dom.window.clearTimeout(id)
  globals.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
  globals.ResizeObserver = class {
    constructor(cb: () => void) {
      resizeCallbacks.push(cb)
    }
    observe(el: HTMLElement): void {
      observedElements.push(el)
    }
    unobserve(): void {}
    disconnect(): void {}
  }
  Object.defineProperty(dom.window.HTMLElement.prototype, 'offsetWidth', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.w ?? 0)
    }
  })
  Object.defineProperty(dom.window.HTMLElement.prototype, 'clientWidth', {
    configurable: true,
    get(this: HTMLElement): number {
      return Number(this.dataset.barw ?? 0)
    }
  })
  console.error = () => {}
  reactModule = await import('react')
  hookModule = await import('../src/web/hooks/use-toolbar-overflow.js')
})

afterAll(() => {
  console.error = realConsoleError
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
  globals.ResizeObserver = realResizeObserver
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
  // Remove the shadowing own properties so the inherited jsdom getters apply
  // again for every other file in this process.
  Reflect.deleteProperty(dom.window.HTMLElement.prototype, 'offsetWidth')
  Reflect.deleteProperty(dom.window.HTMLElement.prototype, 'clientWidth')
})

describe('useToolbarOverflow width cache (DOM)', () => {
  it('splits when the run does not fit, reserving the more button', async () => {
    const probe = await mountProbe({
      items: [
        { key: 'a', w: 60 },
        { key: 'b', w: 60 },
        { key: 'c', w: 60 }
      ],
      barWidth: 100
    })
    try {
      // 180 > 100; budget 100 - 28 = 72 fits exactly one 60px control.
      expect(probe.split()).toBe('1')
      expect(probe.visibleKeys()).toEqual(['a'])
    } finally {
      probe.cleanup()
    }
  })

  it('does not assign a removed control width to the control that takes its index', async () => {
    const probe = await mountProbe({
      items: [
        { key: 'a', w: 60 },
        { key: 'b', w: 60 },
        { key: 'c', w: 60 }
      ],
      barWidth: 100
    })
    try {
      expect(probe.split()).toBe('1')

      // Control-list change: `a` leaves, `b` and `c` are now 30px each and
      // together fit the bar. The old index-keyed cache held 60/60 for
      // indices 0/1 and would have kept the split at 1.
      await probe.rerender({
        items: [
          { key: 'b', w: 30 },
          { key: 'c', w: 30 }
        ],
        barWidth: 100
      })
      // No manual resize: the changed item list alone must re-run measure
      // and re-observe the new slot spans. Pre-fix this stayed split at 1
      // (and `c` was never observed) until a resize happened to fire.
      expect(probe.split()).toBe('null')
      expect(probe.visibleKeys()).toEqual(['b', 'c'])
      expect(probe.observedKeys()).toContain('b')
      expect(probe.observedKeys()).toContain('c')
    } finally {
      probe.cleanup()
    }
  })

  it('re-measures the whole run when the theme cache key changes', async () => {
    const probe = await mountProbe({
      items: [
        { key: 'a', w: 60 },
        { key: 'b', w: 60 },
        { key: 'c', w: 60 }
      ],
      barWidth: 100,
      cacheKey: 'theme-1'
    })
    try {
      expect(probe.split()).toBe('1')

      // Same controls, narrower under a new theme: 30px each now fit. The
      // tail widths (60) are stale until the cache is invalidated and the
      // split lifted so the tail renders and re-measures.
      await probe.rerender({
        items: [
          { key: 'a', w: 30 },
          { key: 'b', w: 30 },
          { key: 'c', w: 30 }
        ],
        barWidth: 100,
        cacheKey: 'theme-2'
      })
      await probe.fireResize()
      expect(probe.split()).toBe('null')
      expect(probe.visibleKeys()).toEqual(['a', 'b', 'c'])
    } finally {
      probe.cleanup()
    }
  })
})
