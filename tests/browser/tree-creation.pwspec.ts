import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'
import { waitForRow } from './utils/row-visibility.js'

/** Narrows a value the test assumes is present, failing with a diagnostic if it is not. */
function must<T>(value: T | null | undefined, what: string): T {
  if (value === null || value === undefined) {
    throw new Error(`${what} is missing - the test premise did not hold`)
  }
  return value
}
/**
 * Tree creation menus (Trilium-pattern): right-click on empty tree space
 * offers root creation; right-click on a row offers child creation plus the
 * lifecycle actions. Menus open at the pointer, close on Escape/outside
 * click, and are reachable with the keyboard ContextMenu key / Shift+F10.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: 'rich' | 'html' = 'rich'
): Promise<{ id: string }> {
  const res = await request.post('/api/pages', {
    data: { title, pageType, content: '' }
  })
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  return body.page
}

async function listPages(
  request: APIRequestContext
): Promise<Array<{ id: string; title: string; parentId: string | null; pageType: string }>> {
  const res = await request.get('/api/pages')
  return ((await res.json()) as { pages: Array<never> }).pages as never
}

async function openTree(page: Page): Promise<void> {
  await page.goto('/')
  await page.getByTestId('page-tree').waitFor()
}

/** The rendered tree row for a page id (rows are virtualised; see waitForRow). */
function rowById(page: Page, pageId: string) {
  return page.locator(`[role="treeitem"][data-page-id="${pageId}"]`)
}

test.beforeAll(async ({ request }) => {
  await purgeUntitledPages(request)
})

test.afterEach(async ({ request }) => {
  // Creation tests intentionally make 'Untitled' pages; remove them so the
  // shared server never starves other suites' getByLabel('Title') lookups.
  await purgeUntitledPages(request)
})

async function openTreeSurface(page: Page): Promise<void> {
  await page.goto('/')
  await page
    .locator('[data-testid="page-tree"], [data-testid="tree-empty-surface"]')
    .first()
    .waitFor()
}

test.describe('Sidebar creation menus', () => {
  test('empty-space right-click creates a root Rich Note', async ({ page, request }) => {
    await openTreeSurface(page)
    const surface = page
      .locator('[data-testid="page-tree"], [data-testid="tree-empty-surface"]')
      .first()
    // Dispatch on the container itself: works both on an empty sidebar surface
    // and on a populated tree where rows fill the viewport.
    await surface.evaluate((el) => {
      const rect = el.getBoundingClientRect()
      el.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: rect.left + rect.width / 2,
          clientY: Math.min(rect.top + rect.height, window.innerHeight) - 6
        })
      )
    })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    // The creation actions live under a type submenu. On the root's own menu
    // "Insert child note" is the live one: the root is not a page, so it routes
    // through onCreateRoot and creates a top-level page.
    await page.getByRole('menuitem', { name: 'Insert child note' }).hover()
    await page.getByRole('menuitem', { name: 'New child Rich Note' }).click()

    await expect(page.getByRole('tab', { name: /Untitled/i })).toHaveAttribute(
      'aria-selected',
      'true'
    )
    const pages = await listPages(request)
    const created = pages.find((p) => p.title.startsWith('Untitled') && p.parentId === null)
    expect(created?.pageType).toBe('rich')
  })

  test('empty-space right-click creates a root HTML Page', async ({ page, request }) => {
    await openTreeSurface(page)
    const surface = page
      .locator('[data-testid="page-tree"], [data-testid="tree-empty-surface"]')
      .first()
    await surface.evaluate((el) => {
      const rect = el.getBoundingClientRect()
      el.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: rect.left + rect.width / 2,
          clientY: Math.min(rect.top + rect.height, window.innerHeight) - 6
        })
      )
    })
    await page.getByRole('menuitem', { name: 'Insert child note' }).hover()
    await page.getByRole('menuitem', { name: 'New child HTML Page' }).click()

    const pages = await listPages(request)
    const created = pages.find((p) => p.title.startsWith('Untitled') && p.pageType === 'html')
    expect(created).toBeDefined()
  })

  test('row right-click creates a child Rich Note that appears immediately', async ({
    page,
    request
  }) => {
    const parentTitle = uniqueTitle('CtxParent')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = page.locator('[role="treeitem"]').filter({ hasText: parentTitle })
    await row.click({ button: 'right' })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await page.getByRole('menuitem', { name: 'Insert child note' }).hover()
    await page.getByRole('menuitem', { name: 'New child Rich Note' }).click()

    const pages = await listPages(request)
    const child = pages.find((p) => p.parentId === parent.id)
    expect(child?.pageType).toBe('rich')

    // Appears immediately: the parent auto-expanded, so the child row shows.
    const childRow = page
      .locator('[role="treeitem"][data-page-id]')
      .filter({ hasText: /^Untitled/ })
      .first()
    await expect(childRow).toBeVisible()
  })

  test('row right-click offers New child HTML Page', async ({ page, request }) => {
    const parentTitle = uniqueTitle('CtxHtmlParent')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = page.locator('[role="treeitem"]').filter({ hasText: parentTitle })
    await row.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Insert child note' }).hover()
    await page.getByRole('menuitem', { name: 'New child HTML Page' }).click()

    // Creation is async relative to the menu click: poll until it lands.
    let childId: string | undefined
    await expect
      .poll(
        async () => {
          const res = await request.get('/api/pages')
          const list = (await res.json()) as {
            pages: Array<{ id: string; parentId: string | null }>
          }
          childId = list.pages.find((p) => p.parentId === parent.id)?.id
          return childId ?? null
        },
        { timeout: 10_000 }
      )
      .not.toBeNull()
    const childIdString: string = childId ?? ''
    expect(childIdString, 'child page should have been created').not.toBe('')
    const detail = await request.get(`/api/pages/${childIdString}`)
    const body = (await detail.json()) as { page?: { pageType?: string }; pageType?: string }
    const pageType = 'page' in body ? body.page?.pageType : body.pageType
    expect(pageType).toBe('html')
  })

  test('Escape closes the context menu without acting', async ({ page, request }) => {
    const before = (await listPages(request)).length
    await openTree(page)
    const tree = page.getByTestId('page-tree')
    await tree.evaluate((el) => {
      const rect = el.getBoundingClientRect()
      el.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: rect.left + rect.width / 2,
          clientY: Math.min(rect.top + rect.height, window.innerHeight) - 6
        })
      )
    })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(page.getByTestId('tree-context-menu')).toBeHidden()
    expect((await listPages(request)).length).toBe(before)
  })

  test('outside click closes the context menu without acting', async ({ page, request }) => {
    const before = (await listPages(request)).length
    await openTree(page)
    const tree = page.getByTestId('page-tree')
    await tree.evaluate((el) => {
      const rect = el.getBoundingClientRect()
      el.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: rect.left + rect.width / 2,
          clientY: Math.min(rect.top + rect.height, window.innerHeight) - 6
        })
      )
    })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    // A neutral outside target, clicked by absolute coordinates in the main
    // workspace region. The previous `h4, [data-testid="page-tree"]` matched the
    // dashboard heading first, which is not a reliable click target, and the
    // test timed out rather than failing on the behaviour it was written to
    // check. The menu is portalled over the sidebar, so a point in the middle of
    // the content area is unambiguously outside it and cannot hit a page row.
    const main = await page.locator('main').boundingBox()
    expect(main, 'the main workspace region must be present').not.toBeNull()
    await page.mouse.click(
      must(main, 'main column box').x + must(main, 'main column box').width / 2,
      must(main, 'main column box').y + must(main, 'main column box').height / 2
    )
    await expect(page.getByTestId('tree-context-menu')).toBeHidden()
    expect((await listPages(request)).length).toBe(before)
  })

  test('the keyboard ContextMenu key opens the row menu', async ({ page, request }) => {
    const parentTitle = uniqueTitle('KbdMenu')
    await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    const parentId = (await listPages(request)).find((p) => p.title.startsWith(parentTitle))?.id
    if (!parentId) throw new Error('parent page not found')
    await waitForRow(page, parentId)

    const row = page.locator('[role="treeitem"]').filter({ hasText: parentTitle })
    await row.click()
    await page.keyboard.press('ContextMenu')
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await expect(page.getByRole('menuitem', { name: 'Insert child note' })).toBeVisible()
  })

  test('Shift+F10 opens the row menu', async ({ page, request }) => {
    const parentTitle = uniqueTitle('ShiftF10')
    await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    const parentId = (await listPages(request)).find((p) => p.title.startsWith(parentTitle))?.id
    if (!parentId) throw new Error('parent page not found')
    await waitForRow(page, parentId)

    const row = page.locator('[role="treeitem"]').filter({ hasText: parentTitle })
    await row.click()
    await page.keyboard.press('Shift+F10')
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
  })

  test('right-clicking an HTML page row opens the page menu', async ({ page, request }) => {
    const parentTitle = uniqueTitle('HtmlMenu')
    await seedPage(request, parentTitle, 'html')
    await openTree(page)
    const parentPage = (await listPages(request)).find((p) => p.title.startsWith(parentTitle))
    if (!parentPage) throw new Error('parent page not found')
    await waitForRow(page, parentPage.id)

    const row = page.locator('[role="treeitem"]').filter({ hasText: parentTitle })
    await row.click({ button: 'right' })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await expect(page.locator('[role="treeitem"][data-subfile-id]')).toHaveCount(0)
  })

  test('hovering a row shows both the + and ... actions', async ({ page, request }) => {
    const parentTitle = uniqueTitle('HoverActions')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = rowById(page, parent.id)
    const create = row.locator('[data-testid="tree-row-create"]')
    const action = row.locator('[data-testid="tree-row-action"]')
    // Before hover (and without row focus) both actions are hidden.
    await expect(create, 'create action hidden before hover').toBeHidden()
    await expect(action, 'row action hidden before hover').toBeHidden()
    await row.hover()
    await expect(create).toBeVisible()
    await expect(action).toBeVisible()
    // Neither button adds a tab stop inside the virtualized row.
    await expect(create).toHaveAttribute('tabindex', '-1')
    await expect(action).toHaveAttribute('tabindex', '-1')
    await expect(create).toHaveAttribute('aria-label', `Create child under ${parentTitle}`)
    // `+` precedes `...` in the row so `...` stays the far-right trigger.
    const order = await row.evaluate((el) => {
      const createEl = el.querySelector('[data-testid="tree-row-create"]')
      const actionEl = el.querySelector('[data-testid="tree-row-action"]')
      if (!createEl || !actionEl) return 'missing'
      return createEl.compareDocumentPosition(actionEl) & Node.DOCUMENT_POSITION_FOLLOWING
        ? 'create-first'
        : 'other'
    })
    expect(order).toBe('create-first')
  })

  test('row + creates a child under the row without opening the parent', async ({
    page,
    request
  }) => {
    const parentTitle = uniqueTitle('PlusParent')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = rowById(page, parent.id)
    await row.hover()
    await row.locator('[data-testid="tree-row-create"]').click({ force: true })

    // Child created under the parent (creation is async: poll the API).
    let childId: string | undefined
    await expect
      .poll(
        async () => {
          const pages = await listPages(request)
          childId = pages.find((p) => p.parentId === parent.id)?.id
          return childId ?? null
        },
        { timeout: 10_000 }
      )
      .not.toBeNull()
    const createdId = must(childId, 'created child id')

    // The child appears under the (auto-expanded) parent...
    await waitForRow(page, createdId)
    await expect(rowById(page, createdId)).toBeVisible()
    // ...and the parent row itself was not opened: no tab, not active.
    await expect(page.getByRole('tab', { name: parentTitle })).toHaveCount(0)
    await expect(row).toHaveAttribute('data-active', 'false')
    // The created child itself opens in a tab and becomes active.
    await expect(page.getByRole('tab', { name: /Untitled/i })).toHaveAttribute(
      'aria-selected',
      'true',
      { timeout: 15_000 }
    )
    await expect(rowById(page, createdId)).toHaveAttribute('data-active', 'true')
  })

  test('row ... still opens the context menu without opening the page', async ({
    page,
    request
  }) => {
    const parentTitle = uniqueTitle('DotsParent')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = rowById(page, parent.id)
    await row.hover()
    await row.locator('[data-testid="tree-row-action"]').click({ force: true })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await expect(page.getByRole('tab', { name: parentTitle })).toHaveCount(0)
    await page.keyboard.press('Escape')
  })

  test('a normal row click still opens the page', async ({ page, request }) => {
    const parentTitle = uniqueTitle('ClickOpen')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = rowById(page, parent.id)
    await row.click()
    await expect(page.getByRole('tab', { name: parentTitle })).toHaveAttribute(
      'aria-selected',
      'true'
    )
    await expect(row).toHaveAttribute('data-active', 'true')
  })

  test('double-clicking + creates only one child', async ({ page, request }) => {
    const parentTitle = uniqueTitle('DblParent')
    const parent = await seedPage(request, parentTitle, 'rich')
    await openTree(page)
    await waitForRow(page, parent.id)

    const row = rowById(page, parent.id)
    await row.hover()
    await row.locator('[data-testid="tree-row-create"]').dblclick({ force: true })

    // The first click creates; poll until it lands, then outwait the
    // double-click guard window and confirm no second child appeared.
    await expect
      .poll(
        async () => {
          const pages = await listPages(request)
          return pages.filter((p) => p.parentId === parent.id).length
        },
        { timeout: 10_000 }
      )
      .toBe(1)
    await page.waitForTimeout(1000)
    const pages = await listPages(request)
    expect(pages.filter((p) => p.parentId === parent.id)).toHaveLength(1)
    // The double-click must not toggle the parent shut: the first click
    // expanded it to show the new child, and it stays expanded with the child
    // visible.
    await expect(row).toHaveAttribute('aria-expanded', 'true')
    const onlyChild = pages.find((p) => p.parentId === parent.id)
    expect(onlyChild, 'the single created child').toBeDefined()
    await expect(rowById(page, must(onlyChild, 'created child').id)).toBeVisible()
  })
})
