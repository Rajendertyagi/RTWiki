import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { restorePageRevision } from '../src/web/features/page-history/page-history-api.js'
import { pickFile, pickFiles } from '../src/web/features/rich-editor/blocks/file-picker.js'
import { createCapabilityNotifier } from '../src/web/features/workspace/capabilities.js'
import { formatRelativeTime } from '../src/web/util/format-date.js'
import { subscribeWindowWake } from '../src/web/util/window-wake.js'
import { sharedDom } from './utils/dom-harness.js'

const realFetch = globalThis.fetch
const realWindow = globalThis.window
const realDocument = globalThis.document
const realHTMLElement = globalThis.HTMLElement
const realEvent = globalThis.Event
const realKeyboardEvent = globalThis.KeyboardEvent
const realMouseEvent = globalThis.MouseEvent
const realNode = globalThis.Node
const realGetComputedStyle = globalThis.getComputedStyle
const realResizeObserver = globalThis.ResizeObserver
const realRequestAnimationFrame = globalThis.requestAnimationFrame
const realCancelAnimationFrame = globalThis.cancelAnimationFrame
const globals = globalThis as unknown as Record<string, unknown>
const realActEnvironment = globals.IS_REACT_ACT_ENVIRONMENT

let dom: ReturnType<typeof sharedDom>

beforeAll(() => {
  dom = sharedDom()
  globals.window = dom.window
  globals.document = dom.window.document
  globals.HTMLElement = dom.window.HTMLElement
  globals.Event = dom.window.Event
  globals.KeyboardEvent = dom.window.KeyboardEvent
  globals.MouseEvent = dom.window.MouseEvent
  globals.Node = dom.window.Node
  globals.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
  globals.ResizeObserver =
    dom.window.ResizeObserver ??
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  globals.requestAnimationFrame =
    dom.window.requestAnimationFrame?.bind(dom.window) ??
    ((cb: FrameRequestCallback) => setTimeout(cb, 0))
  globals.cancelAnimationFrame =
    dom.window.cancelAnimationFrame?.bind(dom.window) ?? ((id: number) => clearTimeout(id))
  globals.IS_REACT_ACT_ENVIRONMENT = true
})

afterAll(() => {
  globalThis.fetch = realFetch
  globals.window = realWindow
  globals.document = realDocument
  globals.HTMLElement = realHTMLElement
  globals.Event = realEvent
  globals.KeyboardEvent = realKeyboardEvent
  globals.MouseEvent = realMouseEvent
  globals.Node = realNode
  globals.getComputedStyle = realGetComputedStyle
  globals.ResizeObserver = realResizeObserver
  globals.requestAnimationFrame = realRequestAnimationFrame
  globals.cancelAnimationFrame = realCancelAnimationFrame
  globals.IS_REACT_ACT_ENVIRONMENT = realActEnvironment
})

describe('WP-3D platform consolidations', () => {
  describe('SwatchPanel (Mantine useRovingIndex)', () => {
    it('moves roving focus with ArrowRight/ArrowLeft/Home/End without wrapping and invokes onPick', async () => {
      const React = await import('react')
      const { createRoot } = await import('react-dom/client')
      const { COLOR_PRESETS, SwatchPanel } = await import(
        '../src/web/features/workspace/swatch-panel.js'
      )

      const container = document.createElement('div')
      document.body.append(container)
      const root = createRoot(container)
      const picked: string[] = []

      React.act(() => {
        root.render(
          React.createElement(SwatchPanel, {
            active: 'blue',
            highlight: false,
            onPick: (color) => picked.push(color),
            testId: 'wp3d-swatch-panel'
          })
        )
      })

      const buttons = Array.from(
        container.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]')
      )
      expect(buttons.length).toBe(COLOR_PRESETS.length)
      expect(buttons[0]?.tabIndex).toBe(0)
      expect(buttons[1]?.tabIndex).toBe(-1)

      // ArrowLeft at index 0 must not wrap to the last swatch.
      React.act(() => {
        buttons[0]?.focus()
        buttons[0]?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }))
      })
      expect(buttons[0]?.tabIndex).toBe(0)
      expect(document.activeElement).toBe(buttons[0])

      // ArrowRight moves focus and tabindex to index 1.
      React.act(() => {
        buttons[0]?.dispatchEvent(
          new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
        )
      })
      expect(buttons[1]?.tabIndex).toBe(0)
      expect(buttons[0]?.tabIndex).toBe(-1)
      expect(document.activeElement).toBe(buttons[1])

      // End jumps to the last swatch; Home jumps back to 0.
      const last = buttons[buttons.length - 1]
      React.act(() => {
        buttons[1]?.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true }))
      })
      expect(last?.tabIndex).toBe(0)
      expect(document.activeElement).toBe(last)

      React.act(() => {
        last?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Home', bubbles: true }))
      })
      expect(buttons[0]?.tabIndex).toBe(0)
      expect(document.activeElement).toBe(buttons[0])

      // Clicking a swatch fires onPick with its preset colour.
      React.act(() => {
        buttons[3]?.click()
      })
      expect(picked).toEqual([COLOR_PRESETS[3]])

      React.act(() => {
        root.unmount()
      })
      container.remove()
    })
  })

  describe('pickFiles / pickFile', () => {
    it('resolves empty array and removes the hidden input on native cancel event', async () => {
      const beforeCount = document.querySelectorAll('input[type="file"]').length
      const promise = pickFiles('image/*', { multiple: true })
      const inputs = document.querySelectorAll<HTMLInputElement>('input[type="file"]')
      expect(inputs.length).toBe(beforeCount + 1)
      const input = inputs[inputs.length - 1]
      expect(input?.accept).toBe('image/*')
      expect(input?.multiple).toBe(true)

      input?.dispatchEvent(new Event('cancel'))
      const result = await promise
      expect(result).toEqual([])
      expect(document.querySelectorAll('input[type="file"]').length).toBe(beforeCount)
    })

    it('pickFile returns null when cancelled and single File when chosen', async () => {
      const cancelPromise = pickFile('application/pdf')
      const cancelInput = document.querySelector<HTMLInputElement>('input[type="file"]')
      expect(cancelInput?.multiple).toBe(false)
      cancelInput?.dispatchEvent(new Event('cancel'))
      expect(await cancelPromise).toBeNull()

      const selectPromise = pickFile('image/*')
      const selectInput = document.querySelector<HTMLInputElement>('input[type="file"]')
      const fakeFile = new dom.window.File(['hello'], 'photo.png', { type: 'image/png' })
      Object.defineProperty(selectInput, 'files', {
        configurable: true,
        value: [fakeFile]
      })
      selectInput?.dispatchEvent(new Event('change'))
      const chosen = await selectPromise
      expect(chosen?.name).toBe('photo.png')
    })
  })

  describe('subscribeWindowWake', () => {
    it('fires on focus, visible visibilitychange, and optional pageshow, then cleans up', () => {
      let count = 0
      const unsub = subscribeWindowWake(
        () => {
          count += 1
        },
        { includePageShow: true }
      )

      window.dispatchEvent(new Event('focus'))
      expect(count).toBe(1)

      window.dispatchEvent(new Event('pageshow'))
      expect(count).toBe(2)

      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        value: 'hidden'
      })
      document.dispatchEvent(new Event('visibilitychange'))
      expect(count).toBe(2)

      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        value: 'visible'
      })
      document.dispatchEvent(new Event('visibilitychange'))
      expect(count).toBe(3)

      unsub()
      window.dispatchEvent(new Event('focus'))
      window.dispatchEvent(new Event('pageshow'))
      document.dispatchEvent(new Event('visibilitychange'))
      expect(count).toBe(3)
    })

    it('respects requireVisible on focus and pageshow', () => {
      let count = 0
      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        value: 'hidden'
      })
      const unsub = subscribeWindowWake(
        () => {
          count += 1
        },
        { includePageShow: true, requireVisible: true }
      )

      window.dispatchEvent(new Event('focus'))
      window.dispatchEvent(new Event('pageshow'))
      expect(count).toBe(0)

      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        value: 'visible'
      })
      window.dispatchEvent(new Event('focus'))
      expect(count).toBe(1)
      unsub()
    })
  })

  describe('formatRelativeTime (Intl.RelativeTimeFormat)', () => {
    it('formats recent, minute, hour, day, month, year, and invalid timestamps', () => {
      const now = Date.now()
      expect(formatRelativeTime(new Date(now - 10_000).toISOString())).toBe('just now')
      expect(formatRelativeTime(new Date(now - 5 * 60_000).toISOString())).toContain('5')
      expect(formatRelativeTime(new Date(now - 3 * 3_600_000).toISOString())).toContain('3')
      expect(formatRelativeTime(new Date(now - 4 * 86_400_000).toISOString())).toContain('4')
      expect(formatRelativeTime(new Date(now - 90 * 86_400_000).toISOString())).toContain('3')
      expect(formatRelativeTime(new Date(now - 400 * 86_400_000).toISOString())).toMatch(
        /last yr|1 yr/i
      )
      // Symmetric past/future midpoint rounding (90s = 1.5 min rounds to 2 in both directions).
      expect(formatRelativeTime(new Date(now - 90_000).toISOString())).toBe('2 min. ago')
      expect(formatRelativeTime(new Date(now + 90_000).toISOString())).toBe('in 2 min.')
      // Boundary rounding must promote symmetrically to the next unit instead of emitting 60 min / 24 hr / 30 days.
      expect(formatRelativeTime(new Date(now - (59 * 60 + 50) * 1000).toISOString())).toMatch(
        /1 hr/i
      )
      expect(formatRelativeTime(new Date(now + (59 * 60 + 50) * 1000).toISOString())).toMatch(
        /in 1 hr/i
      )
      expect(formatRelativeTime(new Date(now - (23 * 3600 + 3000) * 1000).toISOString())).toMatch(
        /yesterday|1 day/i
      )
      expect(formatRelativeTime(new Date(now + (23 * 3600 + 3000) * 1000).toISOString())).toMatch(
        /tomorrow|in 1 day/i
      )
      expect(
        formatRelativeTime(new Date(now - (29 * 86_400 + 20 * 3600) * 1000).toISOString())
      ).toMatch(/last mo|1 mo/i)
      expect(
        formatRelativeTime(new Date(now + (29 * 86_400 + 20 * 3600) * 1000).toISOString())
      ).toMatch(/next mo|in 1 mo/i)
      expect(formatRelativeTime('not-a-date')).toBe('Invalid Date')
    })
  })

  describe('createCapabilityNotifier & DocumentToolbar lifecycle (WP-3C/WP-3D)', () => {
    it('notifies active subscribers and stops after unsubscribe', () => {
      const notifier = createCapabilityNotifier()
      let calls = 0
      const unsub = notifier.subscribe(() => {
        calls += 1
      })
      notifier.notify()
      notifier.notify()
      expect(calls).toBe(2)
      unsub()
      notifier.notify()
      expect(calls).toBe(2)
    })

    it('keeps DocumentToolbar fresh across mount, edit, undo/redo, selection, and remount without parent re-renders', async () => {
      const React = await import('react')
      const { createRoot } = await import('react-dom/client')
      const { MantineProvider } = await import('@mantine/core')
      const { history, undo } = await import('@codemirror/commands')
      const { EditorState } = await import('@codemirror/state')
      const { EditorView } = await import('@codemirror/view')
      const { DocumentToolbar } = await import('../src/web/features/workspace/document-toolbar.js')
      const { createMarkdownCapabilities } = await import(
        '../src/web/features/workspace/codemirror-capabilities.js'
      )
      const { createSourceCapabilities } = await import(
        '../src/web/features/html-editor/source-capabilities.js'
      )

      const makeView = (doc: string): InstanceType<typeof EditorView> =>
        new EditorView({
          state: EditorState.create({ doc, extensions: [history()] })
        })

      // 1. Markdown toolbar: mount -> edit -> undo/redo -> selection -> remount
      let mdView: InstanceType<typeof EditorView> | null = null
      const mdNotifier = createCapabilityNotifier()
      const mdCaps = {
        ...createMarkdownCapabilities(() => mdView),
        subscribe: mdNotifier.subscribe
      }

      const mdHost = document.createElement('div')
      document.body.append(mdHost)
      const mdRoot = createRoot(mdHost)

      React.act(() => {
        mdRoot.render(
          React.createElement(
            MantineProvider,
            null,
            React.createElement(DocumentToolbar, { capabilities: mdCaps })
          )
        )
      })

      const undoBtn = () => mdHost.querySelector<HTMLButtonElement>('[aria-label="Undo"]')
      const redoBtn = () => mdHost.querySelector<HTMLButtonElement>('[aria-label="Redo"]')
      const boldBtn = () => mdHost.querySelector<HTMLButtonElement>('[aria-label="Bold"]')
      const h1Btn = () => mdHost.querySelector<HTMLButtonElement>('[aria-label="Heading 1"]')

      // Before view mounts, Heading 1 and Bold are inactive.
      expect(h1Btn()?.getAttribute('aria-pressed')).toBe('false')
      expect(boldBtn()?.getAttribute('aria-pressed')).toBe('false')

      // Initial mount notifies toolbar without any parent re-render.
      mdView = makeView('**hello**')
      React.act(() => {
        mdNotifier.notify()
      })
      expect(undoBtn()?.getAttribute('aria-disabled')).toBe('true')
      expect(undoBtn()?.getAttribute('data-unavailable-reason')).toBe('nothing to undo')

      // Selecting **hello** updates active toggle state without parent re-render.
      mdView.dispatch({ selection: { anchor: 0, head: 9 } })
      React.act(() => {
        mdNotifier.notify()
      })
      expect(boldBtn()?.getAttribute('aria-pressed')).toBe('true')

      // Typing enables Undo; running undo enables Redo.
      mdView.dispatch({ changes: { from: mdView.state.doc.length, insert: ' world' } })
      React.act(() => {
        mdNotifier.notify()
      })
      expect(undoBtn()?.getAttribute('aria-disabled')).toBeNull()
      expect(redoBtn()?.getAttribute('aria-disabled')).toBe('true')

      undo(mdView)
      React.act(() => {
        mdNotifier.notify()
      })
      expect(redoBtn()?.getAttribute('aria-disabled')).toBeNull()

      // Remount: detach clears active state; re-attach with fresh view updates immediately.
      const prevMdView = mdView
      mdView = null
      React.act(() => {
        mdNotifier.notify()
      })
      prevMdView.destroy()
      expect(boldBtn()?.getAttribute('aria-pressed')).toBe('false')

      mdView = makeView('**fresh**')
      mdView.dispatch({ selection: { anchor: 0, head: 9 } })
      React.act(() => {
        mdNotifier.notify()
      })
      expect(boldBtn()?.getAttribute('aria-pressed')).toBe('true')
      expect(undoBtn()?.getAttribute('aria-disabled')).toBe('true')

      mdView.destroy()
      React.act(() => {
        mdRoot.unmount()
      })
      mdHost.remove()

      // 2. Source toolbar (Code Note / Render Note): mount -> edit -> undo -> remount
      let srcView: InstanceType<typeof EditorView> | null = null
      const srcNotifier = createCapabilityNotifier()
      const srcCaps = {
        ...createSourceCapabilities({
          getView: () => srcView,
          wordWrap: true,
          onToggleWordWrap: () => {},
          fontSize: 14,
          onFontSizeChange: () => {},
          onSaveNow: () => {},
          onOpenFind: () => {},
          onOpenReplace: () => {}
        }),
        subscribe: srcNotifier.subscribe
      }

      const srcHost = document.createElement('div')
      document.body.append(srcHost)
      const srcRoot = createRoot(srcHost)

      React.act(() => {
        srcRoot.render(
          React.createElement(
            MantineProvider,
            null,
            React.createElement(DocumentToolbar, { capabilities: srcCaps })
          )
        )
      })

      const srcUndo = () => srcHost.querySelector<HTMLButtonElement>('[aria-label="Undo"]')
      const srcRedo = () => srcHost.querySelector<HTMLButtonElement>('[aria-label="Redo"]')

      expect(srcUndo()?.getAttribute('aria-disabled')).toBe('true')

      srcView = makeView('const x = 1')
      srcView.dispatch({ changes: { from: srcView.state.doc.length, insert: '\nconst y = 2' } })
      React.act(() => {
        srcNotifier.notify()
      })
      expect(srcUndo()?.getAttribute('aria-disabled')).toBeNull()
      expect(srcRedo()?.getAttribute('aria-disabled')).toBe('true')

      undo(srcView)
      React.act(() => {
        srcNotifier.notify()
      })
      expect(srcRedo()?.getAttribute('aria-disabled')).toBeNull()

      srcView.destroy()
      React.act(() => {
        srcRoot.unmount()
      })
      srcHost.remove()
    })
  })

  describe('restorePageRevision (confirmed HTTP success + ApiError normalization)', () => {
    it('preserves confirmed HTTP 2xx success even when the response body is invalid JSON or unreadable', async () => {
      globalThis.fetch = (async () =>
        new Response('not-json-at-all', { status: 200 })) as unknown as typeof fetch
      expect(await restorePageRevision('p1', 'r1')).toEqual({ ok: true })

      globalThis.fetch = (async () =>
        ({
          ok: true,
          status: 200,
          text: async () => {
            throw new Error('stream interrupted after headers')
          }
        }) as unknown as Response) as unknown as typeof fetch
      expect(await restorePageRevision('p1', 'r1')).toEqual({ ok: true })

      globalThis.fetch = (async () =>
        new Response(null, { status: 204 })) as unknown as typeof fetch
      expect(await restorePageRevision('p1', 'r1')).toEqual({ ok: true })
    })

    it('preserves recovery_data_expired code and maps malformed error bodies to null code', async () => {
      globalThis.fetch = (async () =>
        new Response(JSON.stringify({ code: 'recovery_data_expired', error: 'Expired' }), {
          status: 410,
          headers: { 'content-type': 'application/json' }
        })) as unknown as typeof fetch

      expect(await restorePageRevision('p1', 'r1')).toEqual({
        ok: false,
        status: 410,
        code: 'recovery_data_expired'
      })

      globalThis.fetch = (async () =>
        new Response('not json at all', { status: 500 })) as unknown as typeof fetch

      expect(await restorePageRevision('p1', 'r1')).toEqual({
        ok: false,
        status: 500,
        code: null
      })
    })
  })
})
