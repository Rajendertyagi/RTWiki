import { expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'
import { clickControl } from './utils/toolbar.js'

/**
 * Include Note block: insertable from the toolbar and slash menu, and renders
 * a read-only card. Headless Playwright only.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

const EDITABLE = '.bn-editor'

async function newRichNote(page: Page): Promise<void> {
  const title = uniqueTitle('Include')
  await page.goto('/')
  await page.locator('[aria-label="New page"]').first().click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Title').fill(title)
  await dialog.getByRole('button', { name: /create/i }).click()
  await expect(page.locator(EDITABLE)).toBeVisible()
}

test.describe('Include Note insertion', () => {
  test.beforeAll(async ({ request }) => {
    await purgeUntitledPages(request)
  })

  test('inserts an Include Note from the toolbar', async ({ page }) => {
    await newRichNote(page)
    await clickControl(page, 'insert-include')
    await expect(page.getByTestId('include-picker')).toBeVisible()
  })

  test('inserts an Include Note from the slash menu', async ({ page }) => {
    await newRichNote(page)
    await page.locator(EDITABLE).click()
    await page.keyboard.type('/Include Note')
    const suggestion = page
      .locator('.bn-suggestion-menu, [class*="suggestion-menu"]')
      .getByText('Include Note', { exact: true })
      .first()
    await expect(suggestion).toBeVisible()
    await suggestion.click()
    await expect(page.getByTestId('include-picker')).toBeVisible()
  })
})
