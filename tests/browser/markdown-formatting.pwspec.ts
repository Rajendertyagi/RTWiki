import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * Markdown formatting shortcuts in the source editor (plan F1 / M1a).
 *
 * ## Why this is a browser test
 *
 * The string transforms behind these keys (`wrapInline` / `wrapInlinePerLine`)
 * are pure and already unit-tested. What is not decidable without a browser is
 * the path from a real keystroke, through CodeMirror's keymap precedence, into
 * a real editor: `extraKeys` sit first in the shared keymap, so `Mod-i` must
 * beat `defaultKeymap`'s `selectParentSyntax`, and each `run` must return true
 * so the keystroke is handled rather than falling through. A unit test of the
 * pure transforms cannot catch a binding that never fires.
 *
 * Every test here seeds a Markdown page, opens it in Edit mode, selects text
 * in the real CodeMirror view, presses a real shortcut and reads the document
 * back from the live editor DOM.
 */

let seq = 0

async function openMarkdownNote(
  page: Page,
  request: APIRequestContext,
  markdown: string
): Promise<string> {
  seq += 1
  const title = `FormattingProbe ${Date.now()}-${seq}`
  const res = await request.post('/api/pages', {
    // The envelope, not raw text: a Markdown page's stored content is
    // `{ version, markdown }`, and the API answers 400 for anything else.
    data: { title, pageType: 'markdown', content: JSON.stringify({ version: 1, markdown }) }
  })
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page?: { id: string }; id?: string }
  const id = body.page?.id ?? body.id
  if (!id) throw new Error('the created page had no id')
  await page.goto(`/?page=${id}`)
  // The editor must be in Edit mode for a caret to exist; Preview is the default.
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.locator('.cm-content')).toBeVisible({ timeout: 20_000 })
  await page.waitForTimeout(300)
  return id
}

/**
 * The document text, read from the live CodeMirror instance.
 *
 * Joins the `.cm-line` divs with `\n`: a bare `textContent` would concatenate
 * lines without their breaks (hiding per-line wrapping), and `innerText` —
 * which unified-toolbar uses — trips the `useDomNodeTextContent` lint.
 */
async function docText(page: Page): Promise<string> {
  return page.evaluate(() => {
    const content = document.querySelector('.cm-content') as HTMLElement | null
    const lines = content?.querySelectorAll('.cm-line')
    if (!lines) return ''
    return Array.from(lines)
      .map((line) => line.textContent ?? '')
      .join('\n')
  })
}

/** Focuses the editor and selects the whole document. */
async function selectAll(page: Page): Promise<void> {
  await page.locator('.cm-content').click()
  await page.keyboard.press('ControlOrMeta+a')
}

test.describe('Markdown formatting shortcuts', () => {
  test('Ctrl+B wraps the selection in bold', async ({ page, request }) => {
    await openMarkdownNote(page, request, 'hello')
    await selectAll(page)
    await page.keyboard.press('Control+b')
    await expect.poll(() => docText(page)).toContain('**hello**')
  })

  test('Ctrl+I wraps the selection in italic', async ({ page, request }) => {
    await openMarkdownNote(page, request, 'hello')
    await selectAll(page)
    await page.keyboard.press('Control+i')
    await expect.poll(() => docText(page)).toContain('*hello*')
  })

  test('Ctrl+M wraps the selection in inline math', async ({ page, request }) => {
    await openMarkdownNote(page, request, 'hello')
    await selectAll(page)
    await page.keyboard.press('Control+m')
    await expect.poll(() => docText(page)).toContain('$hello$')
  })

  test('Ctrl+Shift+X wraps each selected line in strikethrough', async ({ page, request }) => {
    await openMarkdownNote(page, request, 'one\ntwo')
    await selectAll(page)
    await page.keyboard.press('Control+Shift+X')
    // Per-line wrapping: each line carries its own pair. Wrapping the whole
    // selection instead would produce `~~one` / `two~~` and fail both.
    await expect.poll(() => docText(page)).toContain('~~one~~')
    await expect.poll(() => docText(page)).toContain('~~two~~')
  })

  test('Ctrl+B with an empty selection inserts the pair with the caret between', async ({
    page,
    request
  }) => {
    await openMarkdownNote(page, request, 'hello')
    await page.locator('.cm-content').click()
    // Collapse any selection to the end of the line, then wrap nothing.
    await page.keyboard.press('End')
    await page.keyboard.press('Control+b')
    await page.keyboard.type('x')
    await expect.poll(() => docText(page)).toContain('**x**')
  })

  test('Ctrl+B on an already-bold selection removes the delimiters', async ({ page, request }) => {
    await openMarkdownNote(page, request, '**hello**')
    await selectAll(page)
    await page.keyboard.press('Control+b')
    await expect.poll(async () => (await docText(page)).includes('**')).toBe(false)
    expect(await docText(page)).toContain('hello')
  })
})
