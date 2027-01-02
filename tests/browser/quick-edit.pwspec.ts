import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Quick Edit: the full page workspace in a popup, Trilium-style.
 *
 * Isolation is the contract these tests pin: the popup edits its own page
 * without touching the main tab's selection, URL, status bar or flush
 * registration. Duplicate test ids and two `role="toolbar"` elements exist
 * while it is open, so every locator here is scoped to the dialog.
 */

let seq = 0

function uniqueTitle(base: string): string {
  seq += 1
  return `${base} ${Date.now()}-${seq}`
}

async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: 'rich' | 'code' | 'markdown' | 'html',
  content = ''
): Promise<string> {
  const res = await request.post('/api/pages', { data: { title, pageType, content } })
  expect(res.status(), 'seed page should be created').toBe(201)
  const body = (await res.json()) as { page?: { id: string }; id?: string }
  const id = body.page?.id ?? body.id
  if (!id) throw new Error('the created page had no id')
  return id
}

async function readPageContent(request: APIRequestContext, id: string): Promise<string> {
  const res = await request.get(`/api/pages/${id}`)
  expect(res.status()).toBe(200)
  const body = (await res.json()) as { page: { content: string } }
  return body.page.content
}

function treeRow(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

async function rightClickTreeRow(
  page: Page,
  id: string,
  modifiers?: Array<'Control' | 'Meta' | 'Shift' | 'Alt'>
): Promise<void> {
  await waitForRow(page, id)
  await treeRow(page, id).click({ button: 'right', ...(modifiers ? { modifiers } : {}) })
}
/**
 * The visible popup. `data-testid` sits on Mantine's hidden Modal-root wrapper,
 * so scoping by the dialog role is what addresses the rendered content; the
 * toolbar filter keeps it distinct from the delete confirmation, which is
 * also a dialog.
 */
function quickEditDialog(page: Page) {
  return page.getByRole('dialog').filter({ has: page.getByRole('toolbar') })
}

test.describe('Quick Edit popup', () => {
  test('tree menu opens it, edits save, and the main tab is untouched', async ({
    page,
    request
  }) => {
    const mainTitle = uniqueTitle('Main')
    const mainId = await seedPage(request, mainTitle, 'rich')
    const targetTitle = uniqueTitle('QuickTarget')
    const targetId = await seedPage(request, targetTitle, 'rich')

    await page.goto(`/?page=${mainId}`)
    await expect(page.locator('[data-testid="rich-editor"]').first()).toBeVisible({
      timeout: 20_000
    })
    const urlBefore = page.url()
    const statusBefore = await page.getByTestId('workspace-status-bar').textContent()

    await rightClickTreeRow(page, targetId)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    await expect(dialog).toBeVisible()
    // The popup hosts the real workspace: toolbar + editor.
    await expect(dialog.getByRole('toolbar')).toBeVisible()
    // Typing works immediately (modal focus trap vs editor focus).
    const dialogEditor = dialog.locator('.bn-editor').first()
    await dialogEditor.click()
    await page.keyboard.type('quick edit text')

    // Close through Escape, which flushes first.
    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()

    // Saved through the normal autosave path.
    await expect
      .poll(async () => readPageContent(request, targetId), { timeout: 20_000 })
      .toContain('quick edit text')

    // Main tab untouched: same URL, same open page, same status bar text.
    expect(page.url()).toBe(urlBefore)
    await expect(page.locator('[data-testid="rich-editor"]').first()).toBeVisible()
    expect(await page.getByTestId('workspace-status-bar').textContent()).toBe(statusBefore)
  })

  test('Ctrl+right-click on a tree row opens it directly, without the menu', async ({
    page,
    request
  }) => {
    const targetTitle = uniqueTitle('CtrlRight')
    const targetId = await seedPage(request, targetTitle, 'rich')
    await page.goto('/')
    await waitForRow(page, targetId)
    await expect(treeRow(page, targetId)).toBeVisible({ timeout: 20_000 })

    await rightClickTreeRow(page, targetId, ['Control'])

    await expect(quickEditDialog(page)).toBeVisible()
    await expect(page.getByTestId('tree-context-menu')).toHaveCount(0)
  })

  test('renaming in the popup updates the tree title', async ({ page, request }) => {
    const title = uniqueTitle('QuickRename')
    const id = await seedPage(request, title, 'rich')
    await page.goto('/')
    await waitForRow(page, id)
    await expect(treeRow(page, id)).toBeVisible({ timeout: 20_000 })

    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    const renamed = uniqueTitle('Renamed')
    await dialog.getByTestId('editor-title').dblclick()
    const input = dialog.getByRole('textbox', { name: 'Title' })
    await input.fill(renamed)
    await input.press('Enter')

    await expect(treeRow(page, id)).toContainText(renamed, { timeout: 15_000 })
  })

  test('closing the popup leaves the main tab’s flush working', async ({ page, request }) => {
    const mainTitle = uniqueTitle('FlushMain')
    const mainId = await seedPage(request, mainTitle, 'rich')
    const otherTitle = uniqueTitle('FlushOther')
    const otherId = await seedPage(request, otherTitle, 'rich')
    const popupTitle = uniqueTitle('FlushPopup')
    const popupId = await seedPage(request, popupTitle, 'rich')

    await page.goto(`/?page=${mainId}`)
    const mainEditor = page.locator('[data-testid="rich-editor"]').first()
    await expect(mainEditor).toBeVisible({ timeout: 20_000 })
    await mainEditor.locator('.bn-editor').first().click()
    await page.keyboard.type('main tab unsaved text')

    // Open and close the popup on a different page.
    await rightClickTreeRow(page, popupId)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()
    await expect(quickEditDialog(page)).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(quickEditDialog(page)).toBeHidden()

    // Navigating the main tab flushes through the global ref. If the popup
    // had clobbered it, this edit would not reach the server.
    await waitForRow(page, otherId)
    await treeRow(page, otherId).click()
    await expect(page.getByTestId('workspace-status-bar')).toBeVisible()
    await expect
      .poll(async () => readPageContent(request, mainId), { timeout: 20_000 })
      .toContain('main tab unsaved text')
  })

  /** A Rich document whose only content is one internal link to `targetId`. */
  function richLinkDoc(targetId: string): string {
    return JSON.stringify([
      {
        type: 'paragraph',
        content: [
          {
            type: 'link',
            href: `#/page/${targetId}`,
            content: [{ type: 'text', text: 'to target', styles: {} }]
          }
        ]
      }
    ])
  }

  test('Ctrl+click on an internal link opens the target in the popup, and Back returns', async ({
    page,
    request
  }) => {
    const targetTitle = uniqueTitle('LinkTarget')
    const targetId = await seedPage(request, targetTitle, 'rich')
    const sourceTitle = uniqueTitle('LinkSource')
    const sourceId = await seedPage(request, sourceTitle, 'rich', richLinkDoc(targetId))

    await page.goto(`/?page=${sourceId}`)
    const mainEditor = page.locator('[data-testid="rich-editor"]').first()
    await expect(mainEditor).toBeVisible({ timeout: 20_000 })

    await mainEditor
      .locator('a[href^="#/page/"]')
      .first()
      .click({ modifiers: ['Control'] })

    const dialog = quickEditDialog(page)
    await expect(dialog).toBeVisible()
    await expect(dialog.getByTestId('editor-title')).toHaveText(targetTitle)

    // Edits in the popup are flushed before the stack pops, so they persist.
    const dialogEditor = dialog.locator('.bn-editor').first()
    await expect(dialogEditor).toBeVisible({ timeout: 20_000 })
    await dialogEditor.click()
    await page.keyboard.type('edited in popup')

    await dialog.getByTestId('quick-edit-back').click()
    await expect(dialog.getByTestId('editor-title')).toHaveText(sourceTitle)

    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()

    await expect
      .poll(async () => readPageContent(request, targetId), { timeout: 20_000 })
      .toContain('edited in popup')
    // The main tab never moved.
    expect(new URL(page.url()).searchParams.get('page')).toBe(sourceId)
  })

  test('Ctrl+right-click on an internal link opens the target in the popup', async ({
    page,
    request
  }) => {
    const targetTitle = uniqueTitle('RightTarget')
    const targetId = await seedPage(request, targetTitle, 'rich')
    const sourceId = await seedPage(
      request,
      uniqueTitle('RightSource'),
      'rich',
      richLinkDoc(targetId)
    )

    await page.goto(`/?page=${sourceId}`)
    const mainEditor = page.locator('[data-testid="rich-editor"]').first()
    await expect(mainEditor).toBeVisible({ timeout: 20_000 })

    await mainEditor
      .locator('a[href^="#/page/"]')
      .first()
      .click({ button: 'right', modifiers: ['Control'] })

    const dialog = quickEditDialog(page)
    await expect(dialog).toBeVisible()
    await expect(dialog.getByTestId('editor-title')).toHaveText(targetTitle)
    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
  })

  test('Ctrl+click on a broken link shows the notice and opens no popup', async ({
    page,
    request
  }) => {
    // A well-formed id that has no page behind it.
    const missingId = '00000000-0000-4000-8000-000000000000'
    const sourceId = await seedPage(
      request,
      uniqueTitle('BrokenSource'),
      'rich',
      richLinkDoc(missingId)
    )

    await page.goto(`/?page=${sourceId}`)
    const mainEditor = page.locator('[data-testid="rich-editor"]').first()
    await expect(mainEditor).toBeVisible({ timeout: 20_000 })

    await mainEditor
      .locator('a[href^="#/page/"]')
      .first()
      .click({ modifiers: ['Control'] })

    await expect(page.getByTestId('broken-link-notice')).toBeVisible()
    await expect(quickEditDialog(page)).toHaveCount(0)
  })

  test('a failed save on close keeps the popup open with the error', async ({ page, request }) => {
    const title = uniqueTitle('FlushFail')
    const id = await seedPage(request, title, 'rich')
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    await expect(dialog).toBeVisible()
    const editor = dialog.locator('.bn-editor').first()
    await expect(editor).toBeVisible({ timeout: 20_000 })
    await editor.click()
    await page.keyboard.type('unsaved failure text')

    // Every page write fails from here on: the close must keep the popup and
    // say so rather than discard the edit.
    await page.route('**/api/pages/**', (route) => route.fulfill({ status: 500, body: 'nope' }))
    await page.keyboard.press('Escape')
    await expect(dialog.getByTestId('quick-edit-save-error')).toBeVisible({ timeout: 20_000 })
    await expect(dialog).toBeVisible()
    await page.unroute('**/api/pages/**')
  })

  test('the popup is 75% of the viewport wide on desktop', async ({ page, request }) => {
    await page.setViewportSize({ width: 1600, height: 900 })
    const id = await seedPage(request, uniqueTitle('QuickWidth'), 'rich')
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    await expect(dialog).toBeVisible()
    const box = await dialog.boundingBox()
    const viewport = page.viewportSize()
    expect(box).not.toBeNull()
    // Trilium parity: 75vw, within tolerance for borders.
    expect(box?.width ?? 0).toBeGreaterThan((viewport?.width ?? 0) * 0.7)
    expect(box?.width ?? 0).toBeLessThan((viewport?.width ?? 0) * 0.8)
  })

  test('the Quick edit menu row is single-line with no Kbd', async ({ page, request }) => {
    const id = await seedPage(request, uniqueTitle('QuickMenuRow'), 'rich')
    await page.goto('/')
    await rightClickTreeRow(page, id)
    const menu = page.getByTestId('tree-context-menu')
    await expect(menu).toBeVisible()

    const openItem = menu.getByRole('menuitem', { name: 'Open', exact: true })
    const quickItem = menu.getByRole('menuitem', { name: 'Quick edit', exact: true })
    await expect(quickItem).toHaveAttribute('title', /Right click/)
    // No wrapping Kbd anywhere in the menu row.
    await expect(quickItem.locator('kbd')).toHaveCount(0)
    const openBox = await openItem.boundingBox()
    const quickBox = await quickItem.boundingBox()
    expect(Math.abs((quickBox?.height ?? 0) - (openBox?.height ?? 0))).toBeLessThanOrEqual(2)
  })

  test('maximize opens the popup page in the main tab and persists edits', async ({
    page,
    request
  }) => {
    const id = await seedPage(request, uniqueTitle('QuickMax'), 'rich')
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    const editor = dialog.locator('.bn-editor').first()
    await expect(editor).toBeVisible({ timeout: 20_000 })
    await editor.click()
    await page.keyboard.type('maximize marker')

    await dialog.getByTestId('quick-edit-maximize').click()
    await expect(dialog).toBeHidden()
    expect(new URL(page.url()).searchParams.get('page')).toBe(id)
    await expect
      .poll(async () => readPageContent(request, id), { timeout: 20_000 })
      .toContain('maximize marker')
  })

  test('maximize failure keeps the popup open with the save error', async ({ page, request }) => {
    const id = await seedPage(request, uniqueTitle('QuickMaxFail'), 'rich')
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    const editor = dialog.locator('.bn-editor').first()
    await expect(editor).toBeVisible({ timeout: 20_000 })
    await editor.click()
    await page.keyboard.type('cannot save marker')

    await page.route('**/api/pages/**', (route) => route.fulfill({ status: 500, body: 'nope' }))
    await dialog.getByTestId('quick-edit-maximize').click()
    await expect(dialog.getByTestId('quick-edit-save-error')).toBeVisible({ timeout: 20_000 })
    await expect(dialog).toBeVisible()
    await page.unroute('**/api/pages/**')
  })

  test('opening the popup flushes the main tab first', async ({ page, request }) => {
    const mainId = await seedPage(request, uniqueTitle('OpenFlushMain'), 'rich')
    const popupId = await seedPage(request, uniqueTitle('OpenFlushPopup'), 'rich')
    await page.goto(`/?page=${mainId}`)
    const mainEditor = page.locator('[data-testid="rich-editor"]').first()
    await expect(mainEditor).toBeVisible({ timeout: 20_000 })
    await mainEditor.locator('.bn-editor').first().click()
    await page.keyboard.type('flushed before open')

    await rightClickTreeRow(page, popupId)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()
    await expect(quickEditDialog(page)).toBeVisible()

    // The main tab was saved as part of opening, without navigating it.
    await expect
      .poll(async () => readPageContent(request, mainId), { timeout: 20_000 })
      .toContain('flushed before open')
  })

  test('a failed opening flush does not open the popup', async ({ page, request }) => {
    const mainId = await seedPage(request, uniqueTitle('OpenFlushFailMain'), 'rich')
    const popupId = await seedPage(request, uniqueTitle('OpenFlushFailPopup'), 'rich')
    await page.goto(`/?page=${mainId}`)
    const mainEditor = page.locator('[data-testid="rich-editor"]').first()
    await expect(mainEditor).toBeVisible({ timeout: 20_000 })
    await mainEditor.locator('.bn-editor').first().click()
    await page.keyboard.type('unsavable main text')

    await page.route('**/api/pages/**', (route) => route.fulfill({ status: 500, body: 'nope' }))
    await rightClickTreeRow(page, popupId)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    await expect(page.getByTestId('pending-flush-error')).toBeVisible({ timeout: 20_000 })
    await expect(quickEditDialog(page)).toHaveCount(0)
    await page.unroute('**/api/pages/**')
  })

  test('same-page maximize is refused, and closing reconciles the main tab', async ({
    page,
    request
  }) => {
    const id = await seedPage(request, uniqueTitle('QuickSamePage'), 'rich')
    await page.goto(`/?page=${id}`)
    await expect(page.locator('[data-testid="rich-editor"]').first()).toBeVisible({
      timeout: 20_000
    })

    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()
    const dialog = quickEditDialog(page)
    const editor = dialog.locator('.bn-editor').first()
    await expect(editor).toBeVisible({ timeout: 20_000 })
    await editor.click()
    await page.keyboard.type('same page marker')

    // Refused: no navigation, popup stays, local message shown.
    await dialog.getByTestId('quick-edit-maximize').click()
    await expect(dialog.getByTestId('quick-edit-maximize-error')).toBeVisible({
      timeout: 20_000
    })
    await expect(dialog).toBeVisible()
    expect(new URL(page.url()).searchParams.get('page')).toBe(id)

    // Closing reconciles: the main editor remounts from the saved content.
    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
    await expect(
      page.locator('[data-testid="rich-editor"]').first().locator('.bn-editor').first()
    ).toContainText('same page marker', { timeout: 20_000 })
  })

  test('delete from the popup: confirm stacks above, cancel keeps it, confirm closes it', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('QuickDelete')
    const id = await seedPage(request, title, 'rich')
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    await expect(dialog).toBeVisible()

    await test.step('open confirm from the popup', async () => {
      await dialog.getByTestId('editor-actions').click()
      await page.getByTestId('editor-delete').click()
    })
    const confirm = page.getByRole('dialog').filter({ hasText: 'Delete page' })
    await expect(confirm).toBeVisible()
    await test.step('cancel keeps both', async () => {
      await confirm.getByRole('button', { name: 'Cancel' }).click()
      await expect(confirm).toHaveCount(0)
      await expect(dialog).toBeVisible()
    })

    await test.step('confirm deletes and closes the popup', async () => {
      await dialog.getByTestId('editor-actions').click()
      await page.getByTestId('editor-delete').click()
      await confirm.getByRole('button', { name: 'Delete', exact: true }).click()
      await expect(dialog).toBeHidden({ timeout: 20_000 })
      await expect(treeRow(page, id)).toHaveCount(0)
    })
  })

  test('fullscreen inside the popup, and Escape closes the popup', async ({ page, request }) => {
    const id = await seedPage(
      request,
      uniqueTitle('QuickFullscreen'),
      'html',
      JSON.stringify({ version: 3, html: '<p>hi</p>', jsEnabled: false })
    )
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    const workspace = dialog.getByTestId('html-editor-workspace')
    await expect(workspace).toBeVisible({ timeout: 20_000 })

    // Keyboard path: the IDE buttons may sit in the overflow inside a modal,
    // but F11 is the documented shortcut and works from the focused editor.
    await dialog.getByTestId('html-view-toggle').click()
    await dialog.getByTestId('code-editor-html').click()
    await page.keyboard.press('F11')
    await expect(workspace).toHaveAttribute('data-fullscreen', 'true')

    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
  })

  test('Escape in the find box closes find, not the popup', async ({ page, request }) => {
    const id = await seedPage(
      request,
      uniqueTitle('QuickFind'),
      'html',
      JSON.stringify({ version: 3, html: '<p>hi</p>', jsEnabled: false })
    )
    await page.goto('/')
    await rightClickTreeRow(page, id)
    await page.getByTestId('tree-context-menu').getByText('Quick edit').click()

    const dialog = quickEditDialog(page)
    await expect(dialog.getByTestId('html-editor-workspace')).toBeVisible({ timeout: 20_000 })
    await dialog.getByTestId('html-view-toggle').click()
    await dialog.getByTestId('code-editor-html').click()
    await page.keyboard.press('Control+f')
    await expect(page.getByTestId('find-dialog')).toBeVisible()

    await page.getByTestId('find-query').press('Escape')
    await expect(page.getByTestId('find-dialog')).toHaveCount(0)
    await expect(dialog).toBeVisible()

    // Replace mode: Escape from the replace field closes find only too.
    await dialog.getByTestId('code-editor-html').click()
    await page.keyboard.press('Control+h')
    await expect(page.getByTestId('find-dialog')).toBeVisible()
    await page.getByTestId('find-replace').press('Escape')
    await expect(page.getByTestId('find-dialog')).toHaveCount(0)
    await expect(dialog).toBeVisible()
  })
})
