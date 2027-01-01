import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Sidebar native in-place filtering (Phase 5): typing in the search box
 * filters the React Arborist tree via `searchTerm` — no reload, ancestors
 * auto-expand, matches are highlighted with <mark>, clearing restores the
 * pre-filter expansion and scroll, the selection is cleared on filter, and
 * a reload (rename) while filtered re-applies the filter instead of
 * blanking the tree (B2).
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

async function treeScrollTop(page: Page): Promise<number> {
  return page.getByTestId('page-tree').evaluate((el) => {
    const scroller = el.querySelector('.rtwiki-scroll') as HTMLElement | null
    return (scroller ?? el).scrollTop
  })
}

async function fillSearch(page: Page, value: string): Promise<void> {
  await page.getByLabel('Search pages', { exact: true }).fill(value)
}

test.describe('Sidebar native filter', () => {
  test('typing filters in place, auto-expands ancestors and highlights matches', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('SF')
    const parent = await seedPage(request, `${prefix} Parent`)
    const child = await seedPage(request, `${prefix} ChildTarget`, parent.id)
    const other = await seedPage(request, `${prefix} Other`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)
    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, child.id), 'child hidden under collapsed parent').toHaveCount(0)
    await waitForRow(page, other.id)
    await rowById(page, other.id).scrollIntoViewIfNeeded()
    await expect(rowById(page, other.id)).toBeVisible()

    await fillSearch(page, 'ChildTarget')

    // Ancestors auto-expanded, match visible, non-match hidden — in place.
    await expect(rowById(page, child.id)).toBeVisible({ timeout: 15_000 })
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, other.id), 'non-matching row is hidden').toHaveCount(0)
    // The match is highlighted with <mark>; the ancestor (submatch) is not.
    const mark = rowById(page, child.id).locator('mark')
    await expect(mark).toBeVisible()
    await expect(mark).toHaveText('ChildTarget')
    await expect(parentRow.locator('mark')).toHaveCount(0)
  })

  test('clearing restores the previous expansion and scroll', async ({ page, request }) => {
    test.setTimeout(120_000)
    const prefix = uniqueTitle('SFScroll')
    const parent = await seedPage(request, `${prefix} Parent`)
    const childIds: string[] = []
    for (let i = 0; i < 40; i += 1) {
      const child = await seedPage(request, `${prefix} ScrollMatch ${i}`, parent.id)
      childIds.push(child.id)
    }

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)
    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await parentRow.getByTestId('tree-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')

    // Scroll down into the expanded children so scrollBefore is guaranteed > 0
    // regardless of how many root pages precede `parent` in the throwaway DB.
    await waitForRow(page, childIds[30] as string)
    await rowById(page, childIds[30] as string).scrollIntoViewIfNeeded()
    const scrollBefore = await treeScrollTop(page)
    expect(scrollBefore).toBeGreaterThan(0)

    await fillSearch(page, `${prefix} ScrollMatch`)
    await waitForRow(page, childIds[0] as string)
    await expect(rowById(page, childIds[0] as string)).toBeVisible({ timeout: 15_000 })

    await fillSearch(page, '')
    await expect(page.getByLabel('Search pages', { exact: true })).toHaveValue('')
    // Scroll returns to the pre-filter position (entry snapshot restored
    // on clear), not the clamped position the filtered list forced.
    await expect.poll(async () => await treeScrollTop(page), { timeout: 15_000 }).toBe(scrollBefore)

    await waitForRow(page, parent.id)
    await expect(
      rowById(page, parent.id),
      'pre-filter expansion (parent open) is restored'
    ).toHaveAttribute('aria-expanded', 'true')
  })

  test('selection is cleared when filtering', async ({ page, request }) => {
    const prefix = uniqueTitle('SFSel')
    const parent = await seedPage(request, `${prefix} Parent`)
    const a = await seedPage(request, `${prefix} A`, parent.id)
    const b = await seedPage(request, `${prefix} B`, parent.id)
    const c = await seedPage(request, `${prefix} C`, parent.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)
    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()
    await parentRow.getByTestId('tree-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')

    for (const id of [a.id, b.id]) {
      const row = rowById(page, id)
      await row.scrollIntoViewIfNeeded()
      await row.click({ modifiers: ['Control'] })
    }
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')

    await fillSearch(page, prefix)
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '0')
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)
    await expect(rowById(page, a.id)).toHaveAttribute('aria-selected', 'false')
    await expect(rowById(page, b.id)).toHaveAttribute('aria-selected', 'false')
    // Rows still visible under the filter (all titles carry the prefix).
    await expect(rowById(page, c.id)).toBeVisible()
  })

  test('a reload while filtered (rename) does not blank the tree', async ({ page, request }) => {
    const prefix = uniqueTitle('SFReload')
    const parent = await seedPage(request, `${prefix} Parent`)
    const child = await seedPage(request, `${prefix} ReloadChild`, parent.id)
    const other = await seedPage(request, `${prefix} Other`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)

    await fillSearch(page, 'ReloadChild')
    const childRow = rowById(page, child.id)
    await expect(childRow).toBeVisible({ timeout: 15_000 })
    await expect(childRow.locator('mark')).toHaveText('ReloadChild')

    // Open the child, then rename it through the tree F2 editor. The rename
    // patches page state, which reloads the tree (tree.load) — under an
    // active hide filter that must re-apply the filter, not blank (B2).
    await childRow.click()
    await expect(page.getByRole('tab', { name: `${prefix} ReloadChild` })).toHaveAttribute(
      'aria-selected',
      'true',
      { timeout: 15_000 }
    )
    await page.getByTestId('page-tree').focus()
    await page.keyboard.press('F2')
    const editor = page.getByTestId('tree-rename-input')
    await expect(editor).toBeVisible({ timeout: 10_000 })
    const newTitle = `${prefix} ReloadChildRenamed`
    await editor.fill(newTitle)
    await page.keyboard.press('Enter')

    await expect(rowById(page, child.id)).toContainText(newTitle, { timeout: 15_000 })
    await expect(rowById(page, child.id).locator('mark')).toHaveText('ReloadChild')
    await expect(rowById(page, parent.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, other.id), 'filter still applied after reload').toHaveCount(0)
  })

  test('a filter with no matches shows the no-results state', async ({ page, request }) => {
    await seedPage(request, uniqueTitle('SFEmpty Fixture'))
    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()

    await fillSearch(page, 'zzzz-no-such-page-zzzz')
    await expect(page.getByText(/no pages match your search/i).first()).toBeVisible({
      timeout: 15_000
    })
  })
})
