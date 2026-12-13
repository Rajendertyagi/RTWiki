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
export function pickFile(accept: string): Promise<File | null> {
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.accept = accept
    input.style.display = 'none'

    // Fires only on an actual selection, so there is no settled-twice risk here;
    // the cancel path below is the only other exit.
    input.addEventListener(
      'change',
      () => {
        const file = input.files?.[0] ?? null
        cleanup()
        resolve(file)
      },
      { once: true }
    )

    // Not every browser reports a dismissal, so the window regaining focus is the
    // backstop. It is deferred so it cannot win the race against `change`, which
    // is dispatched before focus returns.
    const onFocusBack = (): void => {
      window.setTimeout(() => {
        if (input.files === null || input.files.length === 0) {
          cleanup()
          resolve(null)
        }
      }, CANCEL_GRACE_MS)
    }
    window.addEventListener('focus', onFocusBack, { once: true })

    function cleanup(): void {
      window.removeEventListener('focus', onFocusBack)
      input.remove()
    }

    document.body.append(input)
    input.click()
  })
}
