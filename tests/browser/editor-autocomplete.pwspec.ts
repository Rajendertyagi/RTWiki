import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * The autocomplete popup must actually appear. The extension and the language
 * completion sources are already loaded; this proves they are wired, which no
 * unit test can (it is DOM behaviour).
 */

const POPUP = '.cm-tooltip-autocomplete'

async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: 'html' | 'code',
  content: string
): Promise<void> {
  const res = await request.post('/api/pages', { data: { title, pageType, content } })
  expect(res.status()).toBe(201)
}

async function openPage(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await page.evaluate(() => sessionStorage.clear())
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
}

test.describe('editor autocomplete', () => {
  test('typing < in the HTML editor offers tag completions', async ({ page, request }) => {
    const title = `AcHtml ${Date.now()}`
    await seedPage(
      request,
      title,
      'html',
      JSON.stringify({ version: 3, html: '<p>hi</p>', jsEnabled: true })
    )
    await openPage(page, title)
    await page.getByTestId('html-view-toggle').click()
    const content = page.locator('[data-testid="code-editor-html"] .cm-content')
    await expect(content).toBeVisible()
    await content.click()
    await page.keyboard.press('Control+End')
    await page.keyboard.type('\n<')

    await expect(page.locator(POPUP)).toBeVisible({ timeout: 10_000 })
    await expect(page.locator(POPUP)).toContainText(/div|span|section/)
  })

  test('typing a snippet prefix in the JS editor offers completions', async ({ page, request }) => {
    const title = `AcJs ${Date.now()}`
    await seedPage(
      request,
      title,
      'code',
      JSON.stringify({ version: 1, language: 'javascript', source: '' })
    )
    await openPage(page, title)
    const content = page.locator('[data-testid="code-editor-javascript"] .cm-content')
    await expect(content).toBeVisible()
    await content.click()
    await page.keyboard.type('fun')

    await expect(page.locator(POPUP)).toBeVisible({ timeout: 10_000 })
    await expect(page.locator(POPUP)).toContainText(/function/)
  })
})
