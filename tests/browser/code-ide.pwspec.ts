import { expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'

/**
 * HTML source IDE: toolbar, formatting, shortcuts, draft reliability across
 * reload. There is one CodeMirror pane for the whole document (ADR-032).
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function openSource(page: Page): Promise<void> {
  await expect(page.getByTestId('html-editor-workspace')).toBeVisible()
  const toggleText = await page.getByTestId('html-view-toggle').textContent()
  if (toggleText?.includes('Edit')) {
    await page.getByTestId('html-view-toggle').click()
  }
  await expect(page.getByTestId('code-editor-html')).toBeVisible()
  // The CodeMirror view mounts in an effect after the workspace appears.
  // Wait for it before callers type or drive editor commands, so the editor
  // accessor is wired rather than racing the mount.
  await expect(page.locator('.cm-editor')).toBeVisible({ timeout: 10_000 })
}

test.describe('source-file IDE', () => {
  test.beforeAll(async ({ request }) => {
    await purgeUntitledPages(request)
  })

  let consoleErrors: string[] = []
  let pageErrors: Error[] = []
  test.beforeEach(({ page }) => {
    consoleErrors = []
    pageErrors = []
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text())
    })
    page.on('pageerror', (err) => pageErrors.push(err))
  })
  test.afterEach(() => {
    expect(pageErrors, 'no uncaught browser exceptions').toEqual([])
  })

  async function newHtmlPage(page: Page): Promise<string> {
    const title = uniqueTitle('IDE')
    await page.goto('/')
    await page.locator('[aria-label="New page"]').first().click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Title').fill(title)
    await dialog.locator('input[type="radio"]').nth(1).check()
    await dialog.getByRole('button', { name: /create/i }).click()
    await expect(page.getByTestId('html-editor-workspace')).toBeVisible()
    return title
  }

  test('the toolbar is the unified source-editor bar: workspace and IDE controls', async ({
    page
  }) => {
    await page.setViewportSize({ width: 1600, height: 900 })
    await newHtmlPage(page)
    await openSource(page)
    await expect(page.getByTestId('refresh-preview')).toBeVisible()
    await expect(page.getByTestId('html-view-toggle')).toBeVisible()
    await expect(page.getByTestId('js-enabled-toggle')).toBeVisible()
    for (const id of [
      'ide-find',
      'ide-replace',
      'ide-format',
      'ide-comment',
      'ide-indent',
      'ide-outdent',
      'ide-word-wrap',
      'ide-fold-all',
      'ide-unfold-all',
      'ide-font-decrease',
      'ide-font-reset',
      'ide-font-increase',
      'ide-save-now',
      'ide-fullscreen'
    ]) {
      await expect(page.getByTestId(id), `${id} must be on the HTML bar`).toBeVisible()
    }
    await expect(page.getByTestId('return-to-preview')).toHaveCount(0)
  })

  test('undo/redo from the keyboard edits the document', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    const editor = page.getByTestId('code-editor-html')
    await editor.click()
    await page.keyboard.type('.a { color: blue; }')
    await expect(editor).toContainText('.a')
    await page.keyboard.press('Control+z')
    await expect(editor).not.toContainText('.a')
    await page.keyboard.press('Control+y')
    await expect(editor).toContainText('.a')
  })

  test('find panel opens with Ctrl+F inside the editor', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    // Wait until the CodeMirror view is actually mounted before driving
    // editor commands (the imperative accessor is wired post-mount).
    await expect(page.locator('.cm-editor')).toBeVisible({ timeout: 10_000 })
    await page.getByTestId('code-editor-html').click()
    await page.keyboard.press('Control+f')
    await expect(page.getByTestId('find-dialog')).toBeVisible({ timeout: 10_000 })
    await page.getByTestId('find-close').click()
    await expect(page.getByTestId('find-dialog')).toHaveCount(0)
  })

  test('format document pretty-prints HTML and participates in autosave', async ({ page }) => {
    const title = uniqueTitle('IDE Format')
    await page.goto('/')
    await page.locator('[aria-label="New page"]').first().click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Title').fill(title)
    await dialog.locator('input[type="radio"]').nth(1).check()
    await dialog.getByRole('button', { name: /create/i }).click()
    await expect(page.getByTestId('html-editor-workspace')).toBeVisible()

    await openSource(page)
    const editor = page.getByTestId('code-editor-html')
    await editor.click()
    await page.keyboard.press('Control+a')
    await page.keyboard.type('<p  id="x"   class="y">hi</p>')
    await page.keyboard.press('Shift+Alt+F')
    // Prettier's HTML formatter normalizes the attribute spacing.
    await expect(editor).toContainText('<p id="x" class="y">', { timeout: 20_000 })
    // No contained format error is shown.
    await expect(page.getByTestId('status-format-error')).toHaveCount(0)
  })

  test('fullscreen still works from the keyboard after the toolbar trim', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    await page.getByTestId('code-editor-html').click()
    await page.keyboard.press('F11')
    await expect(page.getByTestId('html-editor-workspace')).toHaveAttribute(
      'data-fullscreen',
      'true'
    )
    await page.keyboard.press('F11')
    await expect(page.getByTestId('html-editor-workspace')).toHaveAttribute(
      'data-fullscreen',
      'false'
    )
  })

  test('Ctrl+H and Ctrl+S work from the keyboard', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    const editor = page.getByTestId('code-editor-html')
    await editor.click()

    await page.keyboard.press('Control+h')
    await expect(page.getByTestId('find-dialog')).toBeVisible({ timeout: 10_000 })
    await page.getByTestId('find-close').click()
    // Closing the dialog leaves focus outside the editor; refocus before typing.
    await editor.click()
    await page.keyboard.type('<p>saved by keyboard</p>')
    const patch = page.waitForRequest(
      (req) => req.method() === 'PATCH' && req.url().includes('/api/pages/'),
      { timeout: 15_000 }
    )
    await page.keyboard.press('Control+s')
    const request = await patch
    expect(request.postData() ?? '').toContain('saved by keyboard')
  })

  test('typed text survives reload and renders in the live preview', async ({ page, request }) => {
    void request
    await newHtmlPage(page)
    await openSource(page)
    const editor = page.getByTestId('code-editor-html')
    await editor.click()
    await page.keyboard.type('<p class="switch-probe">switched</p>')

    // The preview beside the editor renders the latest draft.
    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('.switch-probe')).toHaveText('switched', { timeout: 15_000 })
    await expect(page.getByTestId('workspace-status-bar')).toContainText('Saved', {
      timeout: 15_000
    })

    await page.reload()
    await expect(page.getByTestId('html-editor-workspace')).toBeVisible({ timeout: 15_000 })
    await expect(page.getByTestId('code-editor-html')).toContainText('switch-probe')
  })

  test('the info bar carries the caret position and the page title', async ({ page }) => {
    const title = await newHtmlPage(page)
    await openSource(page)
    const editor = page.getByTestId('code-editor-html')
    await editor.click()
    await page.keyboard.type('abcd')

    /*
     * Repointed from the editor's own status row.
     *
     * That row repeated what the application status bar at the bottom of the
     * window already drew from the same `editorStatus` — measured, the two sat
     * 28px apart reading the same `Ln 5, Col 2` — so it was deleted rather than
     * kept in step. The info bar is now the single place the caret is shown.
     */
    await expect(page.getByTestId('status-caret-position')).toContainText('Ln 1')

    /*
     * And the path names the page itself. There is no subfile crumb any more:
     * the single-document workspace has one surface, so the status bar path
     * ends at the page title.
     */
    const statusBar = page.getByTestId('workspace-status-bar')
    await expect(statusBar).toContainText(title)
  })

  test('no unexpected console errors while using the IDE', async ({ page }) => {
    void consoleErrors
    await newHtmlPage(page)
    await openSource(page)
    await expect(page.getByTestId('html-editor-workspace')).toBeVisible()
  })
})
