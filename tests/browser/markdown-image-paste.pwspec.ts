import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * Image paste into the Markdown editor (plan F5 / M4).
 *
 * ## Why this is a browser test
 *
 * The widget/sequential-upload logic is unit-tested headlessly with a
 * mocked `uploadImage`. What is not decidable without a browser is the
 * wired path: a real paste event carrying an image file must reach the
 * editor's DOM handler, upload through the real `POST /api/attachments`
 * route, insert `![alt](url)` into the live CodeMirror document, and
 * render as an image in the Markdown preview beside the editor.
 */

let seq = 0

async function openMarkdownNoteInEdit(
  page: Page,
  request: APIRequestContext,
  markdown: string
): Promise<string> {
  seq += 1
  const title = `ImagePasteProbe ${Date.now()}-${seq}`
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
 * Joins the `.cm-line` divs with `\n`: a bare `textContent` would
 * concatenate lines without their breaks.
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

/** A 1×1 transparent PNG, as base64. */
const PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII='

test('pasting a PNG inserts ![alt](url) in the source and renders it in the preview', async ({
  page,
  request
}) => {
  await openMarkdownNoteInEdit(page, request, 'Before paste')
  await page.locator('.cm-content').click()
  await page.keyboard.press('End')

  // Dispatch a paste carrying one image file, as a browser clipboard paste
  // of an image does. The editor's paste handler is the code under test;
  // the upload itself goes through the real attachments route.
  await page.evaluate((base64) => {
    const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0))
    const file = new File([bytes], 'paste-test.png', { type: 'image/png' })
    const transfer = new DataTransfer()
    transfer.items.add(file)
    const event = new ClipboardEvent('paste', {
      clipboardData: transfer,
      bubbles: true,
      cancelable: true
    })
    document.querySelector('.cm-content')?.dispatchEvent(event)
  }, PNG_BASE64)

  // The completed insertion lands in the source at the caret.
  await expect
    .poll(() => docText(page), { timeout: 15_000 })
    .toContain('![paste-test.png](/api/attachments/')
  // The uploading chip is gone once the insertion lands.
  await expect(page.locator('.rtwiki-md-uploading-chip')).toHaveCount(0)

  // The preview (visible beside the source in Edit mode) renders the
  // inserted image, loaded from the attachment URL.
  const previewImage = page.getByTestId('markdown-rendered').locator('img')
  await expect(previewImage).toBeVisible()
  await expect
    .poll(
      () =>
        page.evaluate(() => {
          const img = document.querySelector(
            '[data-testid="markdown-rendered"] img'
          ) as HTMLImageElement | null
          return img ? img.naturalWidth : 0
        }),
      { timeout: 15_000 }
    )
    .toBeGreaterThan(0)
})
