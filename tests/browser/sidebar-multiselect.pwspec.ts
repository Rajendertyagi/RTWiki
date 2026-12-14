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
  await parentRow.locator('i.wb-expander').click()
  await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
  for (const id of fixture.childIds) {
    await waitForRow(page, id)
  }
}

async function clickRow(page: Page, id: string, modifiers: string[] = []): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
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
  await page.getByTestId('page-tree').focus()
}

async function expectTabSelected(page: Page, title: string): Promise<void> {
  await expect(page.getByRole('tab', { name: title })).toHaveAttribute('aria-selected', 'true', {
    timeout: 15_000
  })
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

    await expect(page.getByTestId('page-tree')).toHaveAttribute('aria-multiselectable', 'true')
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
    expect(text, 'wb-no-select must prevent text selection on Shift+click').toBe('')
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

    await focusTree(page)
    await page.keyboard.press('Space')
    await expectSelected(page, b, false)
    await expect(rowById(page, a)).toHaveAttribute('data-active', 'true')

    await page.keyboard.press('Space')
    await expectSelected(page, b, true)
    await expectSelectedCount(page, 1)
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
    await parentRow.locator('i.wb-expander').click()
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

    // Rename the active page (A) through the tree's own F2 editor (F2 edits
    // the active node): the commit patches page state, which reloads the
    // tree (tree.load recreates nodes unselected). B and C must stay selected.
    const newTitle = `${fx.prefix}-A-renamed`
    await focusTree(page)
    await page.keyboard.press('F2')
    const editor = page.locator('input.wb-input-edit')
    await expect(editor).toBeVisible({ timeout: 10_000 })
    await editor.fill(newTitle)
    await page.keyboard.press('Enter')

    await expect(rowById(page, a)).toContainText(newTitle, { timeout: 15_000 })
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
})
