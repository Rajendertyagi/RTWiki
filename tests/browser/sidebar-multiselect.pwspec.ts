import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Sidebar multi-select foundation (Phase 1 of the tree upgrade).
 *
 * The host Set is authoritative; these tests observe only DOM truth:
 * per-row `aria-selected` / `data-active`, the container's
 * `aria-multiselectable` and `data-selected-count` mirror, navigation
 * (data-active stays on the open page), and native text selection.
 * Each test seeds its own parent + four children so the rows under test
 * are contiguous in display order regardless of other pages.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedPage(
  request: APIRequestContext,
  title: string,
  parentId?: string
): Promise<{ id: string }> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'rich', content: '', ...(parentId ? { parentId } : {}) }
  })
  expect(res.status(), `seed ${title}`).toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  return body.page
}

interface Fixture {
  parentId: string
  childIds: string[] // [A, B, C, D] in display order
  prefix: string
}

async function seedFixture(request: APIRequestContext): Promise<Fixture> {
  const prefix = uniqueTitle('MSF')
  const parent = await seedPage(request, `${prefix}-P`)
  const childIds: string[] = []
  for (const suffix of ['A', 'B', 'C', 'D']) {
    const child = await seedPage(request, `${prefix}-${suffix}`, parent.id)
    childIds.push(child.id)
  }
  return { parentId: parent.id, childIds, prefix }
}

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

async function openTree(page: Page, fixture: Fixture): Promise<void> {
  await page.goto('/')
  await page.getByTestId('page-tree').waitFor()
  await waitForRow(page, fixture.parentId)
  const parentRow = rowById(page, fixture.parentId)
  await parentRow.scrollIntoViewIfNeeded()
  await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
  await parentRow.getByTestId('tree-expander').click()
  await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
  for (const id of fixture.childIds) {
    await waitForRow(page, id)
  }
}

async function clickRow(page: Page, id: string, modifiers: string[] = []): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await row.evaluate((el) => el.scrollIntoView({ block: 'center' }))
  await row.click(modifiers.length > 0 ? { modifiers: modifiers as never } : undefined)
}

async function expectSelected(page: Page, id: string, selected: boolean): Promise<void> {
  await expect(rowById(page, id), `row ${id} aria-selected should be ${selected}`).toHaveAttribute(
    'aria-selected',
    String(selected)
  )
}

async function expectSelectedCount(page: Page, count: number): Promise<void> {
  await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', String(count))
}

/**
 * Waits until the opened page's tab is selected (editor mounted). A plain
 * click navigates and the editor mounts asynchronously; without this settle
 * wait the editor can steal DOM focus between a Ctrl+click and a following
 * keyboard press, sending Space/Escape/F2 to the editor instead of the tree.
 */
/**
 * Puts DOM focus on the tree container before a keyboard press. The editor
 * mounts asynchronously after a plain click and can steal focus after the
 * tab settles; a real user's mousedown on the row lands focus in the tree,
 * and this mirrors that deterministically for keyboard assertions.
 */
async function focusTree(page: Page): Promise<void> {
  const tree = page.getByTestId('page-tree')
  await tree.focus()
  await expect(tree).toBeFocused()
}

/**
 * Scrolls a row to the vertical centre of the tree viewport.
 *
 * A plain `scrollIntoViewIfNeeded` hangs when the row is virtualized out of
 * the DOM (a focus scroll after Ctrl+click can leave the neighbouring row
 * unrendered), and `waitForRow`'s 3000px downward steps overshoot a row
 * that sits just above the current window. So: centre it if rendered;
 * otherwise walk the viewport in small steps away from the current scroll
 * position until the virtualizer materialises it, then centre it. Centring
 * also keeps the row clear of the selection bar overlaying the bottom.
 */
async function centreRow(page: Page, id: string): Promise<void> {
  const row = rowById(page, id)
  if ((await row.count()) === 0) {
    const tree = page.getByTestId('page-tree')
    const start = await tree.evaluate((el) => {
      const scroller = el.querySelector('.rtwiki-scroll') as HTMLElement | null
      return (scroller ?? el).scrollTop
    })
    let found = false
    for (let k = 1; k <= 24 && !found; k++) {
      for (const offset of [k * 240, -k * 240]) {
        await tree.evaluate(
          (el, top) => {
            const scroller = el.querySelector('.rtwiki-scroll') as HTMLElement | null
            ;(scroller ?? el).scrollTop = top
          },
          Math.max(0, start + offset)
        )
        await page.waitForTimeout(120)
        found = (await row.count()) > 0
        if (found) break
      }
    }
    expect(found, `row ${id} should materialise while scrolling the tree`).toBe(true)
  }
  await row.evaluate((el) => el.scrollIntoView({ block: 'center' }))
}

async function expectTabSelected(page: Page, title: string): Promise<void> {
  await expect(page.getByRole('tab', { name: title })).toHaveAttribute('aria-selected', 'true', {
    timeout: 15_000
  })
  await expect(page.locator('main .ProseMirror').first()).toBeVisible({ timeout: 15_000 })
}

test.describe('Sidebar multi-select', () => {
  test('plain click opens the page and clears the selection', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b, c, d] = fx.childIds as [string, string, string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')

    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await expectSelected(page, b, true)
    await expectSelected(page, c, true)
    await expectSelectedCount(page, 2)

    await clickRow(page, d)
    await expect(rowById(page, d), 'plain click opens D').toHaveAttribute('data-active', 'true')
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'false')
    await expectSelected(page, b, false)
    await expectSelected(page, c, false)
    await expectSelected(page, d, false)
    await expectSelectedCount(page, 0)
  })

  test('Ctrl+click selects two rows without navigating', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')

    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])

    await expectSelected(page, b, true)
    await expectSelected(page, c, true)
    await expectSelected(page, a, false)
    // No navigation: A is still the open (active) page, B/C are not active.
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')
    await expect(rowById(page, b)).toHaveAttribute('data-active', 'false')
    await expect(rowById(page, c)).toHaveAttribute('data-active', 'false')
    await expectSelectedCount(page, 2)
  })

  test('tree exposes aria-multiselectable and per-row aria-selected', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await expect(page.getByTestId('page-tree').locator('[role="tree"]')).toHaveAttribute(
      'aria-multiselectable',
      'true'
    )
    await expect(page.getByTestId('page-tree')).not.toHaveAttribute('aria-multiselectable')
    // Unselected rows carry an explicit aria-selected="false", not a missing
    // attribute (the library removes it with checkbox:false; the host sets it).
    await expectSelected(page, a, false)
    await expectSelected(page, b, false)

    await clickRow(page, b, ['Control'])
    await expectSelected(page, b, true)
    await expectSelected(page, a, false)
  })

  test('Shift+click replaces with the visible range; Ctrl+Shift adds', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c, d] = fx.childIds as [string, string, string, string]
    await openTree(page, fx)

    // Anchor at B via Ctrl+click, then Ctrl+Shift+click D adds C and D.
    await clickRow(page, b, ['Control'])
    await expectSelected(page, b, true)
    await clickRow(page, d, ['Control', 'Shift'])
    await expectSelected(page, b, true)
    await expectSelected(page, c, true)
    await expectSelected(page, d, true)
    await expectSelected(page, a, false)
    await expectSelectedCount(page, 3)

    // Plain Shift+click replaces with the range from the anchor (B) to A.
    await clickRow(page, a, ['Shift'])
    await expectSelected(page, a, true)
    await expectSelected(page, b, true)
    await expectSelected(page, c, false)
    await expectSelected(page, d, false)
    await expectSelectedCount(page, 2)
  })

  test('Shift+click leaves no native text selection', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, , c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await clickRow(page, c, ['Shift'])
    await expectSelected(page, a, true)
    await expectSelected(page, c, true)

    const text = await page.evaluate(() => window.getSelection()?.toString() ?? '')
    expect(text, 'tree rows must prevent native text selection on Shift+click').toBe('')
  })

  test('Escape clears the selection but keeps the open page', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await expectSelectedCount(page, 2)

    await focusTree(page)
    await page.keyboard.press('Escape')
    await expectSelected(page, b, false)
    await expectSelected(page, c, false)
    await expectSelectedCount(page, 0)
    await expect(rowById(page, a), 'Escape must not close the open page').toHaveAttribute(
      'data-active',
      'true'
    )
  })

  test('Space toggles the focused node selection', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    // Ctrl+click focuses B (and selects it) without navigating away from A.
    await clickRow(page, b, ['Control'])
    await expectSelected(page, b, true)

    // Regression (Space focus retention): the editor's 1.2s focus-grace effect
    // in rich-editor.tsx protects `[role="tree"]`, so its 100ms ticks must not
    // steal DOM focus to the editor between the two Space presses below.
    // Determinism here: after EACH Space, await the observable count and assert
    // B keeps `data-focused="true"` across both presses without re-focusing.
    await focusTree(page)
    await page.keyboard.press('Space')
    await expectSelected(page, b, false)
    await expectSelectedCount(page, 0)
    await expect(rowById(page, b), 'B keeps focus after first Space').toHaveAttribute(
      'data-focused',
      'true'
    )
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')

    await page.keyboard.press('Space')
    await expectSelected(page, b, true)
    await expectSelectedCount(page, 1)
    await expect(rowById(page, b), 'B keeps focus after second Space').toHaveAttribute(
      'data-focused',
      'true'
    )
  })

  test('Space after plain click toggles the opened page, not the Ctrl+clicked row', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    // Ctrl+click B: focus and selection land on B without navigating.
    await clickRow(page, b, ['Control'])
    await expectSelected(page, b, true)

    // Plain-click A: opens A and clears the selection; the focus ring must
    // move to A with it (regression: it stayed on B, so Space toggled B).
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')
    await expectSelected(page, b, false)
    await expectSelectedCount(page, 0)

    await focusTree(page)
    await page.keyboard.press('Space')
    await expectSelected(page, a, true)
    await expectSelected(page, b, false)
    await expectSelectedCount(page, 1)
  })

  test('Ctrl+A selects visible rows only', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, fx.parentId)
    const parentRow = rowById(page, fx.parentId)
    await parentRow.scrollIntoViewIfNeeded()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')

    // Focus the tree on the (collapsed) parent, then Ctrl+A.
    await clickRow(page, fx.parentId)
    await expectTabSelected(page, `${fx.prefix}-P`)
    await focusTree(page)
    await page.keyboard.press('Control+a')
    await expectSelected(page, fx.parentId, true)

    // Expanding afterwards reveals the children were NOT selected.
    await parentRow.getByTestId('tree-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    await waitForRow(page, a)
    await expectSelected(page, a, false)
    await expectSelected(page, b, false)
  })

  test('selection survives a tree reload (rename)', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await expectSelectedCount(page, 2)

    // Rename the focused page (C) through the tree's own F2 editor: the commit
    // patches page state without losing selection on B and C or active state on A.
    const newTitle = `${fx.prefix}-C-renamed`
    await focusTree(page)
    await page.keyboard.press('F2')
    const editor = page.getByTestId('tree-rename-input')
    await expect(editor).toBeVisible({ timeout: 10_000 })
    await editor.fill(newTitle)
    await page.keyboard.press('Enter')

    await expect(rowById(page, c)).toContainText(newTitle, { timeout: 15_000 })
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')
    await expectSelected(page, b, true)
    await expectSelected(page, c, true)
    await expectSelectedCount(page, 2)
  })

  test('selection clears when the filter changes', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    await clickRow(page, a)
    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await expectSelectedCount(page, 2)

    await page.getByPlaceholder('Search pages...').fill(fx.prefix)
    await expectSelected(page, b, false)
    await expectSelected(page, c, false)
    await expectSelectedCount(page, 0)
  })

  /**
   * Asserts the counted bulk confirmation (title, subpage wording, button)
   * is showing, then clicks its confirm button.
   */
  async function expectBulkDialog(page: Page): Promise<void> {
    await expect(page.getByText('Move 2 pages to Trash?', { exact: true })).toBeVisible({
      timeout: 15_000
    })
    // Selected subpages are trashed too; unselected subpages move up.
    await expect(page.getByText(/Selected subpages are moved to Trash too/)).toBeVisible()
    await expect(page.getByText(/unselected subpages move up to the parent level/)).toBeVisible()
    await expect(page.getByRole('button', { name: 'Move 2 to Trash' })).toBeVisible()
  }

  /** Counted bulk confirmation for an arbitrary count (keyboard Delete). */
  async function expectBulkDialogFor(page: Page, count: number): Promise<void> {
    await expect(page.getByText(`Move ${count} pages to Trash?`, { exact: true })).toBeVisible({
      timeout: 15_000
    })
    await expect(page.getByText(/Selected subpages are moved to Trash too/)).toBeVisible()
    await expect(page.getByText(/unselected subpages move up to the parent level/)).toBeVisible()
    await expect(page.getByRole('button', { name: `Move ${count} to Trash` })).toBeVisible()
  }

  test('selection bar Trash moves both pages to Trash; one restores', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expectSelectedCount(page, 2)

    await expect(page.getByTestId('selection-bar')).toBeVisible({ timeout: 15_000 })
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')
    await page.getByTestId('selection-trash').click()

    await expectBulkDialog(page)
    await page.getByRole('button', { name: 'Move 2 to Trash' }).click()

    // Both rows leave the tree and the selection bar clears with them.
    await expect(rowById(page, a)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, b)).toHaveCount(0, { timeout: 15_000 })
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)

    // Rail Trash shows both pages; restoring one leaves the other behind.
    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    await expect(page.getByText(`${fx.prefix}-A`)).toBeVisible({ timeout: 15_000 })
    await expect(page.getByText(`${fx.prefix}-B`)).toBeVisible()
    await page
      .locator('tr', { hasText: `${fx.prefix}-A` })
      .getByLabel('Restore')
      .click()
    // Scoped to <main> (the Trash view): the restored page legitimately
    // reappears as a tree row in the sidebar, so an unscoped text count
    // would still find its title there.
    await expect(
      page.locator('main').getByText(`${fx.prefix}-A`),
      'restored page leaves Trash'
    ).toHaveCount(0, { timeout: 15_000 })
    await expect(
      page.locator('main').getByText(`${fx.prefix}-B`),
      'the other page stays in Trash'
    ).toBeVisible()
  })

  test('Trash bulk restore returns both selected pages to the tree', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expectSelectedCount(page, 2)
    await page.getByTestId('selection-trash').click()
    await expectBulkDialog(page)
    await page.getByRole('button', { name: 'Move 2 to Trash' }).click()
    await expect(rowById(page, a)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, b)).toHaveCount(0)

    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    await expect(page.locator('main').getByText(`${fx.prefix}-A`)).toBeVisible({
      timeout: 15_000
    })
    await expect(page.locator('main').getByText(`${fx.prefix}-B`)).toBeVisible()

    // Tick both rows; the counted action enables with the count.
    const restoreSelected = page.getByTestId('trash-restore-selected')
    await expect(restoreSelected).toBeDisabled()
    await page
      .locator('main')
      .getByRole('checkbox', { name: `Select ${fx.prefix}-A` })
      .check()
    await page
      .locator('main')
      .getByRole('checkbox', { name: `Select ${fx.prefix}-B` })
      .check()
    await expect(restoreSelected).toBeEnabled()
    await expect(restoreSelected).toHaveText('Restore 2 selected')
    await restoreSelected.click()

    // Counted confirmation, mirroring the bulk-Trash dialog.
    await expect(page.getByText('Restore 2 pages?', { exact: true })).toBeVisible({
      timeout: 15_000
    })
    await page.getByRole('button', { name: 'Restore 2', exact: true }).click()

    // Both leave Trash (scoped to <main>: the restored pages legitimately
    // reappear as tree rows in the sidebar).
    await expect(page.locator('main').getByText(`${fx.prefix}-A`), 'A leaves Trash').toHaveCount(
      0,
      { timeout: 15_000 }
    )
    await expect(page.locator('main').getByText(`${fx.prefix}-B`), 'B leaves Trash').toHaveCount(0)

    // Both return to the tree under their parent (re-expand if the reload
    // collapsed it), and both are living again server-side.
    const parentRow = rowById(page, fx.parentId)
    if ((await parentRow.getAttribute('aria-expanded')) === 'false') {
      await parentRow.getByTestId('tree-expander').click()
    }
    await waitForRow(page, a)
    await waitForRow(page, b)
    for (const id of [a, b]) {
      const res = await request.get(`/api/pages/${id}`)
      expect(res.status(), `restored page ${id} must be living`).toBe(200)
    }
  })

  test('Trash select-all checks every row, unchecking one makes it indeterminate, and the counted bulk restore works', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expectSelectedCount(page, 2)
    await page.getByTestId('selection-trash').click()
    await expectBulkDialog(page)
    await page.getByRole('button', { name: 'Move 2 to Trash' }).click()
    await expect(rowById(page, a)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, b)).toHaveCount(0)

    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    await expect(page.locator('main').getByText(`${fx.prefix}-A`)).toBeVisible({
      timeout: 15_000
    })
    await expect(page.locator('main').getByText(`${fx.prefix}-B`)).toBeVisible()

    // The trash list is shared across this file's tests (earlier tests leave
    // pages trashed), so select-all is asserted against the live row count
    // rather than assuming exactly these two pages are present.
    const trashRows = page.locator('main table tbody tr')
    const total = await trashRows.count()
    expect(
      total,
      'select-all test needs at least the two seeded trashed pages'
    ).toBeGreaterThanOrEqual(2)

    const restoreSelected = page.getByTestId('trash-restore-selected')
    await expect(restoreSelected).toBeDisabled()
    const selectAll = page.locator('main').getByRole('checkbox', { name: 'Select all pages' })
    const rowCheckbox = (title: string) =>
      page.locator('main').getByRole('checkbox', { name: `Select ${title}` })
    const isIndeterminate = async (): Promise<boolean> =>
      selectAll.evaluate((el) => (el as HTMLInputElement).indeterminate)

    await expect(selectAll).not.toBeChecked()
    await expect.poll(isIndeterminate).toBe(false)

    // Header select-all checks every row; the counted button names the total.
    await selectAll.check()
    await expect(selectAll).toBeChecked()
    await expect.poll(isIndeterminate).toBe(false)
    await expect(rowCheckbox(`${fx.prefix}-A`)).toBeChecked()
    await expect(rowCheckbox(`${fx.prefix}-B`)).toBeChecked()
    await expect(restoreSelected).toBeEnabled()
    await expect(restoreSelected).toHaveText(`Restore ${total} selected`)

    // Unchecking one row makes the header indeterminate (not checked) and
    // drops the counted label by one.
    await rowCheckbox(`${fx.prefix}-A`).uncheck()
    await expect(rowCheckbox(`${fx.prefix}-A`)).not.toBeChecked()
    await expect(rowCheckbox(`${fx.prefix}-B`)).toBeChecked()
    await expect(selectAll).not.toBeChecked()
    await expect.poll(isIndeterminate).toBe(true)
    await expect(restoreSelected).toHaveText(`Restore ${total - 1} selected`)

    // Re-checking the row restores the fully-checked header state.
    await rowCheckbox(`${fx.prefix}-A`).check()
    await expect(selectAll).toBeChecked()
    await expect.poll(isIndeterminate).toBe(false)
    await expect(restoreSelected).toHaveText(`Restore ${total} selected`)

    // The counted bulk restore works for the whole selection.
    await restoreSelected.click()
    await expect(page.getByText(`Restore ${total} pages?`, { exact: true })).toBeVisible({
      timeout: 15_000
    })
    await page.getByRole('button', { name: `Restore ${total}`, exact: true }).click()

    await expect(page.locator('main').getByText(`${fx.prefix}-A`), 'A leaves Trash').toHaveCount(
      0,
      { timeout: 15_000 }
    )
    await expect(page.locator('main').getByText(`${fx.prefix}-B`), 'B leaves Trash').toHaveCount(0)
    for (const id of [a, b]) {
      const res = await request.get(`/api/pages/${id}`)
      expect(res.status(), `restored page ${id} must be living`).toBe(200)
    }
  })

  test('chunked bulk Trash partial failure reconciles: committed chunk leaves the tree, survivors stay selected', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c, d] = fx.childIds as [string, string, string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await clickRow(page, d, ['Control'])
    await expectSelectedCount(page, 4)

    // Simulate the two-chunk client flow without seeding 501 pages (the
    // client chunks at MAX_BATCH_DELETE_PAGES=500, and driving 501 rows
    // through the virtualized tree is impractical): intercept the one
    // client request, split it, commit the first half against the real
    // server, then fail the request the way a failed second chunk would.
    // The client cannot tell this apart from chunk 1 committed + chunk 2
    // failed, which is exactly the reconciliation path under test
    // (controller failure refresh + selection pruning to the survivors).
    let firstChunkStatus = 0
    let intercepted = 0
    await page.route('**/api/pages/batch-delete', async (route) => {
      const req = route.request()
      if (req.method() !== 'POST') {
        await route.continue()
        return
      }
      intercepted += 1
      const body = JSON.parse(req.postData() ?? '') as { ids: string[] }
      const firstChunk = body.ids.slice(0, 2)
      const real = await route.fetch({ postData: JSON.stringify({ ids: firstChunk }) })
      firstChunkStatus = real.status()
      await route.fulfill({
        status: 500,
        contentType: 'application/json',
        body: JSON.stringify({ error: 'Simulated second chunk failure' })
      })
    })

    await page.getByTestId('selection-trash').click()
    await expectBulkDialogFor(page, 4)
    await page.getByRole('button', { name: 'Move 4 to Trash' }).click()

    // The error is reported (asserted first: the banner auto-clears).
    await expect(page.getByText('Simulated second chunk failure')).toBeVisible({
      timeout: 15_000
    })
    expect(intercepted).toBe(1)
    expect(firstChunkStatus).toBe(200)

    // The committed first chunk's rows disappear after reconciliation...
    await expect(rowById(page, a)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, b)).toHaveCount(0)
    // ...and the selection reflects reality: survivors stay selected.
    await expectSelected(page, c, true)
    await expectSelected(page, d, true)
    await expectSelectedCount(page, 2)
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')

    // Server truth agrees with the reconciled tree.
    for (const id of [a, b]) {
      const res = await request.get(`/api/pages/${id}`)
      expect(res.status(), `committed chunk page ${id} must be trashed`).toBe(404)
    }
    for (const id of [c, d]) {
      const res = await request.get(`/api/pages/${id}`)
      expect(res.status(), `survivor ${id} must still be living`).toBe(200)
    }
  })

  test('trashing the open page closes its tab and activates the neighbour', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    // Open A, B, C as tabs, then re-activate A so it is the open page with
    // B (right neighbour) and C behind it.
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b)
    await expectTabSelected(page, `${fx.prefix}-B`)
    await clickRow(page, c)
    await expectTabSelected(page, `${fx.prefix}-C`)
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)

    // Select the open page A and B without navigating away from A.
    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expectSelectedCount(page, 2)
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')

    await page.getByTestId('selection-trash').click()
    await expectBulkDialog(page)
    await page.getByRole('button', { name: 'Move 2 to Trash' }).click()

    // A's tab closes; B's tab closes too (also trashed); C is the neighbour
    // that becomes active — not the dashboard, not a trashed page.
    await expect(page.getByRole('tab', { name: `${fx.prefix}-A` })).toHaveCount(0, {
      timeout: 15_000
    })
    await expect(page.getByRole('tab', { name: `${fx.prefix}-B` })).toHaveCount(0)
    await expectTabSelected(page, `${fx.prefix}-C`)
  })

  test('Shift-range Trash trashes the parent and its selected children (3 pages, tabs close)', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c, d] = fx.childIds as [string, string, string, string]
    await openTree(page, fx)

    // Open the parent, A and B as tabs, then re-activate the parent so it
    // is the anchor and the open page.
    await clickRow(page, fx.parentId)
    await expectTabSelected(page, `${fx.prefix}-P`)
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b)
    await expectTabSelected(page, `${fx.prefix}-B`)
    await clickRow(page, fx.parentId)
    await expectTabSelected(page, `${fx.prefix}-P`)

    // Shift+click B selects the visible range parent + A + B.
    await clickRow(page, b, ['Shift'])
    await expectSelected(page, fx.parentId, true)
    await expectSelected(page, a, true)
    await expectSelected(page, b, true)
    await expectSelectedCount(page, 3)

    await page.getByTestId('selection-trash').click()
    await expectBulkDialogFor(page, 3)
    await page.getByRole('button', { name: 'Move 3 to Trash' }).click()

    // All three selected pages are really trashed (rows and tabs gone) —
    // the selected children are NOT promoted to living pages at the root.
    await expect(rowById(page, fx.parentId)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, a)).toHaveCount(0)
    await expect(rowById(page, b)).toHaveCount(0)
    await expect(page.getByRole('tab', { name: `${fx.prefix}-P` })).toHaveCount(0, {
      timeout: 15_000
    })
    await expect(page.getByRole('tab', { name: `${fx.prefix}-A` })).toHaveCount(0)
    await expect(page.getByRole('tab', { name: `${fx.prefix}-B` })).toHaveCount(0)
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)

    // The unselected children C and D survive, promoted to the root.
    await waitForRow(page, c)
    await waitForRow(page, d)
    await expect(rowById(page, c)).toHaveCount(1)
    await expect(rowById(page, d)).toHaveCount(1)

    // Server truth: trashed pages 404; survivors fetchable at the root.
    for (const id of [fx.parentId, a, b]) {
      const res = await request.get(`/api/pages/${id}`)
      expect(res.status(), `trashed page ${id} must 404`).toBe(404)
    }
    for (const id of [c, d]) {
      const res = await request.get(`/api/pages/${id}`)
      expect(res.status(), `promoted survivor ${id} must fetch`).toBe(200)
      const body = (await res.json()) as { page: { parentId: string | null } }
      expect(body.page.parentId).toBeNull()
    }
  })

  test('selection bar Clear empties the selection and hides the bar', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expect(page.getByTestId('selection-bar')).toBeVisible({ timeout: 15_000 })
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')

    await page.getByTestId('selection-clear').click()
    await expectSelected(page, a, false)
    await expectSelected(page, b, false)
    await expectSelectedCount(page, 0)
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)
  })

  // Two tests rather than one: choosing Delete from the menu restores focus
  // to the tree top (existing single-delete behaviour), which un-renders the
  // virtualized rows — a second right-click in the same test would wait on a
  // row that is no longer in the DOM. Each half re-seeds and re-opens.
  test('context menu Delete on a selected row targets the whole selection', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expectSelectedCount(page, 2)

    await centreRow(page, b)
    await rowById(page, b).click({ button: 'right' })
    // Multi-selection menu: Delete carries the count, and the
    // single-page-only items are disabled instead of silently acting on
    // B alone while Delete targets both pages.
    await expect(page.getByRole('menuitem', { name: 'Delete 2 pages' })).toBeVisible()
    await expect(page.getByRole('menuitem', { name: 'Rename' })).toBeDisabled()
    await expect(page.getByRole('menuitem', { name: 'Duplicate' })).toBeDisabled()
    await page.getByRole('menuitem', { name: 'Delete 2 pages' }).click()
    await expectBulkDialog(page)
    await page.getByRole('button', { name: 'Cancel' }).click()
    await expect(page.getByText('Move 2 pages to Trash?', { exact: true })).toHaveCount(0)
  })

  test('context menu Delete on an unselected row targets only that row', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await expectSelectedCount(page, 2)

    await centreRow(page, c)
    // Dispatched rather than a physical right-click: C was never focused, and
    // in the accumulated full-file state Playwright's hit-target/stability
    // checks on the virtualized row never settle (measured: the click hangs
    // to the test timeout). The host listens for a bubbling native
    // `contextmenu` on the tree container, which is exactly what this sends;
    // the selected-row test above keeps the physical mouse path.
    await rowById(page, c).evaluate((el) => {
      const rect = el.getBoundingClientRect()
      el.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: rect.left + 10,
          clientY: rect.top + 10
        })
      )
    })
    await page.getByRole('menuitem', { name: 'Delete' }).click()
    // Single-page confirmation copy naming only C; selection unchanged.
    await expect(page.getByText('Delete page', { exact: true })).toBeVisible({ timeout: 15_000 })
    // Scoped to the dialog: the tree row carries the same title text.
    await expect(page.getByRole('dialog').getByText(`${fx.prefix}-C`)).toBeVisible()
    await page.getByRole('button', { name: 'Cancel' }).click()

    // Selection unchanged. Asserted via the container mirror, not the rows:
    // the menu's focus restore scrolls the virtualized tree to the top, so
    // rows A/B are unrendered at this point (see the note above).
    await expectSelectedCount(page, 2)
  })

  // Keyboard Delete (tree focused) must target the host selection, mirroring
  // the selection-bar Trash handler — never the merely-open active page.
  // Regression: Delete used to call onDelete(activePageId) unconditionally,
  // so with B/C selected it trashed the open (unselected) A instead.
  test('keyboard Delete trashes the selection, never the unselected open page', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c] = fx.childIds as [string, string, string]
    await openTree(page, fx)

    // Open A, then Ctrl-select B and C without navigating away from A.
    // A itself is NOT selected (plain click cleared the selection), so a
    // correct Delete names 2 pages and leaves A open.
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await expectSelected(page, a, false)
    await expectSelectedCount(page, 2)

    await focusTree(page)
    await page.keyboard.press('Delete')
    await expectBulkDialogFor(page, 2)
    await page.getByRole('button', { name: 'Move 2 to Trash' }).click()

    await expect(rowById(page, b)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, c)).toHaveCount(0)
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)
    // The unselected open page survives, still active with its tab selected.
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')
    await expectTabSelected(page, `${fx.prefix}-A`)
  })

  test('keyboard Delete with the open page selected names 3 pages and falls back to the next tab', async ({
    page,
    request
  }) => {
    const fx = await seedFixture(request)
    const [a, b, c, d] = fx.childIds as [string, string, string, string]
    await openTree(page, fx)

    // Open A, B, C and D as tabs, then re-activate A.
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b)
    await expectTabSelected(page, `${fx.prefix}-B`)
    await clickRow(page, c)
    await expectTabSelected(page, `${fx.prefix}-C`)
    await clickRow(page, d)
    await expectTabSelected(page, `${fx.prefix}-D`)
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)

    // Ctrl-select A (the open page), B and C: three selected pages.
    await clickRow(page, a, ['Control'])
    await clickRow(page, b, ['Control'])
    await clickRow(page, c, ['Control'])
    await expectSelectedCount(page, 3)
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')

    await focusTree(page)
    await page.keyboard.press('Delete')
    await expectBulkDialogFor(page, 3)
    await page.getByRole('button', { name: 'Move 3 to Trash' }).click()

    // A/B/C are trashed (rows and tabs gone); D is the tab that falls back
    // to active — not the dashboard, not a trashed page.
    await expect(rowById(page, a)).toHaveCount(0, { timeout: 15_000 })
    await expect(rowById(page, b)).toHaveCount(0)
    await expect(rowById(page, c)).toHaveCount(0)
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)
    await expect(page.getByRole('tab', { name: `${fx.prefix}-A` })).toHaveCount(0, {
      timeout: 15_000
    })
    await expect(page.getByRole('tab', { name: `${fx.prefix}-B` })).toHaveCount(0)
    await expect(page.getByRole('tab', { name: `${fx.prefix}-C` })).toHaveCount(0)
    await expectTabSelected(page, `${fx.prefix}-D`)
  })

  test('keyboard Delete with no selection deletes the active page', async ({ page, request }) => {
    const fx = await seedFixture(request)
    const [a, b] = fx.childIds as [string, string]
    await openTree(page, fx)

    // Open A and B as tabs, re-activate A, and leave the selection empty.
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await clickRow(page, b)
    await expectTabSelected(page, `${fx.prefix}-B`)
    await clickRow(page, a)
    await expectTabSelected(page, `${fx.prefix}-A`)
    await expectSelectedCount(page, 0)

    await focusTree(page)
    await page.keyboard.press('Delete')
    // Single-page confirmation naming only A.
    await expect(page.getByText('Delete page', { exact: true })).toBeVisible({ timeout: 15_000 })
    await expect(page.getByRole('dialog').getByText(`${fx.prefix}-A`)).toBeVisible()
    await page.getByRole('button', { name: 'Delete' }).click()

    await expect(rowById(page, a)).toHaveCount(0, { timeout: 15_000 })
    await expect(page.getByRole('tab', { name: `${fx.prefix}-A` })).toHaveCount(0, {
      timeout: 15_000
    })
    // Tab fallback: B (the neighbour) becomes the active tab.
    await expectTabSelected(page, `${fx.prefix}-B`)
  })
})
