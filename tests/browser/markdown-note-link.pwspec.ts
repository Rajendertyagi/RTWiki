import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * `[[ ]]` note links in the Markdown editor (plan F2 / M2b).
 *
 * ## Why this is a browser test
 *
 * The completion source and the renderer are unit-tested headlessly. What is
 * not decidable without a browser is the wired path: typing `[[` in the real
 * CodeMirror view must raise the completion popup (CodeMirror's default
 * activation only fires on word characters, which is why the source matches
 * the trigger explicitly), accepting an option must insert the canonical
 * `[[<id>]]` into the live document, the preview must render that id as a
 * link carrying the target's title, and clicking the link must navigate
 * through the workspace's `onOpenPage` seam rather than following the href.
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

/** Opens a Markdown page in Edit mode with a live caret. */
async function openMarkdownNoteInEdit(page: Page, id: string): Promise<void> {
  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.locator('.cm-content')).toBeVisible({ timeout: 20_000 })
  await page.waitForTimeout(300)
}

/**
 * The document text, read from the live CodeMirror instance.
 *
 * Joins the `.cm-line` divs with `\n`: a bare `textContent` would concatenate
 * lines without their breaks.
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

test('typing [[ offers the target page, inserts [[id]], previews its title as a link, and clicking it navigates', async ({
  page,
  request
}) => {
  seq += 1
  const targetTitle = `WikiLinkTarget ${Date.now()}-${seq}`
  const targetId = await seedMarkdownPage(request, targetTitle, '# Target\n')
  const sourceId = await seedMarkdownPage(request, `WikiLinkSource ${Date.now()}-${seq}`, 'See: ')

  await openMarkdownNoteInEdit(page, sourceId)
  await page.locator('.cm-content').click()
  await page.keyboard.press('End')
  await page.keyboard.type('[[WikiLinkTarget')

  const popup = page.locator('.cm-tooltip-autocomplete')
  await expect(popup).toBeVisible()
  await expect(popup).toContainText(targetTitle)
  // Accept the target's option. CodeMirror renders options as
  // `li[role="option"]` with no class, and its Enter-to-accept refuses
  // within `interactionDelay` of the popup opening, so the click is the
  // reliable path here. The accessible name is label + detail (the page
  // id), so the title matches as a substring.
  await popup.getByRole('option', { name: targetTitle }).click()

  // The canonical id form is what lands in the source. (The editor's
  // close-brackets may leave auto-closed `]]` trailing the insertion, so
  // this asserts containment, not equality.)
  await expect.poll(() => docText(page)).toContain(`[[${targetId}]]`)

  // Preview shows the target's title as an internal link.
  await page.getByTestId('markdown-view-toggle').click()
  const preview = page.getByTestId('markdown-rendered')
  const link = preview.locator(`a[href="#/page/${targetId}"]`)
  await expect(link).toBeVisible()
  await expect(link).toHaveText(targetTitle)

  // Clicking it navigates to the target page through the workspace seam.
  await link.click()
  await expect(page.getByTestId('editor-title')).toHaveText(targetTitle)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible()
})

test('the [[ option list narrows as the query is typed', async ({ page, request }) => {
  // Regression: `validFor` + `filter: false` used to freeze the first result,
  // so typing more characters never narrowed the options. The source must be
  // re-queried on each keystroke (no `validFor`) while CM-side filtering stays
  // off (the source filters titles itself).
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const alphaTitle = `NarrowAlpha ${stamp}`
  const betaTitle = `NarrowBeta ${stamp}`
  await seedMarkdownPage(request, alphaTitle, '# Alpha\n')
  await seedMarkdownPage(request, betaTitle, '# Beta\n')
  const sourceId = await seedMarkdownPage(request, `NarrowSource ${stamp}`, 'See: ')

  await openMarkdownNoteInEdit(page, sourceId)
  await page.locator('.cm-content').click()
  await page.keyboard.press('End')
  await page.keyboard.type('[[Narrow')

  const popup = page.locator('.cm-tooltip-autocomplete')
  await expect(popup).toBeVisible()
  await expect(popup).toContainText(alphaTitle)
  await expect(popup).toContainText(betaTitle)

  await page.keyboard.type('Alpha')
  await expect(popup).toContainText(alphaTitle)
  await expect(popup).not.toContainText(betaTitle)
})
