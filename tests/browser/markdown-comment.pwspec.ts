import { type APIRequestContext, expect, test } from '@playwright/test'

/**
 * `%%comment%%` hidden text, inline (plan M7a) and block (M7a2): visible
 * and dimmed in the source editor, absent from the preview.
 *
 * ## Why this is a browser test
 *
 * The renderer swallow and the range finder are unit-tested headlessly.
 * What is not decidable without a browser is the wired path: the seeded
 * source must show in Edit mode with the `.rt-md-comment` decoration
 * applied by the CodeMirror ViewPlugin, and the Preview must render the
 * surrounding text without the comment content.
 */

let seq = 0

async function seedMarkdownPage(
  request: APIRequestContext,
  title: string,
  markdown: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    // The envelope, not raw text: a Markdown page's stored content is
    // `{ version, markdown }`, and the API answers 400 for anything else.
    data: { title, pageType: 'markdown', content: JSON.stringify({ version: 1, markdown }) }
  })
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page?: { id: string }; id?: string }
  const id = body.page?.id ?? body.id
  if (!id) throw new Error('the created page had no id')
  return id
}

test('%%comment%% is dimmed in Edit mode and absent from Preview', async ({ page, request }) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const pageId = await seedMarkdownPage(
    request,
    `MarkdownComment ${stamp}`,
    'Visible %%secret%% text\n'
  )

  // The Markdown workspace opens in Preview: the comment is already gone.
  await page.goto(`/?page=${pageId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  const preview = page.getByTestId('markdown-rendered')
  await expect(preview).toContainText('Visible')
  await expect(preview).toContainText('text')
  await expect(preview).not.toContainText('secret')

  // Edit mode: the source is there verbatim, dimmed by the decoration.
  await page.getByTestId('markdown-view-toggle').click()
  const editor = page.locator('.cm-content')
  await expect(editor).toBeVisible({ timeout: 20_000 })
  await expect(editor).toContainText('%%secret%%')
  const dimmed = page.locator('.rt-md-comment')
  await expect(dimmed).toBeVisible()
  await expect(dimmed).toContainText('%%secret%%')

  // Back to Preview: still absent, surrounding text intact.
  await page.getByTestId('markdown-view-toggle').click()
  await expect(preview).toContainText('Visible')
  await expect(preview).toContainText('text')
  await expect(preview).not.toContainText('secret')
})

test('block %% comment hides its lines in Preview and dims them in Edit', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const pageId = await seedMarkdownPage(
    request,
    `MarkdownBlockComment ${stamp}`,
    'Before\n\n%%\nhiddenblock\n%% visibletail\n'
  )

  // Preview: the hidden paragraph is gone; the text after the closing %%
  // on its line renders.
  await page.goto(`/?page=${pageId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  const preview = page.getByTestId('markdown-rendered')
  await expect(preview).toContainText('Before')
  await expect(preview).toContainText('visibletail')
  await expect(preview).not.toContainText('hiddenblock')

  // Edit mode: the source is verbatim and the whole block span — markers
  // and hidden line — carries the dimming decoration.
  await page.getByTestId('markdown-view-toggle').click()
  const editor = page.locator('.cm-content')
  await expect(editor).toBeVisible({ timeout: 20_000 })
  await expect(editor).toContainText('hiddenblock')
  await expect(page.locator('.rt-md-comment', { hasText: 'hiddenblock' })).toBeVisible()
  await expect(page.locator('.rt-md-comment', { hasText: '%%' }).first()).toBeVisible()

  // Back to Preview: still hidden, trailing text intact.
  await page.getByTestId('markdown-view-toggle').click()
  await expect(preview).toContainText('visibletail')
  await expect(preview).not.toContainText('hiddenblock')
})
