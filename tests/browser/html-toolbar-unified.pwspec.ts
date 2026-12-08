import { expect, type Page, test } from '@playwright/test'

/**
 * The HTML page's toolbar is the unified shared shell.
 *
 * It carries the workspace controls (Edit/Preview, JavaScript gate, Refresh)
 * plus the full IDE group (find, replace, comment, indent, format, fold,
 * wrap, font size, save, fullscreen) in the one 40px `DocumentToolbar` —
 * the same source-editor bar the Code and Render surfaces publish, so every
 * CodeMirror page looks the same. General shell behaviour (roving focus,
 * overflow, pressed states) is covered by `rich-toolbar-unified.pwspec.ts`;
 * this file pins the HTML surface's own contract.
 */

const WIDE = { width: 1600, height: 900 }

let seq = 0

/** Creates an HTML page through the New page dialog and opens its workspace. */
async function openHtmlPage(page: Page): Promise<string> {
  seq += 1
  const title = `MinimalHtml ${Date.now()}-${seq}`
  await page.goto('/')
  await page.locator('[aria-label="New page"]').first().click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Title').fill(title)
  await dialog.locator('input[type="radio"]').nth(1).check()
  await dialog.getByRole('button', { name: /create/i }).click()
  await expect(page.getByTestId('html-editor-workspace')).toBeVisible({ timeout: 25_000 })
  await expect(page.getByTestId('source-toolbar')).toBeVisible({ timeout: 25_000 })
  return title
}

const IDE_CONTROLS_ON_THE_HTML_BAR = [
  'ide-find',
  'ide-replace',
  'ide-format',
  'ide-comment',
  'ide-indent',
  'ide-outdent',
  'ide-fold-all',
  'ide-unfold-all',
  'ide-word-wrap',
  'ide-font-decrease',
  'ide-font-reset',
  'ide-font-increase',
  'ide-save-now',
  'ide-fullscreen'
] as const

test.describe('the HTML toolbar is the unified source-editor bar', () => {
  test('there is exactly one toolbar with one roving tab stop', async ({ page }) => {
    await page.setViewportSize(WIDE)
    await openHtmlPage(page)

    await expect(page.getByRole('toolbar')).toHaveCount(1)
    await expect(page.getByRole('toolbar').locator('[tabindex="0"]')).toHaveCount(1)
  })

  test('workspace and IDE controls are on the bar', async ({ page }) => {
    await page.setViewportSize(WIDE)
    await openHtmlPage(page)

    for (const id of ['refresh-preview', 'html-view-toggle', 'js-enabled-toggle']) {
      await expect(page.getByTestId(id), `${id} must be on the bar`).toBeVisible()
    }
    for (const id of IDE_CONTROLS_ON_THE_HTML_BAR) {
      await expect(page.getByTestId(id), `${id} must be on the bar`).toBeVisible()
    }
    await expect(page.getByTestId('return-to-preview')).toHaveCount(0)
    await expect(page.locator('[data-testid^="html-field-"]')).toHaveCount(0)
  })

  test('the source page publishes its own name for the bar', async ({ page }) => {
    await page.setViewportSize(WIDE)
    await openHtmlPage(page)

    await expect(page.getByTestId('source-toolbar')).toHaveAttribute('role', 'toolbar')
  })

  test('the shell is the standard 40px height', async ({ page }) => {
    await page.setViewportSize(WIDE)
    await openHtmlPage(page)

    const height = await page.evaluate(() => {
      const bar = document.querySelector('[role="toolbar"]')
      return bar instanceof HTMLElement ? bar.getBoundingClientRect().height : -1
    })
    expect(height).toBe(40)
  })

  test('Edit reveals the editor beside the preview', async ({ page }) => {
    await page.setViewportSize(WIDE)
    await openHtmlPage(page)

    await expect(page.getByTestId('code-editor-html')).toBeHidden()
    await page.getByTestId('html-view-toggle').click()
    await expect(page.getByTestId('code-editor-html')).toBeVisible({ timeout: 25_000 })
    await expect(page.getByTestId('preview-iframe')).toBeVisible()
  })

  test('no horizontal overflow at mobile and narrow widths', async ({ page }) => {
    await page.setViewportSize(WIDE)
    await openHtmlPage(page)

    for (const size of [
      { width: 390, height: 844 },
      { width: 1000, height: 1400 }
    ]) {
      await page.setViewportSize(size)
      await page.waitForTimeout(300)
      const measured = await page.evaluate(() => ({
        scrollWidth: document.documentElement.scrollWidth,
        innerWidth: window.innerWidth
      }))
      expect(measured.scrollWidth, `overflow at ${size.width}px`).toBeLessThanOrEqual(
        measured.innerWidth + 1
      )
    }
  })
})
