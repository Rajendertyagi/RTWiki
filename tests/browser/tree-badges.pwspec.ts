import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Collapsed-parent count badges (Phase 6 of the tree upgrade).
 *
 * A collapsed parent shows how many selected descendants it hides; while a
 * native filter is active it instead shows how many descendants match the
 * filter. Selection wins when both apply. Expanded parents never show a
 * badge. The badge is host-rendered after the title (never inside the
 * hidden icon slot), so row geometry must stay at the fixed 32px height.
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

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

async function clickRow(page: Page, id: string, modifiers: string[] = []): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await row.click(modifiers.length > 0 ? { modifiers: modifiers as never } : undefined)
}

async function expectSelectedCount(page: Page, count: number): Promise<void> {
  await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', String(count))
}

async function focusTree(page: Page): Promise<void> {
  await page.getByTestId('page-tree').focus()
}

async function treeScrollTop(page: Page): Promise<number> {
  return page.getByTestId('page-tree').evaluate((el) => {
    const wb = el.querySelector('.wunderbaum') as HTMLElement | null
    return (wb ?? el).scrollTop
  })
}

async function fillSearch(page: Page, value: string): Promise<void> {
  await page.getByLabel('Search pages', { exact: true }).fill(value)
}

test.describe('Tree collapsed-parent badges', () => {
  test('selection badge counts selected descendants on a collapsed parent only', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('TBSel')
    const parent = await seedPage(request, `${prefix}-P`)
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    const c = await seedPage(request, `${prefix}-C`, parent.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)
    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    for (const id of [a.id, b.id, c.id]) {
      await waitForRow(page, id)
    }

    const selectionBadge = parentRow.getByTestId('tree-selection-badge')
    await expect(selectionBadge, 'no badge before anything is selected').toHaveCount(0)

    await clickRow(page, a.id, ['Control'])
    await clickRow(page, b.id, ['Control'])
    await expectSelectedCount(page, 2)
    await expect(selectionBadge, 'expanded parent shows no badge').toHaveCount(0)

    // Toggling C on and off exercises the badge refresh path (per-ancestor
    // data updates) with the row already in view: scroll and the focus ring
    // must survive it.
    const cRow = rowById(page, c.id)
    await cRow.scrollIntoViewIfNeeded()
    await expect(cRow).toBeVisible()
    const scrollBefore = await treeScrollTop(page)
    await cRow.click({ modifiers: ['Control'] })
    await expectSelectedCount(page, 3)
    await expect(cRow, 'focus ring stays on C after the badge refresh').toHaveClass(/wb-focus/)
    await expect.poll(async () => await treeScrollTop(page)).toBe(scrollBefore)
    await cRow.click({ modifiers: ['Control'] })
    await expectSelectedCount(page, 2)
    await expect(cRow).toHaveClass(/wb-focus/)
    await expect.poll(async () => await treeScrollTop(page)).toBe(scrollBefore)

    // Collapse: the badge appears with the selected-descendant count.
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await expect(selectionBadge).toBeVisible()
    await expect(selectionBadge).toHaveText('2')
    await expect(selectionBadge).toHaveAttribute('aria-hidden', 'true')
    await expect(selectionBadge).toHaveAttribute('title', '2 selected inside')
    expect(await parentRow.getAttribute('aria-label')).toContain('2 selected inside')
    // Geometry: the badge must not change the fixed row height.
    const box = await parentRow.boundingBox()
    expect(box?.height, 'row height stays 32px with a badge').toBe(32)

    // Expand: badge gone. Collapse again: badge back.
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    await expect(selectionBadge).toHaveCount(0)
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await expect(selectionBadge).toHaveText('2')

    // Clear the selection: badge gone even though still collapsed.
    await focusTree(page)
    await page.keyboard.press('Escape')
    await expectSelectedCount(page, 0)
    await expect(selectionBadge).toHaveCount(0)
  })

  test('filter badge counts matching descendants on a collapsed parent', async ({
    page,
    request
  }) => {
    test.setTimeout(120_000)
    const prefix = uniqueTitle('TBFilter')
    const parent = await seedPage(request, `${prefix} Parent`)
    const m1 = await seedPage(request, `${prefix} MatchOne`, parent.id)
    const m2 = await seedPage(request, `${prefix} MatchTwo`, parent.id)
    const other = await seedPage(request, `${prefix} Other`, parent.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)
    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, m1.id), 'child hidden under collapsed parent').toHaveCount(0)

    await fillSearch(page, `${prefix} Match`)

    // Ancestors auto-expand for matches, so no badge while expanded.
    await expect(rowById(page, m1.id)).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, m2.id)).toBeVisible()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, other.id), 'non-matching child is hidden').toHaveCount(0)
    await expect(parentRow.getByTestId('tree-filter-badge')).toHaveCount(0)

    // Collapse the (submatch) parent while the filter is active: its
    // expander stays visible, and the badge shows the match count.
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    const filterBadge = parentRow.getByTestId('tree-filter-badge')
    await expect(filterBadge).toBeVisible()
    await expect(filterBadge).toHaveText('2')
    await expect(filterBadge).toHaveAttribute('aria-hidden', 'true')
    await expect(filterBadge).toHaveAttribute('title', '2 matching descendants')
    expect(await parentRow.getAttribute('aria-label')).toContain('2 matching descendants')
    const box = await parentRow.boundingBox()
    expect(box?.height, 'row height stays 32px with a filter badge').toBe(32)

    // Expand again: badge gone, matches visible.
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    await expect(filterBadge).toHaveCount(0)
    await expect(rowById(page, m1.id)).toBeVisible()

    // Clearing the filter removes every badge.
    await fillSearch(page, '')
    await expect(page.getByTestId('tree-filter-badge')).toHaveCount(0)
    await expect(page.getByTestId('tree-selection-badge')).toHaveCount(0)
  })

  test('selection badge wins over the filter count when both apply', async ({ page, request }) => {
    test.setTimeout(120_000)
    const prefix = uniqueTitle('TBPrec')
    const parent = await seedPage(request, `${prefix} Parent`)
    const m1 = await seedPage(request, `${prefix} MatchOne`, parent.id)
    // Only seeded (never clicked): they make the filter count 3.
    await seedPage(request, `${prefix} MatchTwo`, parent.id)
    await seedPage(request, `${prefix} MatchThree`, parent.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)
    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()

    await fillSearch(page, `${prefix} Match`)
    await expect(rowById(page, m1.id)).toBeVisible({ timeout: 15_000 })
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')

    // Select exactly one of the three matches while the filter is active.
    const m1Row = rowById(page, m1.id)
    await m1Row.scrollIntoViewIfNeeded()
    await m1Row.click({ modifiers: ['Control'] })
    await expectSelectedCount(page, 1)

    // Collapse: selection count (1) wins over the filter count (3).
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    const selectionBadge = parentRow.getByTestId('tree-selection-badge')
    await expect(selectionBadge).toBeVisible()
    await expect(selectionBadge).toHaveText('1')
    await expect(parentRow.getByTestId('tree-filter-badge')).toHaveCount(0)

    // Clearing the selection reveals the filter count underneath.
    await focusTree(page)
    await page.keyboard.press('Escape')
    await expectSelectedCount(page, 0)
    const filterBadge = parentRow.getByTestId('tree-filter-badge')
    await expect(filterBadge).toBeVisible()
    await expect(filterBadge).toHaveText('3')
    await expect(selectionBadge).toHaveCount(0)

    // Clearing the filter removes the badge entirely.
    await fillSearch(page, '')
    await expect(page.getByTestId('tree-filter-badge')).toHaveCount(0)
    await expect(page.getByTestId('tree-selection-badge')).toHaveCount(0)
  })
})
