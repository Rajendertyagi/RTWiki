import { expect, test } from '@playwright/test'

/**
 * DOM-typed completion: names come from TypeScript's lib.dom.d.ts (extracted
 * at build time), offered inside JavaScript editors through CodeMirror's
 * completion popup.
 */
test('a JavaScript note completes DOM names', async ({ page, request }) => {
  const title = `DomCompletion ${Date.now()}`
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'code',
      content: JSON.stringify({ version: 1, language: 'javascript', source: '' })
    }
  })
  expect(res.status()).toBe(201)

  await page.goto('/')
  await page.evaluate(() => sessionStorage.clear())
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
  const content = page.locator('[data-testid="code-editor-javascript"] .cm-content')
  await expect(content).toBeVisible()
  await content.click()
  await page.keyboard.type('MediaKey')

  const popup = page.locator('.cm-tooltip-autocomplete')
  await expect(popup).toBeVisible({ timeout: 10_000 })
  await expect(popup).toContainText('MediaKeySystemAccess')

  // Member completion after a dot uses the same dataset.
  await page.keyboard.press('Control+a')
  await page.keyboard.insertText('document.ad')
  await expect(popup).toContainText('addEventListener')
})
