import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Mounts the real Code Note workspace in jsdom. The point is to exercise the
 * seams a pure test cannot: CodeMirror's line-number gutter, the plain-text
 * fallback for a language with no grammar, and the switch to a read-only
 * preview with the editor mounted but hidden.
 */

let dom: ReturnType<typeof sharedDom>
let workspaceModule: typeof import('../src/web/features/code/code-note-workspace.js')
let preexistingRootDataAttrs: string[] = []
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realNavigator = globalThis.navigator

beforeAll(async () => {
  dom = sharedDom()
  // MantineProvider writes `data-mantine-color-scheme` onto the shared DOM's
  // root. Restore it on teardown so a later file that asserts "no data attrs
  // on the document" sees the document it would have seen without this file.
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
  workspaceModule = await import('../src/web/features/code/code-note-workspace.js')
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

interface Mounted {
  container: HTMLElement
  click: (testId: string) => Promise<void>
  cleanup: () => void
  getCapabilities: () =>
    | import('../src/web/features/workspace/capabilities.js').EditorCapabilities
    | null
}

interface WrapperProps {
  React: typeof import('react')
  MantineProvider: typeof import('@mantine/core').MantineProvider
  Workspace: typeof import('../src/web/features/code/code-note-workspace.js').default
  storedContent: string
  onCapabilitiesReady: (
    next: import('../src/web/features/workspace/capabilities.js').EditorCapabilities | null
  ) => void
}

function Wrapper(props: WrapperProps): import('react').ReactElement {
  const [viewSwitch, setViewSwitch] = props.React.useState<import('react').ReactNode>(null)
  // Stable callback: the workspace publishes its view switch from an effect that
  // depends on this prop. A fresh inline arrow each render would re-run that
  // effect, call setViewSwitch, re-render, and loop forever. The real app passes
  // a stable state setter (setCodeViewSwitch), so mirror that here.
  const onViewSwitchReady = props.React.useCallback(
    (node: import('react').ReactNode | null): void => {
      setViewSwitch(node)
    },
    []
  )
  return props.React.createElement(
    props.MantineProvider,
    null,
    props.React.createElement(
      'div',
      null,
      props.React.createElement('div', { 'data-testid': 'toolbar-slot' }, viewSwitch),
      props.React.createElement(props.Workspace, {
        pageId: '11111111-1111-4111-8111-111111111111',
        storedContent: props.storedContent,
        onCapabilitiesReady: props.onCapabilitiesReady,
        onViewSwitchReady
      })
    )
  )
}

async function mount(storedContent: string): Promise<Mounted> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { MantineProvider } = await import('@mantine/core')
  const { createRoot } = await import('react-dom/client')
  let capabilities:
    | import('../src/web/features/workspace/capabilities.js').EditorCapabilities
    | null = null
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  await act(async () => {
    root.render(
      React.createElement(Wrapper, {
        React,
        MantineProvider,
        Workspace: workspaceModule.default,
        storedContent,
        onCapabilitiesReady: (
          next: import('../src/web/features/workspace/capabilities.js').EditorCapabilities | null
        ) => {
          capabilities = next
        }
      })
    )
  })
  return {
    container,
    click: async (testId: string) => {
      const element = container.querySelector(`[data-testid="${testId}"]`)
      if (!element) throw new Error(`no element for ${testId}`)
      await act(async () => {
        element.dispatchEvent(
          new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })
        )
      })
    },
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    },
    getCapabilities: () => capabilities
  }
}

function stored(language: string, source: string): string {
  return JSON.stringify({ version: 1, language, source })
}

async function waitForElement(
  container: HTMLElement,
  selector: string,
  timeoutMs: number,
  timeoutMessage: string
): Promise<Element> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const element = container.querySelector(selector)
    if (element) return element
    await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 25))
  }
  throw new Error(timeoutMessage)
}

describe('CodeNoteWorkspace', () => {
  it('renders line numbers and falls back to plain text for an unknown language', async () => {
    const mounted = await mount(stored('rust', 'fn main() {}'))
    try {
      expect(mounted.container.querySelector('[data-testid="code-note-workspace"]')).not.toBeNull()
      expect(mounted.container.querySelector('.cm-editor')).not.toBeNull()
      expect(mounted.container.querySelector('.cm-lineNumbers')).not.toBeNull()
      expect(
        mounted.container.querySelector('[data-testid="code-note-grammar-hint"]')
      ).not.toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('uses a real grammar for JavaScript without a fallback hint', async () => {
    const mounted = await mount(stored('js', 'const x = 1'))
    try {
      expect(mounted.container.querySelector('.cm-editor')).not.toBeNull()
      expect(mounted.container.querySelector('[data-testid="code-note-grammar-hint"]')).toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('switches to a read-only highlighted preview with the editor mounted but hidden', async () => {
    const mounted = await mount(stored('javascript', 'const x = 1'))
    try {
      const editorHost = mounted.container.querySelector('[data-testid="code-editor-javascript"]')
      const paneClassBefore = editorHost?.parentElement?.className ?? ''
      await mounted.click('code-note-preview-button')
      // The preview highlight is asynchronous (one lazy Shiki service).
      const preview = await waitForElement(
        mounted.container,
        '[data-testid="code-note-preview"] .shiki',
        5000,
        'timed out waiting for Shiki-highlighted code preview'
      )
      const previewRoot = mounted.container.querySelector('[data-testid="code-note-preview"]')
      expect(previewRoot).not.toBeNull()
      expect(previewRoot?.getAttribute('aria-readonly')).toBe('true')
      // The editor stays mounted (undo/caret survive) with its pane hidden by
      // class — the same mounted-hidden pattern the HTML/Render panes use.
      // The pane's class changes on the switch (the hidden class is added);
      // the browser spec proves the real `display: none` in a real engine.
      expect(mounted.container.querySelector('.cm-editor')).not.toBeNull()
      expect(editorHost?.parentElement?.className).not.toBe(paneClassBefore)
      expect(preview).not.toBeNull()
    } finally {
      mounted.cleanup()
    }
  })

  it('preserves malformed stored content verbatim without executing it', async () => {
    const raw = '<script>window.__pwned = true</script>'
    const mounted = await mount(raw)
    try {
      const preserved = mounted.container.querySelector('[data-testid="code-note-preserved-raw"]')
      expect(preserved?.textContent).toBe(raw)
      expect(mounted.container.querySelector('script')).toBeNull()
      expect((globalThis as unknown as Record<string, unknown>).__pwned).toBeUndefined()
    } finally {
      mounted.cleanup()
    }
  })

  it('reconfigures word wrap and indent without remounting or resetting the draft', async () => {
    const { EditorView } = await import('@codemirror/view')
    const { indentUnit } = await import('@codemirror/language')
    const { loadEditorPreferences, setWordWrap } = await import(
      '../src/web/features/workspace/editor-preferences.js'
    )
    const React = await import('react')
    const { act } = React as unknown as {
      act: (cb: () => void | Promise<void>) => Promise<void>
    }

    const initialWrap = loadEditorPreferences().wordWrap
    const mounted = await mount(stored('javascript', 'const x = 1'))
    try {
      const editorHost = mounted.container.querySelector('.cm-editor')
      expect(editorHost).not.toBeNull()
      if (!editorHost) throw new Error('missing cm-editor')
      const view = EditorView.findFromDOM(editorHost as HTMLElement)
      expect(view).not.toBeNull()
      if (!view) throw new Error('missing CodeMirror view')

      const contentBefore = view.state.doc.toString()
      const cmContent = mounted.container.querySelector('.cm-content')
      expect(cmContent?.classList.contains('cm-lineWrapping')).toBe(initialWrap)

      // Toggle word wrap through the shared capability (same path as toolbar).
      const capabilities = mounted.getCapabilities()
      expect(capabilities).not.toBeNull()
      await act(async () => {
        capabilities?.commands['ide.wordWrap']?.()
      })
      await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 0))

      const editorHostAfterWrap = mounted.container.querySelector('.cm-editor')
      expect(editorHostAfterWrap).toBe(editorHost)
      const cmContentAfterWrap = mounted.container.querySelector('.cm-content')
      expect(cmContentAfterWrap?.classList.contains('cm-lineWrapping')).toBe(!initialWrap)
      expect(EditorView.findFromDOM(editorHost as HTMLElement)?.state.doc.toString()).toBe(
        contentBefore
      )

      // Change indent via the Select. Mantine may place data-testid on the wrapper or
      // the input depending on version; accept either. Drive a change and assert the
      // view reconfigures without remount or draft reset.
      const indentWrapper = mounted.container.querySelector('[data-testid="code-note-indent"]')
      const indentInput = (
        indentWrapper?.matches('input')
          ? indentWrapper
          : (indentWrapper?.querySelector('input') ??
            mounted.container.querySelector('input[data-testid="code-note-indent"]'))
      ) as HTMLInputElement | null
      expect(indentInput).not.toBeNull()
      if (!indentInput) throw new Error('missing indent input')

      await act(async () => {
        indentInput.focus()
        indentInput.dispatchEvent(
          new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })
        )
      })
      await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 20))

      // Pick the "4 spaces" option deterministically. The fallback value-setter
      // path is not reliable for Mantine Select (it sets display text, not the
      // data value), so fail loudly if the option never renders.
      let option: Element | undefined
      for (let attempt = 0; attempt < 20; attempt += 1) {
        option = Array.from(dom.window.document.querySelectorAll('[role="option"]')).find((el) =>
          el.textContent?.includes('4 spaces')
        )
        if (option) break
        await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 25))
      }
      if (!option) {
        throw new Error('indent option "4 spaces" did not render; cannot assert reconfiguration')
      }
      const selectedOption = option
      await act(async () => {
        selectedOption.dispatchEvent(
          new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })
        )
      })
      await new Promise<void>((resolve) => dom.window.setTimeout(resolve, 30))

      const editorHostAfterIndent = mounted.container.querySelector('.cm-editor')
      expect(editorHostAfterIndent).toBe(editorHost)
      const viewAfter = EditorView.findFromDOM(editorHost as HTMLElement)
      expect(viewAfter?.state.doc.toString()).toBe(contentBefore)
      // Guards the indent reconfigure effect in use-codemirror.ts: without it the
      // compartment stays at its initial value ('  ') and this assertion fails.
      const currentIndent = viewAfter?.state.facet(indentUnit)
      expect(currentIndent).toBe('    ')
    } finally {
      // Restore global preference to avoid leaking into other tests.
      setWordWrap(initialWrap)
      mounted.cleanup()
    }
  })
})
