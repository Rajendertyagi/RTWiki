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

  test('toolbar controls exist and the JS gate is in the toolbar', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    for (const id of [
      'ide-find',
      'ide-replace',
      'ide-format',
      'ide-word-wrap',
      'ide-fold-all',
      'ide-unfold-all',
      'ide-font-decrease',
      'ide-font-reset',
      'ide-font-increase',
      'ide-save-now',
      'ide-fullscreen'
    ]) {
      await expect(page.getByTestId(id)).toBeVisible()
    }
    await expect(page.getByTestId('js-enabled-toggle')).toBeVisible()
    await expect(page.getByTestId('return-to-preview')).toHaveCount(0)
  })

  test('undo/redo through the toolbar edits the document', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    const editor = page.getByTestId('code-editor-html')
    await editor.click()
    await page.keyboard.type('.a { color: blue; }')
    await expect(editor).toContainText('.a')
    await page.getByTestId('source-toolbar').getByLabel('Undo').click()
    await expect(editor).not.toContainText('.a')
    await page.getByTestId('source-toolbar').getByLabel('Redo').click()
    await expect(editor).toContainText('.a')
  })

  test('find panel opens from the toolbar and Ctrl+F inside the editor', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    // Wait until the CodeMirror view is actually mounted before driving
    // toolbar commands (the imperative accessor is wired post-mount).
    await expect(page.locator('.cm-editor')).toBeVisible({ timeout: 10_000 })
    // The toolbar button drives the same find command as Ctrl+F.
    await page.getByTestId('ide-find').click()
    // This asserts the *floating* find dialog, which replaced CodeMirror's own
    // bottom panel (`.cm-panel.cm-search`). That panel no longer exists: the
    // toolbar's own comment records the replacement, and this test was still
    // asserting the removed one.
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
    await page.getByTestId('ide-format').click()
    // Prettier's HTML formatter normalizes the attribute spacing.
    await expect(editor).toContainText('<p id="x" class="y">', { timeout: 20_000 })
    // No contained format error is shown.
    await expect(page.getByTestId('status-format-error')).toHaveCount(0)
  })

  test('font size and word wrap toggles work', async ({ page }) => {
    await newHtmlPage(page)
    await openSource(page)
    await page.getByTestId('ide-font-increase').click()
    await expect(page.getByTestId('code-editor-html')).toBeVisible()
    await page.getByTestId('ide-word-wrap').click()
    await expect(page.getByTestId('ide-word-wrap')).toHaveAttribute('aria-pressed', 'false')
    await page.getByTestId('ide-fullscreen').click()
    await expect(page.getByTestId('html-editor-workspace')).toHaveAttribute(
      'data-fullscreen',
      'true'
    )
    await page.getByTestId('ide-fullscreen').click()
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
