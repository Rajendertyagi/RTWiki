import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { sharedDom } from './utils/dom-harness.js'

/**
 * The two Phase M0 seams on the shared CodeMirror component: `extraKeys.run`
 * widened to CodeMirror's `Command` (it receives the `EditorView`), and
 * `extraExtensions` delivered through a compartment (the view is built once,
 * so later arrays reconfigure it in place).
 *
 * Mounts the real `CodeEditor` in jsdom, following the harness style of
 * `code-note-workspace.test.ts` / `html-active-content-badge.test.ts`: the
 * process-wide shared DOM, globals restored on teardown.
 */

let dom: ReturnType<typeof sharedDom>
let codeEditorModule: typeof import('../src/web/features/html-editor/code-editor.js')
const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realKeyboardEvent = globalThis.KeyboardEvent
const realNavigator = globalThis.navigator
const realResizeObserver = globalThis.ResizeObserver

beforeAll(async () => {
  dom = sharedDom()
  const globals = globalThis as unknown as Record<string, unknown>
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
  codeEditorModule = await import('../src/web/features/html-editor/code-editor.js')
})

afterAll(() => {
  console.error = realConsoleError
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.KeyboardEvent = realKeyboardEvent
  globals.navigator = realNavigator
  delete globals.IS_REACT_ACT_ENVIRONMENT
  globals.ResizeObserver = realResizeObserver
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
})

type CodeEditorProps = import('../src/web/features/html-editor/code-editor.js').CodeEditorProps
type EditorViewType = import('@codemirror/view').EditorView

interface Mounted {
  container: HTMLElement
  getView: () => EditorViewType | null
  rerender: (props: Partial<CodeEditorProps>) => Promise<void>
  cleanup: () => void
}

async function mount(props: Partial<CodeEditorProps>): Promise<Mounted> {
  const React = await import('react')
  const { act } = React as unknown as {
    act: (cb: () => void | Promise<void>) => Promise<void>
  }
  const { createRoot } = await import('react-dom/client')
  const { CodeEditor } = codeEditorModule

  let viewAccessor: (() => EditorViewType | null) | null = null
  const container = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(container)
  const root = createRoot(container)

  const render = async (next: Partial<CodeEditorProps>): Promise<void> => {
    await act(async () => {
      root.render(
        React.createElement(CodeEditor, {
          value: 'hello',
          onChange: () => {},
          language: 'plaintext',
          label: 'Test editor',
          wordWrap: false,
          onViewAccessor: (getView) => {
            viewAccessor = getView
          },
          ...next
        })
      )
    })
  }

  await render(props)

  return {
    container,
    getView: () => viewAccessor?.() ?? null,
    rerender: render,
    cleanup: () => {
      act(() => {
        root.unmount()
      })
      container.remove()
    }
  }
}

function lineWrappingActive(container: HTMLElement): boolean {
  return container.querySelector('.cm-content')?.classList.contains('cm-lineWrapping') ?? false
}

describe('CodeEditor extraExtensions seam', () => {
  it('is inert when absent', async () => {
    const mounted = await mount({})
    try {
      expect(mounted.container.querySelector('.cm-editor')).not.toBeNull()
      // wordWrap is off and no extra extension was passed, so nothing wraps.
      expect(lineWrappingActive(mounted.container)).toBe(false)
      expect(mounted.getView()?.state.doc.toString()).toBe('hello')
    } finally {
      mounted.cleanup()
    }
  })

  it('activates a passed extension and reconfigures it in place on identity change', async () => {
    // Real CodeMirror + React mount/rerender in jsdom can exceed Bun's 5s
    // default on slower Windows CI runners; the behavior below is unchanged.
    const { EditorView } = await import('@codemirror/view')
    const wrapping = [EditorView.lineWrapping]
    const mounted = await mount({ extraExtensions: wrapping })
    try {
      const editorHost = mounted.container.querySelector('.cm-editor')
      expect(editorHost).not.toBeNull()
      expect(lineWrappingActive(mounted.container)).toBe(true)

      // A new array identity reconfigures the compartment: the extension is
      // removed without remounting the view or resetting the draft.
      await mounted.rerender({ extraExtensions: [] })
      expect(mounted.container.querySelector('.cm-editor')).toBe(editorHost)
      expect(lineWrappingActive(mounted.container)).toBe(false)
      expect(mounted.getView()?.state.doc.toString()).toBe('hello')

      // And a further new identity brings it back, still in place.
      await mounted.rerender({ extraExtensions: [EditorView.lineWrapping] })
      expect(mounted.container.querySelector('.cm-editor')).toBe(editorHost)
      expect(lineWrappingActive(mounted.container)).toBe(true)
      expect(mounted.getView()?.state.doc.toString()).toBe('hello')
    } finally {
      mounted.cleanup()
    }
  }, 15000)
})

describe('CodeEditor extraKeys seam', () => {
  it('passes the EditorView to a Command run function', async () => {
    const receivedRef: { current: EditorViewType | null } = { current: null }
    let calls = 0
    const mounted = await mount({
      extraKeys: [
        {
          key: 'Mod-s',
          run: (view) => {
            receivedRef.current = view
            calls += 1
            return true
          }
        }
      ]
    })
    try {
      const view = mounted.getView()
      expect(view).not.toBeNull()
      if (!view) throw new Error('missing CodeMirror view')

      // A real keydown through CodeMirror's keymap handling: `Mod-s` is
      // Ctrl-s off macOS, and the command receives this exact view.
      view.focus()
      const event = new dom.window.KeyboardEvent('keydown', {
        key: 's',
        ctrlKey: true,
        bubbles: true,
        cancelable: true
      })
      view.contentDOM.dispatchEvent(event)
      expect(calls).toBe(1)
      expect(receivedRef.current).toBe(view)
    } finally {
      mounted.cleanup()
    }
  })

  it('still accepts a no-arg run function (existing callers)', async () => {
    let calls = 0
    const mounted = await mount({
      extraKeys: [
        {
          key: 'Mod-s',
          run: () => {
            calls += 1
            return true
          }
        }
      ]
    })
    try {
      const view = mounted.getView()
      expect(view).not.toBeNull()
      if (!view) throw new Error('missing CodeMirror view')
      view.focus()
      const event = new dom.window.KeyboardEvent('keydown', {
        key: 's',
        ctrlKey: true,
        bubbles: true,
        cancelable: true
      })
      view.contentDOM.dispatchEvent(event)
      expect(calls).toBe(1)
    } finally {
      mounted.cleanup()
    }
  })
})
