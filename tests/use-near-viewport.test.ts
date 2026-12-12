import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { createElement } from 'react'
import { useNearViewport } from '../src/web/hooks/use-near-viewport.js'
import { sharedDom } from './utils/dom-harness.js'

/** Renders the hook's answer as an attribute a test can read. */
function Probe(): React.ReactElement {
  const { ref, nearViewport } = useNearViewport<HTMLDivElement>()
  return createElement('div', { ref, 'data-near': String(nearViewport) })
}

/**
 * The near-viewport gate behind the diagram block's lazy committed render.
 *
 * Two behaviours are pinned: with an `IntersectionObserver` the answer is
 * inactive until the element intersects (within the 400px margin), then
 * latches active; without one (jsdom, older engines) it is active
 * immediately, because gating on an observer that can never fire would
 * leave every diagram permanently unrendered.
 */

let dom: ReturnType<typeof sharedDom>
const realConsoleError = console.error

class FakeObserver {
  static instances: FakeObserver[] = []
  callback: IntersectionObserverCallback
  observed = new Set<Element>()
  disconnected = false
  rootMargin: string | undefined
  constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
    this.callback = callback
    this.rootMargin = options?.rootMargin
    FakeObserver.instances.push(this)
  }
  observe(element: Element): void {
    this.observed.add(element)
  }
  unobserve(element: Element): void {
    this.observed.delete(element)
  }
  disconnect(): void {
    this.disconnected = true
    this.observed.clear()
  }
  fire(element: Element, isIntersecting: boolean): void {
    this.callback(
      [{ target: element, isIntersecting } as IntersectionObserverEntry],
      this as unknown as IntersectionObserver
    )
  }
}

const globals = globalThis as unknown as Record<string, unknown>
let realObserver: unknown

beforeAll(() => {
  dom = sharedDom()
  realObserver = globals.IntersectionObserver
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.navigator = dom.window.navigator
  globals.IS_REACT_ACT_ENVIRONMENT = true
  globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
    dom.window.setTimeout(() => cb(Date.now()), 0) as unknown as number
  globals.cancelAnimationFrame = (id: number): void => dom.window.clearTimeout(id)
  console.error = () => {}
})

afterAll(() => {
  console.error = realConsoleError
  if (realObserver === undefined) delete globals.IntersectionObserver
  else globals.IntersectionObserver = realObserver
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
})

async function mountProbe(): Promise<{
  container: HTMLElement
  near: () => boolean
  cleanup: () => Promise<void>
}> {
  const React = await import('react')
  const { act } = React as unknown as { act: (cb: () => Promise<void>) => Promise<void> }
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)
  await act(async () => {
    root.render(createElement(Probe))
  })
  return {
    container,
    near: () => container.querySelector('[data-near="true"]') !== null,
    cleanup: async () => {
      await act(async () => {
        root.unmount()
      })
      container.remove()
    }
  }
}

describe('useNearViewport', () => {
  it('is inactive until the element intersects, then latches active', async () => {
    FakeObserver.instances = []
    globals.IntersectionObserver = FakeObserver
    const m = await mountProbe()
    expect(m.near()).toBe(false)

    const target = m.container.firstElementChild as HTMLElement
    const observer = FakeObserver.instances.find((o) => o.observed.has(target))
    expect(observer, 'the probe element was never observed').toBeDefined()
    expect(observer?.rootMargin).toBe('400px')

    observer?.fire(target, false)
    expect(m.near()).toBe(false)

    const React = await import('react')
    const { act } = React as unknown as { act: (cb: () => Promise<void>) => Promise<void> }
    await act(async () => {
      observer?.fire(target, true)
    })
    expect(m.near()).toBe(true)
    expect(observer?.disconnected, 'the observer did not disconnect after latching').toBe(true)

    await m.cleanup()
  })

  it('is active immediately where IntersectionObserver does not exist', async () => {
    delete globals.IntersectionObserver
    const m = await mountProbe()
    expect(m.near()).toBe(true)
    await m.cleanup()
  })
})
