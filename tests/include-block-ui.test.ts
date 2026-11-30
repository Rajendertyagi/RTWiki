import { afterAll, beforeAll, describe, expect, it, spyOn } from 'bun:test'
import { UI_TEXT } from '../src/web/config/index.js'
import type { IncludePage } from '../src/web/features/rich-editor/blocks/include-resolution.js'
import * as includeResolution from '../src/web/features/rich-editor/blocks/include-resolution.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Renders the Include block render component in jsdom with a mocked
 * IncludeContext. The block is read-only: it must never mount an editor or
 * autosave lifecycle, and it must render a clear state for every resolution.
 */

const { IncludeBlockRender, IncludeContext } = await import(
  '../src/web/features/rich-editor/blocks/include-block.js'
)
type IncludeContextValue =
  import('../src/web/features/rich-editor/blocks/include-block.js').IncludeContextValue

let dom: ReturnType<typeof sharedDom>
let preexistingRootDataAttrs: string[] = []
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator

interface Mounted {
  container: HTMLElement
  cleanup: () => void
}

function richPage(id: string, title: string, content: string): IncludePage {
  return { id, title, pageType: 'rich', content, deletedAt: null }
}

async function mountInclude(
  targetId: string,
  pages: IncludePage[],
  hostPageId = 'host'
): Promise<Mounted> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')

  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  const editor = {
    removeBlocks: () => {},
    updateBlock: () => {}
  }
  const block = {
    type: 'include',
    props: { targetId },
    content: []
  }
  const ctx: IncludeContextValue = {
    pages,
    hostPageId,
    openPage: () => {}
  }

  await act(async () => {
    root.render(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(
          IncludeContext.Provider,
          { value: ctx },
          React.createElement(IncludeBlockRender, {
            block,
            editor,
            contentRef: () => {}
          })
        )
      )
    )
  })

  return {
    container,
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

beforeAll(() => {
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

const RICH_CONTENT = JSON.stringify([
  { type: 'paragraph', content: [{ type: 'text', text: 'Hello from target', styles: {} }] }
])

describe('Include block UI states', () => {
  it('renders a picker when no target is selected', async () => {
    const mounted = await mountInclude('', [richPage('p1', 'Page One', RICH_CONTENT)])
    try {
      expect(mounted.container.querySelector('[data-testid="include-picker"]')).not.toBeNull()
      expect(mounted.container.textContent ?? '').not.toContain(UI_TEXT.includeReadOnlyBadge)
    } finally {
      mounted.cleanup()
    }
  })

  it('renders a read-only card for a normal resolved target', async () => {
    const mounted = await mountInclude('p1', [richPage('p1', 'Page One', RICH_CONTENT)])
    try {
      const card = mounted.container.querySelector('[data-testid="include-card"]')
      expect(card).not.toBeNull()
      expect(card?.getAttribute('data-readonly')).toBe('true')
      expect(mounted.container.textContent ?? '').toContain('Page One')
      expect(mounted.container.textContent ?? '').toContain('Hello from target')
      expect(mounted.container.textContent ?? '').toContain(UI_TEXT.includeReadOnlyBadge)
      expect(mounted.container.querySelector('[data-testid="include-open"]')).not.toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('renders a missing-target state', async () => {
    const mounted = await mountInclude('missing-id', [])
    try {
      expect(mounted.container.querySelector('[data-testid="include-missing"]')).not.toBeNull()
      expect(mounted.container.textContent ?? '').toContain(UI_TEXT.includeMissingLabel)
      expect(mounted.container.textContent ?? '').toContain('missing-id')
    } finally {
      mounted.cleanup()
    }
  })

  it('renders a cycle state', async () => {
    const mounted = await mountInclude('host', [richPage('host', 'Host', RICH_CONTENT)], 'host')
    try {
      expect(mounted.container.querySelector('[data-testid="include-cycle"]')).not.toBeNull()
      expect(mounted.container.textContent ?? '').toContain(UI_TEXT.includeCycleLabel)
    } finally {
      mounted.cleanup()
    }
  })

  it('renders a too-deep state', async () => {
    const spy = spyOn(includeResolution, 'resolveInclude').mockReturnValue({ kind: 'too-deep' })
    try {
      const mounted = await mountInclude('deep-target', [])
      try {
        expect(mounted.container.querySelector('[data-testid="include-too-deep"]')).not.toBeNull()
        expect(mounted.container.textContent ?? '').toContain(UI_TEXT.includeTooDeepLabel)
      } finally {
        mounted.cleanup()
      }
    } finally {
      spy.mockRestore()
    }
  })

  it('renders an excluded state for Render Notes', async () => {
    const mounted = await mountInclude('render-page', [
      { id: 'render-page', title: 'Render', pageType: 'render', content: '', deletedAt: null }
    ])
    try {
      expect(mounted.container.querySelector('[data-testid="include-excluded"]')).not.toBeNull()
      expect(mounted.container.textContent ?? '').toContain(UI_TEXT.includeExcludedLabel)
    } finally {
      mounted.cleanup()
    }
  })

  it('renders metadata-only preview for file notes', async () => {
    const mounted = await mountInclude('file1', [
      {
        id: 'file1',
        title: 'PDF',
        pageType: 'file',
        content: JSON.stringify({
          version: 1,
          attachmentUrl: '/api/attachments/abc123',
          displayName: 'notes.pdf',
          detectedFormat: 'application/pdf'
        }),
        deletedAt: null
      }
    ])
    try {
      const card = mounted.container.querySelector('[data-testid="include-card"]')
      expect(card).not.toBeNull()
      expect(mounted.container.textContent ?? '').toContain(UI_TEXT.includeReadOnlyBadge)
      expect(mounted.container.textContent ?? '').toContain('notes.pdf')
      expect(mounted.container.textContent ?? '').not.toContain('Preview not available')
    } finally {
      mounted.cleanup()
    }
  })
})
