import { afterAll, beforeAll, beforeEach, describe, expect, it, mock } from 'bun:test'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Image paste/drop into the Markdown editor (plan F5 / M4), headlessly.
 *
 * A real CodeMirror `EditorView` in the shared jsdom DOM, with the
 * `uploadImage` module mocked (`mock.module` on
 * `rich-editor/blocks/image-upload.ts`, installed before the module under
 * test is imported, and restored afterwards). Each test drives uploads with
 * deferred promises, so completion order, mid-upload edits, undo and view
 * destruction are controlled exactly rather than raced.
 *
 * The cases pin plan invariant 6: the placeholder is a widget decoration,
 * never document text; positions map through later transactions; a
 * destroyed view drops the result; one undo removes a completed insertion.
 */

let dom: ReturnType<typeof sharedDom>
let pasteModule: typeof import('../src/web/features/markdown/markdown-image-paste.js')
let realUploadModule: typeof import('../src/web/features/rich-editor/blocks/image-upload.js')
let EditorViewCtor: typeof import('@codemirror/view').EditorView
let EditorStateCtor: typeof import('@codemirror/state').EditorState
let historyExtension: typeof import('@codemirror/commands').history
let undoCommand: typeof import('@codemirror/commands').undo

type EditorViewType = import('@codemirror/view').EditorView

const realConsoleError = console.error
const realEvent = globalThis.Event
const realMouseEvent = globalThis.MouseEvent
const realKeyboardEvent = globalThis.KeyboardEvent
const realNavigator = globalThis.navigator
const realResizeObserver = globalThis.ResizeObserver
const realWindow = globalThis.Window

/** The controllable upload behind the mocked `uploadImage`. */
let uploadImpl: (file: File) => Promise<string> = () =>
  Promise.reject(new Error('no upload implementation set for this test'))

const uploadImageMock = mock((file: File): Promise<string> => uploadImpl(file))

beforeAll(async () => {
  dom = sharedDom()
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = dom.window.Event
  globals.MouseEvent = dom.window.MouseEvent
  globals.KeyboardEvent = dom.window.KeyboardEvent
  globals.navigator = dom.window.navigator
  // CodeMirror's `posAtCoords` compares against the global `Window`.
  globals.Window = dom.window.Window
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
  // CodeMirror measures through jsdom's zero-sized layout and logs about
  // it; that noise is not a test signal.
  console.error = () => {}

  realUploadModule = await import('../src/web/features/rich-editor/blocks/image-upload.js')
  mock.module('../src/web/features/rich-editor/blocks/image-upload.js', () => ({
    uploadImage: uploadImageMock
  }))
  pasteModule = await import('../src/web/features/markdown/markdown-image-paste.js')

  const viewModule = await import('@codemirror/view')
  EditorViewCtor = viewModule.EditorView
  const stateModule = await import('@codemirror/state')
  EditorStateCtor = stateModule.EditorState
  const commandsModule = await import('@codemirror/commands')
  historyExtension = commandsModule.history
  undoCommand = commandsModule.undo
})

afterAll(() => {
  // Restore the real module so the mock cannot leak into later test files
  // that import the rich editor's upload path.
  mock.module('../src/web/features/rich-editor/blocks/image-upload.js', () => realUploadModule)
  mock.restore()

  console.error = realConsoleError
  const globals = globalThis as unknown as Record<string, unknown>
  globals.Event = realEvent
  globals.MouseEvent = realMouseEvent
  globals.KeyboardEvent = realKeyboardEvent
  globals.navigator = realNavigator
  globals.Window = realWindow
  globals.ResizeObserver = realResizeObserver
  delete globals.requestAnimationFrame
  delete globals.cancelAnimationFrame
  delete globals.getComputedStyle
})

beforeEach(() => {
  uploadImageMock.mockClear()
  uploadImpl = () => Promise.reject(new Error('no upload implementation set for this test'))
})

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (err: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (err: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

/** Lets queued microtasks and zero-timers run, so completions land. */
async function settle(): Promise<void> {
  for (let i = 0; i < 5; i += 1) {
    await Promise.resolve()
    await new Promise((resolve) => setTimeout(resolve, 0))
  }
}

function imageFile(name: string): File {
  return new File(['png-bytes'], name, { type: 'image/png' })
}

function textFile(name: string): File {
  return new File(['hello'], name, { type: 'text/plain' })
}

interface Harness {
  view: EditorViewType
  doc: () => string
  widgetCount: () => number
  destroy: () => void
}

function createView(doc: string, anchor?: number): Harness {
  const parent = dom.window.document.createElement('div')
  dom.window.document.body.appendChild(parent)
  const view = new EditorViewCtor({
    parent,
    state: EditorStateCtor.create({
      doc,
      selection: anchor === undefined ? undefined : { anchor },
      extensions: [historyExtension(), pasteModule.markdownImagePasteExtension]
    })
  })
  return {
    view,
    doc: () => view.state.doc.toString(),
    widgetCount: () => view.state.field(pasteModule.markdownUploadField).size,
    destroy: () => {
      view.destroy()
      parent.remove()
    }
  }
}

describe('altTextFromFileName', () => {
  it('strips brackets, backslashes and newlines', () => {
    expect(pasteModule.altTextFromFileName('[a]b\\c\nd\re.png')).toBe('abcde.png')
    expect(pasteModule.altTextFromFileName('my [photo] \\shot\nfinal.png')).toBe(
      'my photo shotfinal.png'
    )
  })

  it('caps the length at MAX_ALT_TEXT_LENGTH', () => {
    const long = 'x'.repeat(pasteModule.MAX_ALT_TEXT_LENGTH + 50)
    const alt = pasteModule.altTextFromFileName(long)
    expect(alt.length).toBe(pasteModule.MAX_ALT_TEXT_LENGTH)
  })

  it('leaves an ordinary file name unchanged', () => {
    expect(pasteModule.altTextFromFileName('my photo.png')).toBe('my photo.png')
  })
})

describe('paste and drop handlers', () => {
  it('leaves a text-only paste untouched: no widget, no document change', () => {
    const harness = createView('hello', 5)
    try {
      const preventDefault = mock(() => {})
      const event = {
        clipboardData: { files: [textFile('note.txt')] },
        preventDefault
      } as unknown as ClipboardEvent
      expect(pasteModule.handleMarkdownImagePaste(event, harness.view)).toBe(false)
      expect(preventDefault).not.toHaveBeenCalled()
      expect(uploadImageMock).not.toHaveBeenCalled()
      expect(harness.widgetCount()).toBe(0)
      expect(harness.doc()).toBe('hello')
    } finally {
      harness.destroy()
    }
  })

  it('leaves an empty paste untouched', () => {
    const harness = createView('hello', 5)
    try {
      const event = {
        clipboardData: { files: [] },
        preventDefault: () => {}
      } as unknown as ClipboardEvent
      expect(pasteModule.handleMarkdownImagePaste(event, harness.view)).toBe(false)
      expect(uploadImageMock).not.toHaveBeenCalled()
      expect(harness.widgetCount()).toBe(0)
      expect(harness.doc()).toBe('hello')
    } finally {
      harness.destroy()
    }
  })

  it('pasting an image shows a widget (not document text), then inserts ![alt](url)', async () => {
    const harness = createView('hello', 5)
    try {
      const upload = deferred<string>()
      uploadImpl = () => upload.promise
      const preventDefault = mock(() => {})
      const event = {
        clipboardData: { files: [imageFile('pic.png')] },
        preventDefault
      } as unknown as ClipboardEvent

      expect(pasteModule.handleMarkdownImagePaste(event, harness.view)).toBe(true)
      expect(preventDefault).toHaveBeenCalledTimes(1)
      // The placeholder is a decoration: visible in the editor, absent
      // from the document that autosave would persist.
      expect(harness.widgetCount()).toBe(1)
      expect(harness.doc()).toBe('hello')

      upload.resolve('/api/attachments/pasted')
      await settle()
      expect(harness.doc()).toBe('hello![pic.png](/api/attachments/pasted)')
      expect(harness.widgetCount()).toBe(0)
    } finally {
      harness.destroy()
    }
  })

  it('dropping an image inserts at the drop point', async () => {
    const harness = createView('hello', 5)
    try {
      const upload = deferred<string>()
      uploadImpl = () => upload.promise
      const event = {
        dataTransfer: { files: [imageFile('dropped.png')] },
        clientX: 0,
        clientY: 0,
        preventDefault: () => {}
      } as unknown as DragEvent

      expect(pasteModule.handleMarkdownImageDrop(event, harness.view)).toBe(true)
      expect(harness.widgetCount()).toBe(1)

      upload.resolve('/api/attachments/dropped')
      await settle()
      // jsdom's zero-sized layout resolves (0, 0) to the document start.
      expect(harness.doc()).toBe('![dropped.png](/api/attachments/dropped)hello')
      expect(harness.widgetCount()).toBe(0)
    } finally {
      harness.destroy()
    }
  })

  it('ignores a drop with no image files', () => {
    const harness = createView('hello', 5)
    try {
      const event = {
        dataTransfer: { files: [textFile('note.txt')] },
        clientX: 0,
        clientY: 0,
        preventDefault: () => {}
      } as unknown as DragEvent
      expect(pasteModule.handleMarkdownImageDrop(event, harness.view)).toBe(false)
      expect(uploadImageMock).not.toHaveBeenCalled()
      expect(harness.widgetCount()).toBe(0)
      expect(harness.doc()).toBe('hello')
    } finally {
      harness.destroy()
    }
  })
})

describe('insertImagesFromFiles concurrency', () => {
  it('resolves each widget independently: first succeeds while second fails', async () => {
    const harness = createView('AB', 1)
    try {
      const first = deferred<string>()
      const second = deferred<string>()
      const queue = [first, second]
      let call = 0
      uploadImpl = () => {
        const next = queue[call]
        call += 1
        if (!next) throw new Error('unexpected extra upload')
        return next.promise
      }

      const pending = pasteModule.insertImagesFromFiles(harness.view, [
        imageFile('one.png'),
        imageFile('two.png')
      ])
      // One widget per file up front; uploads run one at a time, so only
      // the first has started.
      expect(harness.widgetCount()).toBe(2)
      expect(uploadImageMock).toHaveBeenCalledTimes(1)

      first.resolve('/api/attachments/one')
      await settle()
      expect(harness.doc()).toBe('A![one.png](/api/attachments/one)B')
      expect(uploadImageMock).toHaveBeenCalledTimes(2)
      expect(harness.widgetCount()).toBe(1)

      second.reject(new Error('upload failed'))
      await pending
      await settle()
      // The failure removed only its own widget and left no document trace.
      expect(harness.doc()).toBe('A![one.png](/api/attachments/one)B')
      expect(harness.widgetCount()).toBe(0)
    } finally {
      harness.destroy()
    }
  })

  it('drops the result when the view is destroyed before completion', async () => {
    const harness = createView('hello', 5)
    const upload = deferred<string>()
    uploadImpl = () => upload.promise

    const pending = pasteModule.insertImagesFromFiles(harness.view, [imageFile('pic.png')])
    expect(harness.widgetCount()).toBe(1)

    harness.view.destroy()
    upload.resolve('/api/attachments/late')
    // Must resolve quietly: no throw, no insertion into the dead view.
    await pending
    await settle()
    expect(harness.doc()).toBe('hello')
    harness.destroy()
  })

  it('inserts at the mapped position after an edit shifts the widget', async () => {
    const harness = createView('hello', 5)
    try {
      const upload = deferred<string>()
      uploadImpl = () => upload.promise

      const pending = pasteModule.insertImagesFromFiles(harness.view, [imageFile('pic.png')])
      expect(harness.widgetCount()).toBe(1)

      harness.view.dispatch({ changes: { from: 0, to: 0, insert: 'XX' } })
      expect(harness.doc()).toBe('XXhello')

      upload.resolve('/api/attachments/pic')
      await pending
      expect(harness.doc()).toBe('XXhello![pic.png](/api/attachments/pic)')
      expect(harness.widgetCount()).toBe(0)
    } finally {
      harness.destroy()
    }
  })

  it('inserts both files when two files share a name, in file order', async () => {
    const harness = createView('', 0)
    try {
      const first = deferred<string>()
      const second = deferred<string>()
      const queue = [first, second]
      let call = 0
      uploadImpl = () => {
        const next = queue[call]
        call += 1
        if (!next) throw new Error('unexpected extra upload')
        return next.promise
      }

      const pending = pasteModule.insertImagesFromFiles(harness.view, [
        imageFile('same.png'),
        imageFile('same.png')
      ])
      first.resolve('/api/attachments/1')
      await settle()
      second.resolve('/api/attachments/2')
      await pending

      expect(harness.doc()).toBe('![same.png](/api/attachments/1)![same.png](/api/attachments/2)')
      expect(harness.widgetCount()).toBe(0)
    } finally {
      harness.destroy()
    }
  })

  it('does not cancel on undo while pending; inserts at the mapped position', async () => {
    const harness = createView('hello', 5)
    try {
      harness.view.dispatch({ changes: { from: 5, to: 5, insert: '!' } })
      harness.view.dispatch({ selection: { anchor: 6 } })
      expect(harness.doc()).toBe('hello!')

      const upload = deferred<string>()
      uploadImpl = () => upload.promise
      const pending = pasteModule.insertImagesFromFiles(harness.view, [imageFile('pic.png')])
      expect(harness.widgetCount()).toBe(1)
      expect(uploadImageMock).toHaveBeenCalledTimes(1)

      // Undo the typing while the upload is in flight. The upload is not
      // cancelled, and the widget maps back to the end of "hello".
      expect(undoCommand(harness.view)).toBe(true)
      expect(harness.doc()).toBe('hello')
      expect(harness.widgetCount()).toBe(1)

      upload.resolve('/api/attachments/pic')
      await pending
      expect(harness.doc()).toBe('hello![pic.png](/api/attachments/pic)')
      expect(harness.widgetCount()).toBe(0)
    } finally {
      harness.destroy()
    }
  })

  it('ignores non-image files entirely', async () => {
    const harness = createView('hello', 5)
    try {
      await pasteModule.insertImagesFromFiles(harness.view, [textFile('note.txt')])
      expect(uploadImageMock).not.toHaveBeenCalled()
      expect(harness.widgetCount()).toBe(0)
      expect(harness.doc()).toBe('hello')
    } finally {
      harness.destroy()
    }
  })
})
