import {
  type EditorState,
  type Extension,
  RangeSet,
  RangeSetBuilder,
  StateEffect,
  StateField
} from '@codemirror/state'
import { Decoration, EditorView, ViewPlugin, WidgetType } from '@codemirror/view'
import { UI_TEXT } from '../../config/index.js'
import { isCloseQuiesced } from '../../services/close-quiesce.js'
import {
  beginAttachmentMutation,
  endAttachmentMutation,
  registerMarkdownUploadProbe
} from '../rich-editor/blocks/attachment-upload.js'
import { uploadImage } from '../rich-editor/blocks/image-upload.js'

/**
 * Image paste/drop for the Markdown source editor (plan F5, invariant 6).
 *
 * ## The placeholder is a widget decoration, never document text
 *
 * Every draft change in the Markdown workspace calls `notifyEdit`, which
 * autosaves. A text placeholder such as `![Uploading…]()` would therefore be
 * persisted if the reader navigated away mid-upload, and would survive as a
 * broken image reference. So the placeholder is a CodeMirror widget
 * decoration held in a `StateField`: it renders an "Uploading…" chip in the
 * editor, it is not part of the document, and nothing about it can be
 * autosaved, exported or undone.
 *
 * Positions map automatically: the field maps its ranges through every
 * transaction (typing, deletion, undo), so a widget inserted at the caret
 * follows the text around it while its upload is in flight. The only
 * document transaction an upload ever makes is the final insertion of
 * `![alt](url)` at the widget's mapped position, so one undo removes the
 * inserted image and a failed upload leaves no document trace at all.
 *
 * ## Multiple files, page navigation, failure
 *
 * One widget per file, all placed up front; uploads then run strictly one
 * at a time through the single client entry point (`uploadImage` →
 * `POST /api/attachments`), so paste, drop and the toolbar's `insert.image`
 * command share one upload path and one set of failure messages. A failure
 * removes only its own widget; the notification `uploadImage` already showed
 * is the only error message. If the view is destroyed while an upload is in
 * flight (the reader navigated to another page), the completion drops its
 * result and inserts nothing.
 */

/** The longest alt text derived from a file name. */
export const MAX_ALT_TEXT_LENGTH = 120

/**
 * The uploading chip's class. Styled in `markdown-content.css`, the
 * stylesheet the Markdown workspace already imports; the name is defined
 * once here because this widget is what emits the element.
 */
const UPLOAD_CHIP_CLASS = 'rtwiki-md-uploading-chip'

/**
 * Alt text for an inserted image, derived from the file's name.
 *
 * `[`, `]` and `\` are stripped because they would break out of the
 * `![alt](url)` syntax being built, and newlines are stripped because they
 * would split the insertion across lines. The result is capped at
 * {@link MAX_ALT_TEXT_LENGTH} so a pathological file name cannot produce an
 * unbounded line. Duplicate names are fine: the alt text may repeat, and
 * the server owns the stored file name.
 */
export function altTextFromFileName(name: string): string {
  const stripped = name
    .replaceAll('[', '')
    .replaceAll(']', '')
    .replaceAll('\\', '')
    .replace(/[\r\n]/g, '')
  return stripped.slice(0, MAX_ALT_TEXT_LENGTH)
}

/** The "Uploading…" chip shown at a pending upload's position. */
class UploadingWidget extends WidgetType {
  constructor(readonly id: string) {
    super()
  }

  eq(other: WidgetType): boolean {
    return other instanceof UploadingWidget && other.id === this.id
  }

  toDOM(): HTMLElement {
    const chip = document.createElement('span')
    chip.className = UPLOAD_CHIP_CLASS
    chip.textContent = UI_TEXT.imageUploading
    return chip
  }

  ignoreEvent(): boolean {
    return true
  }
}

interface AddUploadWidgetValue {
  id: string
  pos: number
  /** Ordering among widgets sharing one position; see `Decoration.widget`. */
  side: number
}

/** Adds one uploading widget at `pos`. Dispatched without document changes. */
export const addUploadWidgetEffect = StateEffect.define<AddUploadWidgetValue>()

/** Removes the uploading widget with this id. */
export const removeUploadWidgetEffect = StateEffect.define<string>()

/**
 * The pending-upload widgets, as a decoration range set.
 *
 * The update maps existing ranges through the transaction's changes first
 * (so positions follow edits and undo), then applies this feature's own
 * add/remove effects. Rebuilding through a sorted list keeps the builder's
 * in-order requirement when a new widget lands before an existing one.
 */
export const markdownUploadField = StateField.define<RangeSet<Decoration>>({
  create: () => RangeSet.empty,
  update(value, tr) {
    const mapped = value.map(tr.changes)
    const adds: AddUploadWidgetValue[] = []
    const removes = new Set<string>()
    for (const effect of tr.effects) {
      if (effect.is(addUploadWidgetEffect)) {
        adds.push(effect.value)
      } else if (effect.is(removeUploadWidgetEffect)) {
        removes.add(effect.value)
      }
    }
    if (adds.length === 0 && removes.size === 0) return mapped

    const ranges: Array<{ from: number; to: number; value: Decoration }> = []
    for (let cursor = mapped.iter(); cursor.value !== null; cursor.next()) {
      const decoration = cursor.value
      const widget = decoration.spec.widget as WidgetType | null
      if (widget instanceof UploadingWidget && removes.has(widget.id)) continue
      ranges.push({ from: cursor.from, to: cursor.to, value: decoration })
    }
    for (const add of adds) {
      ranges.push({
        from: add.pos,
        to: add.pos,
        value: Decoration.widget({
          widget: new UploadingWidget(add.id),
          side: add.side
        })
      })
    }
    ranges.sort((a, b) => a.from - b.from)
    const builder = new RangeSetBuilder<Decoration>()
    for (const range of ranges) builder.add(range.from, range.to, range.value)
    return builder.finish()
  },
  provide: (field) => EditorView.decorations.from(field)
})

/**
 * The current position of one pending upload's widget, or `null` when it is
 * no longer there. The field maps positions through every later
 * transaction, so this is the mapped position a completion must insert at.
 */
export function findUploadWidgetPos(state: EditorState, id: string): number | null {
  const field = state.field(markdownUploadField, false)
  if (!field) return null
  for (let cursor = field.iter(); cursor.value !== null; cursor.next()) {
    const widget = cursor.value.spec.widget as WidgetType | null
    if (widget instanceof UploadingWidget && widget.id === id) return cursor.from
  }
  return null
}

/**
 * Whether the view has been destroyed.
 *
 * `EditorView.destroyed` is private in the published types but a plain
 * runtime property, and it is the only signal that the page went away
 * mid-upload. The cast is confined to this one helper so the rest of the
 * module reads a boolean.
 */
function isViewDestroyed(view: EditorView): boolean {
  return (view as unknown as { destroyed?: unknown }).destroyed === true
}

let nextUploadId = 0

function newUploadId(): string {
  nextUploadId += 1
  return `markdown-image-upload-${nextUploadId}`
}

/** The image files in a transfer list; everything else is left alone. */
function imageFilesFromList(list: FileList | readonly File[] | null | undefined): File[] {
  if (!list) return []
  return Array.from(list).filter((file) => file.type.startsWith('image/'))
}

export interface InsertImagesOptions {
  /**
   * Insertion point in the current document. Defaults to the start of the
   * selection (the caret for an empty selection).
   */
  at?: number
  /**
   * The uploader. Defaults to `uploadImage`, the single client entry point;
   * the seam exists so tests can substitute a controllable upload without a
   * server. Production callers never pass it.
   */
  upload?: (file: File) => Promise<string>
}

/**
 * Uploads image files into the editor at one insertion point, sequentially.
 *
 * Shared by paste, drop and the toolbar's `insert.image` command, so there
 * is exactly one upload-and-insert path. Non-image files are ignored. One
 * widget per file is placed up front; each upload then runs one at a time,
 * and its completion either inserts `![alt](url)` at the widget's mapped
 * position (one transaction, which also removes the widget) or, on failure,
 * removes only its own widget and leaves the document untouched. A
 * completion whose view was destroyed, or whose widget position no longer
 * exists, inserts nothing.
 */
export async function insertImagesFromFiles(
  view: EditorView,
  files: Iterable<File>,
  options: InsertImagesOptions = {}
): Promise<void> {
  if (isCloseQuiesced()) return
  const imageFiles = Array.from(files).filter((file) => file.type.startsWith('image/'))
  if (imageFiles.length === 0) return
  if (isViewDestroyed(view)) return

  const upload = options.upload ?? uploadImage
  const basePos = Math.min(
    Math.max(options.at ?? view.state.selection.main.from, 0),
    view.state.doc.length
  )
  const jobs = imageFiles.map((file) => ({
    id: newUploadId(),
    file,
    alt: altTextFromFileName(file.name)
  }))

  view.dispatch({
    effects: jobs.map((job, index) =>
      // Positive, increasing sides: widgets sharing the insertion point
      // render in file order, and each maps after the text an earlier
      // completion inserted at that point, so images land in file order.
      addUploadWidgetEffect.of({ id: job.id, pos: basePos, side: index + 1 })
    )
  })

  const batchToken = beginAttachmentMutation()
  try {
    for (const job of jobs) {
      if (isViewDestroyed(view)) return
      let url: string
      try {
        url = await upload(job.file)
      } catch {
        // `uploadImage` already showed the one error notification; removing
        // this widget is the whole cleanup, and no other widget is touched.
        if (!isViewDestroyed(view)) {
          view.dispatch({ effects: removeUploadWidgetEffect.of(job.id) })
        }
        continue
      }

      if (isViewDestroyed(view)) return
      const pos = findUploadWidgetPos(view.state, job.id)
      if (pos === null || pos < 0 || pos > view.state.doc.length) {
        // The widget's position no longer exists (its field was reset under
        // it): insert nothing rather than guessing a place.
        continue
      }
      view.dispatch({
        changes: { from: pos, to: pos, insert: `![${job.alt}](${url})` },
        effects: removeUploadWidgetEffect.of(job.id)
      })
    }
  } finally {
    endAttachmentMutation(batchToken)
  }
}

/**
 * Paste handler: acts only when image files are present, inserting at the
 * selection. A text-only paste returns `false` and is left entirely to
 * CodeMirror's default handling.
 */
export function handleMarkdownImagePaste(event: ClipboardEvent, view: EditorView): boolean {
  const files = imageFilesFromList(event.clipboardData?.files)
  if (files.length === 0) return false
  event.preventDefault()
  void insertImagesFromFiles(view, files, { at: view.state.selection.main.from })
  return true
}

/**
 * Drop handler: acts only when image files are present, inserting at the
 * drop point (falling back to the selection when the coordinates do not
 * resolve to a position).
 */
export function handleMarkdownImageDrop(event: DragEvent, view: EditorView): boolean {
  const files = imageFilesFromList(event.dataTransfer?.files)
  if (files.length === 0) return false
  event.preventDefault()
  const at = view.posAtCoords({ x: event.clientX, y: event.clientY })
  void insertImagesFromFiles(view, files, { at: at ?? view.state.selection.main.from })
  return true
}

/**
 * The paste/drop extension for the Markdown source editor: the widget
 * field plus the DOM event handlers. Static — it reads no changing state —
 * so it belongs in the workspace's `[]`-memoized extra extensions.
 */
const markdownUploadProbePlugin = ViewPlugin.fromClass(
  class {
    private readonly unregister: () => void
    constructor(view: EditorView) {
      this.unregister = registerMarkdownUploadProbe(() => {
        if (isViewDestroyed(view)) return false
        const field = view.state.field(markdownUploadField, false)
        return field !== undefined && field.size > 0
      })
    }
    destroy(): void {
      this.unregister()
    }
  }
)

export const markdownImagePasteExtension: Extension = [
  markdownUploadField,
  markdownUploadProbePlugin,
  EditorView.domEventHandlers({
    paste: handleMarkdownImagePaste,
    drop: handleMarkdownImageDrop
  })
]
