/**
 * How long after the window regains focus to conclude the dialog was dismissed.
 *
 * Long enough for the change event to arrive first on a slow machine, short
 * enough that a genuine pick is never reported as a cancellation. One
 * definition for every picker in the app: the image and document pickers
 * here, and the Markdown surface's multi-image picker
 * (`codemirror-capabilities.ts`), which defers by the same grace for the
 * same race.
 */
export const CANCEL_GRACE_MS = 500

/**
 * Opens the OS file picker for a single file matching `accept` and resolves
 * with the chosen file, or `null` when the dialog is dismissed.
 *
 * ## Why the input is created and discarded each time
 *
 * A file input keeps its selection after a change, so a long-lived element
 * reused for a second pick would silently resolve with the *previous* file. A
 * fresh element per request removes that class of bug entirely.
 *
 * ## Why a promise rather than a callback
 *
 * The caller has to wait for a human, across an await, before it knows where to
 * put the result. Encoding that as a promise keeps the flow linear and makes the
 * "user cancelled" case an ordinary `null` rather than a callback nobody calls.
 *
 * The image and document pickers differ only in the accepted list, so that
 * list is the one parameter; everything about creating, awaiting and cleaning
 * up the input lives here once.
 */
export interface PickFilesOptions {
  multiple?: boolean
}

/**
 * Opens the OS file picker for files matching `accept` and resolves with the
 * chosen files, or an empty array when the dialog is dismissed.
 *
 * Uses the standard HTML `<input>` `cancel` event when supported and falls back
 * to a deferred window `focus` check only on older runtimes without `oncancel`.
 */
export function pickFiles(accept: string, options: PickFilesOptions = {}): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.accept = accept
    input.multiple = Boolean(options.multiple)
    input.style.display = 'none'

    let settled = false
    let focusTimer: number | null = null

    const finish = (files: File[]): void => {
      if (settled) return
      settled = true
      if (focusTimer !== null) {
        window.clearTimeout(focusTimer)
        focusTimer = null
      }
      window.removeEventListener('focus', onFocusBack)
      input.remove()
      resolve(files)
    }

    const onFocusBack = (): void => {
      focusTimer = window.setTimeout(() => {
        if (input.files === null || input.files.length === 0) {
          finish([])
        }
      }, CANCEL_GRACE_MS)
    }

    input.addEventListener(
      'change',
      () => {
        finish(input.files ? Array.from(input.files) : [])
      },
      { once: true }
    )
    input.addEventListener('cancel', () => finish([]), { once: true })

    if (!('oncancel' in input)) {
      window.addEventListener('focus', onFocusBack, { once: true })
    }

    document.body.append(input)
    input.click()
  })
}

export async function pickFile(accept: string): Promise<File | null> {
  const files = await pickFiles(accept, { multiple: false })
  return files[0] ?? null
}
