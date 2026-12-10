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

  // Receiver-aware: `document.cre` offers Document members with the
  // declaring interface as detail — the flat list carries no detail, so
  // seeing `Document` in the popup proves the receiver path ran.
  await page.keyboard.press('Control+a')
  await page.keyboard.insertText('document.cre')
  await expect(popup).toContainText('createElement')
  await expect(popup).toContainText('Document')

  // Bare dot: `document.` with no partial identifier still offers members.
  // Close the popup first so a stale popup from the previous step cannot
  // false-pass this assertion.
  await page.keyboard.press('Escape')
  await expect(popup).toBeHidden()
  await page.keyboard.press('Control+a')
  await page.keyboard.insertText('document.')
  await expect(popup).toBeVisible({ timeout: 10_000 })
  await expect(popup).toContainText('createElement')

  // Unresolved receiver: `el.` is not a known global, so no DOM members are
  // offered for it (the flat list would have matched `createElement`).
  await page.keyboard.press('Control+a')
  await page.keyboard.insertText('el.cre')
  await page.waitForTimeout(700)
  const unresolvedText = await page.evaluate(
    () => document.querySelector('.cm-tooltip-autocomplete')?.textContent ?? ''
  )
  expect(unresolvedText).not.toContain('createElement')

  // Inside a string literal the DOM source stays silent: no member names
  // are offered for prose. (Asserted on the popup's text rather than with
  // `.not.toContainText`, which fails when the popup is absent entirely —
  // and absent is exactly the desired outcome here.)
  await page.keyboard.press('Control+a')
  await page.keyboard.insertText('const s = "document.cre')
  await page.keyboard.press('Control+Space')
  await page.waitForTimeout(700)
  const popupText = await page.evaluate(
    () => document.querySelector('.cm-tooltip-autocomplete')?.textContent ?? ''
  )
  expect(popupText).not.toContain('createElement')
})
