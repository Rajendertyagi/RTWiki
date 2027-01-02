import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Keyboard hierarchy + internal cut/paste (plan Phase 13):
 * Ctrl+ArrowRight indents under the previous sibling, Ctrl+ArrowLeft
 * outdents after the current parent, Ctrl+X/Ctrl+V move the selection
 * through the internal clipboard (never the OS clipboard), and the
 * context menu mirrors the keys. Parent/position truth is asserted
 * through the API (server positions); DOM assertions cover the cut
 * marker, selection clearing and the active page being kept.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

/**
 * Every page this spec seeds, soft-deleted in `afterEach`. The browser
 * suite shares one throwaway database per run (workers: 1), so leaving
 * ~35 pages behind pushes later specs' seeded rows below the tree
 * viewport fold, where the virtualizer never renders them — measured:
 * tree-sorting's order polls then time out on an empty row set when
 * this spec runs before it in the same invocation.
 */
const seededIds: string[] = []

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
  seededIds.push(body.page.id)
  return body.page
}

interface PageSnapshot {
  id: string
  parentId: string | null
  position: number
}

async function getPage(request: APIRequestContext, id: string): Promise<PageSnapshot> {
  const res = await request.get(`/api/pages/${id}`)
  expect(res.status(), `get page ${id}`).toBe(200)
  const body = (await res.json()) as { page: PageSnapshot }
  return body.page
}

async function expectParent(
  request: APIRequestContext,
  id: string,
  expectedParentId: string | null
): Promise<void> {
  await expect
    .poll(async () => (await getPage(request, id)).parentId, { timeout: 15_000 })
    .toBe(expectedParentId)
}

/** Relative order of `ids` among their shared parent's children, by server position. */
async function expectSiblingOrder(
  request: APIRequestContext,
  parentId: string,
  ids: string[],
  expected: string[]
): Promise<void> {
  await expect
    .poll(
      async () => {
        const snapshots = await Promise.all(ids.map((id) => getPage(request, id)))
        return snapshots
          .filter((p) => p.parentId === parentId)
          .sort((a, b) => a.position - b.position)
          .map((p) => p.id)
      },
      { timeout: 15_000 }
    )
    .toEqual(expected)
}

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

async function expandRow(page: Page, id: string): Promise<void> {
  await waitForRow(page, id)
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  if ((await row.getAttribute('aria-expanded')) === 'true') return
  await row.getByTestId('tree-expander').click()
  await expect(row).toHaveAttribute('aria-expanded', 'true')
}

async function clickRow(page: Page, id: string, modifiers: string[] = []): Promise<void> {
  await waitForRow(page, id)
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await row.click(modifiers.length > 0 ? { modifiers: modifiers as never } : undefined)
}

/**
 * Puts DOM focus on the tree container before a keyboard press. A plain
 * click mounts the editor asynchronously, which can steal focus between
 * the click and the keypress; focusing the tree first (the same pattern
 * as sidebar-multiselect) makes the keyboard assertions deterministic.
 */
async function focusTree(page: Page): Promise<void> {
  await page.getByTestId('page-tree').focus()
}

async function expectTabSelected(page: Page, title: string): Promise<void> {
  await expect(page.getByRole('tab', { name: title })).toHaveAttribute('aria-selected', 'true', {
    timeout: 15_000
  })
}

async function expectSelectedCount(page: Page, count: number): Promise<void> {
  await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', String(count))
}

/** Opens the tree context menu via a dispatched native `contextmenu` event. */
async function openContextMenu(page: Page, id: string): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await row.evaluate((el) => {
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
  await expect(page.getByTestId('tree-context-menu')).toBeVisible({ timeout: 10_000 })
}

/** Sets the global sort through the header settings popover. */
async function setGlobalSort(page: Page, label: string): Promise<void> {
  await page.getByTestId('tree-settings').click()
  await page.getByTestId('tree-sort-select').click()
  await page.getByRole('option', { name: label }).click()
  await page.keyboard.press('Escape')
}

async function openTree(page: Page): Promise<void> {
  await page.goto('/')
  await page.getByTestId('page-tree').waitFor()
}

test.describe('Tree keyboard hierarchy and cut/paste', () => {
  test.afterEach(async ({ request }) => {
    // Children were seeded after their parents, so reverse order
    // deletes leaves first; soft-delete reparents anything left.
    for (const id of [...seededIds].reverse()) {
      await request.delete(`/api/pages/${id}`)
    }
    seededIds.length = 0
  })
  test('indent reparents under the previous sibling and keeps the active page', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP1')
    const parent = await seedPage(request, `${prefix}-P`)
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    const c = await seedPage(request, `${prefix}-C`, parent.id)

    await openTree(page)
    await expandRow(page, parent.id)

    await clickRow(page, b.id)
    await expectTabSelected(page, `${prefix}-B`)
    await focusTree(page)
    await page.keyboard.press('Control+ArrowRight')

    await expectParent(request, b.id, a.id)
    await expectSiblingOrder(request, parent.id, [a.id, b.id, c.id], [a.id, c.id])
    // The new parent expands so the indented page stays visible, and
    // the moved page is still the open (active) one.
    await expect(rowById(page, a.id)).toHaveAttribute('aria-expanded', 'true')
    await waitForRow(page, b.id)
    await expect(rowById(page, b.id)).toHaveAttribute('data-active', 'true')
  })

  test('outdent promotes after the current parent and keeps the active page', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP2')
    const gp = await seedPage(request, `${prefix}-GP`)
    const p = await seedPage(request, `${prefix}-P`, gp.id)
    const q = await seedPage(request, `${prefix}-Q`, gp.id)
    const a = await seedPage(request, `${prefix}-A`, p.id)
    const b = await seedPage(request, `${prefix}-B`, p.id)
    const c = await seedPage(request, `${prefix}-C`, p.id)

    await openTree(page)
    await expandRow(page, gp.id)
    await expandRow(page, p.id)

    await clickRow(page, b.id)
    await expectTabSelected(page, `${prefix}-B`)
    await focusTree(page)
    await page.keyboard.press('Control+ArrowLeft')

    await expectParent(request, b.id, gp.id)
    await expectSiblingOrder(request, gp.id, [p.id, b.id, q.id], [p.id, b.id, q.id])
    await expectSiblingOrder(request, p.id, [a.id, b.id, c.id], [a.id, c.id])
    await expect(rowById(page, b.id)).toHaveAttribute('data-active', 'true')
  })

  test('multi-outdent moves the whole selection top-down preserving order', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP3')
    const gp = await seedPage(request, `${prefix}-GP`)
    const p = await seedPage(request, `${prefix}-P`, gp.id)
    const q = await seedPage(request, `${prefix}-Q`, gp.id)
    const a = await seedPage(request, `${prefix}-A`, p.id)
    const b = await seedPage(request, `${prefix}-B`, p.id)
    const c = await seedPage(request, `${prefix}-C`, p.id)

    await openTree(page)
    await expandRow(page, gp.id)
    await expandRow(page, p.id)

    // Open P (active), then select A and B without navigating.
    await clickRow(page, p.id)
    await expectTabSelected(page, `${prefix}-P`)
    await clickRow(page, a.id, ['Control'])
    await clickRow(page, b.id, ['Control'])
    await expectSelectedCount(page, 2)

    await focusTree(page)
    await page.keyboard.press('Control+ArrowLeft')

    await expectParent(request, a.id, gp.id)
    await expectParent(request, b.id, gp.id)
    await expectSiblingOrder(request, gp.id, [p.id, a.id, b.id, q.id], [p.id, a.id, b.id, q.id])
    await expectSiblingOrder(request, p.id, [a.id, b.id, c.id], [c.id])
    // Selection cleared afterwards; the active page is kept.
    await expectSelectedCount(page, 0)
    await expect(rowById(page, p.id)).toHaveAttribute('data-active', 'true')
  })

  test('multi-indent moves the whole selection bottom-up', async ({ page, request }) => {
    const prefix = uniqueTitle('CP4')
    const parent = await seedPage(request, `${prefix}-P`)
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    const c = await seedPage(request, `${prefix}-C`, parent.id)
    const d = await seedPage(request, `${prefix}-D`, parent.id)

    await openTree(page)
    await expandRow(page, parent.id)

    await clickRow(page, a.id)
    await expectTabSelected(page, `${prefix}-A`)
    await clickRow(page, b.id, ['Control'])
    await clickRow(page, c.id, ['Control'])
    await expectSelectedCount(page, 2)

    await focusTree(page)
    await page.keyboard.press('Control+ArrowRight')

    // Bottom-up: C indents under B first, then B (carrying C) under A.
    await expectParent(request, c.id, b.id)
    await expectParent(request, b.id, a.id)
    await expectSiblingOrder(request, parent.id, [a.id, b.id, c.id, d.id], [a.id, d.id])
    await expectSelectedCount(page, 0)
    await expect(rowById(page, a.id)).toHaveAttribute('data-active', 'true')
  })

  test('indent with no previous sibling and outdent at the root are silent no-ops', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP5')
    const parent = await seedPage(request, `${prefix}-P`)
    const only = await seedPage(request, `${prefix}-Only`, parent.id)
    const rootSolo = await seedPage(request, `${prefix}-Root`)

    await openTree(page)
    await expandRow(page, parent.id)

    const onlyBefore = await getPage(request, only.id)
    await clickRow(page, only.id)
    await expectTabSelected(page, `${prefix}-Only`)
    await focusTree(page)
    await page.keyboard.press('Control+ArrowRight')
    await page.waitForTimeout(500)
    expect(await getPage(request, only.id)).toEqual(onlyBefore)

    const rootBefore = await getPage(request, rootSolo.id)
    await clickRow(page, rootSolo.id)
    await expectTabSelected(page, `${prefix}-Root`)
    await focusTree(page)
    await page.keyboard.press('Control+ArrowLeft')
    await page.waitForTimeout(500)
    expect(await getPage(request, rootSolo.id)).toEqual(rootBefore)
  })

  test('indent/outdent are refused while the branch sort is non-manual', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP6')
    const gp = await seedPage(request, `${prefix}-GP`)
    const p = await seedPage(request, `${prefix}-P`, gp.id)
    const a = await seedPage(request, `${prefix}-A`, p.id)
    const b = await seedPage(request, `${prefix}-B`, p.id)

    await openTree(page)
    await expandRow(page, gp.id)
    await expandRow(page, p.id)
    await setGlobalSort(page, 'Title (A to Z)')

    await clickRow(page, b.id)
    await expectTabSelected(page, `${prefix}-B`)
    await focusTree(page)
    await page.keyboard.press('Control+ArrowRight')
    await page.waitForTimeout(500)
    expect((await getPage(request, b.id)).parentId).toBe(p.id)

    await focusTree(page)
    await page.keyboard.press('Control+ArrowLeft')
    await page.waitForTimeout(500)
    expect((await getPage(request, b.id)).parentId).toBe(p.id)

    await setGlobalSort(page, 'Manual order')
    expect((await getPage(request, a.id)).parentId).toBe(p.id)
  })

  test('cut marks rows dimmed; Escape cancels the cut before clearing selection', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP7')
    const parent = await seedPage(request, `${prefix}-P`)
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    const c = await seedPage(request, `${prefix}-C`, parent.id)

    await openTree(page)
    await expandRow(page, parent.id)

    await clickRow(page, a.id)
    await expectTabSelected(page, `${prefix}-A`)
    await clickRow(page, b.id, ['Control'])
    await clickRow(page, c.id, ['Control'])
    await expectSelectedCount(page, 2)

    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, b.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, c.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, a.id)).not.toHaveAttribute('data-cut', 'true')

    // First Escape cancels only the cut: selection and active page stay.
    await focusTree(page)
    await page.keyboard.press('Escape')
    await expect(rowById(page, b.id)).not.toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, c.id)).not.toHaveAttribute('data-cut', 'true')
    await expectSelectedCount(page, 2)
    await expect(rowById(page, a.id)).toHaveAttribute('data-active', 'true')

    // Second Escape clears the selection.
    await focusTree(page)
    await page.keyboard.press('Escape')
    await expectSelectedCount(page, 0)
    await expect(rowById(page, b.id)).toHaveAttribute('aria-selected', 'false')
    await expect(rowById(page, a.id)).toHaveAttribute('data-active', 'true')
  })

  test('paste moves the cut page as the last child of the active page', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP8')
    const source = await seedPage(request, `${prefix}-S`)
    const mover = await seedPage(request, `${prefix}-Mover`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)
    const existing = await seedPage(request, `${prefix}-Existing`, dest.id)

    await openTree(page)
    await expandRow(page, source.id)
    await expandRow(page, dest.id)

    await clickRow(page, mover.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, mover.id)).toHaveAttribute('data-cut', 'true')

    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    await expectParent(request, mover.id, dest.id)
    await expectSiblingOrder(request, dest.id, [existing.id, mover.id], [existing.id, mover.id])
    await waitForRow(page, mover.id)
    await expect(rowById(page, mover.id)).not.toHaveAttribute('data-cut', 'true')
    await expectSelectedCount(page, 0)
    await expect(rowById(page, dest.id)).toHaveAttribute('data-active', 'true')
  })

  test('multi-cut/paste moves every cut page in order', async ({ page, request }) => {
    const prefix = uniqueTitle('CP9')
    const source = await seedPage(request, `${prefix}-S`)
    const a = await seedPage(request, `${prefix}-A`, source.id)
    const b = await seedPage(request, `${prefix}-B`, source.id)
    const c = await seedPage(request, `${prefix}-C`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)
    const existing = await seedPage(request, `${prefix}-Existing`, dest.id)

    await openTree(page)
    await expandRow(page, source.id)
    await expandRow(page, dest.id)

    await clickRow(page, a.id, ['Control'])
    await clickRow(page, b.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, a.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, b.id)).toHaveAttribute('data-cut', 'true')

    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    await expectParent(request, a.id, dest.id)
    await expectParent(request, b.id, dest.id)
    await expectSiblingOrder(request, dest.id, [existing.id, a.id, b.id], [existing.id, a.id, b.id])
    expect((await getPage(request, c.id)).parentId).toBe(source.id)
    await expectSelectedCount(page, 0)
    await expect(rowById(page, dest.id)).toHaveAttribute('data-active', 'true')
  })

  test('paste into itself or a descendant is refused; a new cut replaces the old', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP10')
    const p = await seedPage(request, `${prefix}-P`)
    const child = await seedPage(request, `${prefix}-Child`, p.id)
    const gc = await seedPage(request, `${prefix}-GC`, child.id)

    await openTree(page)
    await expandRow(page, p.id)
    await expandRow(page, child.id)

    // Cut P, then try to paste it into its own grandchild: refused.
    await clickRow(page, p.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, p.id)).toHaveAttribute('data-cut', 'true')

    await clickRow(page, gc.id)
    await expectTabSelected(page, `${prefix}-GC`)
    await focusTree(page)
    await page.keyboard.press('Control+v')
    await page.waitForTimeout(500)
    expect((await getPage(request, p.id)).parentId).toBeNull()
    expect((await getPage(request, child.id)).parentId).toBe(p.id)
    expect((await getPage(request, gc.id)).parentId).toBe(child.id)

    // A fresh Ctrl+X replaces the armed cut (P unmarks, Child marks).
    await clickRow(page, child.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, child.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, p.id)).not.toHaveAttribute('data-cut', 'true')

    // Pasting Child into itself is refused too.
    await clickRow(page, child.id)
    await expectTabSelected(page, `${prefix}-Child`)
    await focusTree(page)
    await page.keyboard.press('Control+v')
    await page.waitForTimeout(500)
    expect((await getPage(request, child.id)).parentId).toBe(p.id)
  })

  test('context menu Cut/Paste mirror the keyboard operations', async ({ page, request }) => {
    const prefix = uniqueTitle('CP11')
    const source = await seedPage(request, `${prefix}-S`)
    const mover = await seedPage(request, `${prefix}-Mover`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)

    await openTree(page)
    await expandRow(page, source.id)
    await waitForRow(page, dest.id)

    // Nothing cut yet: Paste is disabled.
    await openContextMenu(page, dest.id)
    await expect(page.getByRole('menuitem', { name: 'Paste' })).toBeDisabled()
    await page.keyboard.press('Escape')

    // Cut via the menu marks the row.
    await openContextMenu(page, mover.id)
    await page.getByRole('menuitem', { name: 'Cut' }).click()
    await expect(rowById(page, mover.id)).toHaveAttribute('data-cut', 'true')

    // Paste via the destination's menu moves it under that page.
    await openContextMenu(page, dest.id)
    await page.getByRole('menuitem', { name: 'Paste' }).click()
    await expectParent(request, mover.id, dest.id)
    await waitForRow(page, mover.id)
    await expect(rowById(page, mover.id)).not.toHaveAttribute('data-cut', 'true')
  })

  test('root context-menu Paste moves the cut page to the root', async ({ page, request }) => {
    const prefix = uniqueTitle('CP12')
    const source = await seedPage(request, `${prefix}-S`)
    const mover = await seedPage(request, `${prefix}-Mover`, source.id)

    await openTree(page)
    await expandRow(page, source.id)

    await clickRow(page, mover.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, mover.id)).toHaveAttribute('data-cut', 'true')

    // Open the ROOT (empty-space) menu by dispatching contextmenu on the
    // tree container, as tree-creation does for its root menu.
    await page.getByTestId('page-tree').evaluate((el) => {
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
    await expect(page.getByTestId('tree-context-menu')).toBeVisible({ timeout: 10_000 })
    // Root paste is implemented: enabled while the clipboard is armed.
    await expect(page.getByRole('menuitem', { name: 'Paste' })).toBeEnabled()
    await page.getByRole('menuitem', { name: 'Paste' }).click()

    await expectParent(request, mover.id, null)
    await waitForRow(page, mover.id)
    await expect(rowById(page, mover.id)).not.toHaveAttribute('data-cut', 'true')
  })

  test('changing the filter clears the cut clipboard', async ({ page, request }) => {
    const prefix = uniqueTitle('CP13')
    const source = await seedPage(request, `${prefix}-S`)
    const mover = await seedPage(request, `${prefix}-Mover`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)

    await openTree(page)
    await expandRow(page, source.id)

    await clickRow(page, mover.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, mover.id)).toHaveAttribute('data-cut', 'true')

    // Filter to the mover itself, so it stays visible while the filter
    // change disarms the cut (page-tree clears the clipboard on filter).
    await page.getByLabel('Search pages', { exact: true }).fill(`${prefix}-Mover`)
    await expect(rowById(page, mover.id)).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, mover.id)).not.toHaveAttribute('data-cut', 'true')

    // With the clipboard cleared, paste into Dest is a no-op: the mover
    // stays under its source parent.
    await page.getByLabel('Search pages', { exact: true }).fill('')
    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')
    await page.waitForTimeout(500)
    expect((await getPage(request, mover.id)).parentId).toBe(source.id)
    await expect(rowById(page, mover.id)).not.toHaveAttribute('data-cut', 'true')
  })

  test('multi-page paste sends exactly one batch-move carrying every pasted id', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP14')
    const source = await seedPage(request, `${prefix}-S`)
    const a = await seedPage(request, `${prefix}-A`, source.id)
    const b = await seedPage(request, `${prefix}-B`, source.id)
    const c = await seedPage(request, `${prefix}-C`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)
    const existing = await seedPage(request, `${prefix}-Existing`, dest.id)

    await openTree(page)
    await expandRow(page, source.id)
    await expandRow(page, dest.id)

    await clickRow(page, a.id, ['Control'])
    await clickRow(page, b.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, a.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, b.id)).toHaveAttribute('data-cut', 'true')

    // Regression guard: a multi-page paste must go through ONE atomic
    // POST /api/pages/batch-move carrying every pasted id. Sequential
    // single moves would send zero batch-move requests (or one per page
    // if chunked per page), so the count and payload assertions below
    // fail if paste ever regresses to sequential moves.
    const batchMoveBodies: Array<{
      moves: Array<{ id: string; newParentId: string | null }>
    }> = []
    await page.route('**/api/pages/batch-move', async (route) => {
      const req = route.request()
      if (req.method() !== 'POST') {
        await route.continue()
        return
      }
      batchMoveBodies.push(
        JSON.parse(req.postData() ?? '') as {
          moves: Array<{ id: string; newParentId: string | null }>
        }
      )
      await route.continue()
    })

    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    await expectParent(request, a.id, dest.id)
    await expectParent(request, b.id, dest.id)
    await expectSiblingOrder(request, dest.id, [existing.id, a.id, b.id], [existing.id, a.id, b.id])
    expect((await getPage(request, c.id)).parentId).toBe(source.id)

    expect(batchMoveBodies).toHaveLength(1)
    expect(batchMoveBodies[0]?.moves.map((move) => move.id)).toEqual([a.id, b.id])
    expect(batchMoveBodies[0]?.moves.every((move) => move.newParentId === dest.id)).toBe(true)
  })

  test('paste of a page trashed elsewhere is refused by the server, reported, and reconciled away', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP15')
    const source = await seedPage(request, `${prefix}-S`)
    const x = await seedPage(request, `${prefix}-X`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)
    const existing = await seedPage(request, `${prefix}-Existing`, dest.id)

    await openTree(page)
    await expandRow(page, source.id)
    await expandRow(page, dest.id)

    await clickRow(page, x.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, x.id)).toHaveAttribute('data-cut', 'true')

    // Trash X through the API, bypassing the UI: the tree's page list is
    // stale until the next refetch, so the clipboard still names X.
    const trashed = await request.delete(`/api/pages/${x.id}`)
    expect(trashed.status()).toBe(200)

    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    // Actual behaviour, pinned here: paste filters ids against the CURRENT
    // pages list, which is stale in this arrangement, so X is not skipped
    // locally — the move is attempted, the server refuses the trashed page
    // (404), and the controller reports the error and refetches. The
    // refetch reconciles X out of the tree and prunes it from the
    // clipboard. (A silent skip would need a fresh pages list at paste
    // time, which no UI path provides while the cut stays armed; surfacing
    // the refusal matches the never-silently-drop-content rule.)
    await expect(page.getByText('Page not found')).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, x.id)).toHaveCount(0, { timeout: 15_000 })
    expect((await getPage(request, existing.id)).parentId).toBe(dest.id)
    const xRes = await request.get(`/api/pages/${x.id}`)
    expect(xRes.status(), 'X stays trashed; paste must not resurrect it').toBe(404)

    // Clipboard pruned with X: a second paste is a no-op, dest unchanged.
    await focusTree(page)
    await page.keyboard.press('Control+v')
    await page.waitForTimeout(500)
    expect((await getPage(request, existing.id)).parentId).toBe(dest.id)
  })

  test('paste under a non-manual sort proceeds as an append (no sort guard on paste)', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP16')
    const source = await seedPage(request, `${prefix}-S`)
    const mover = await seedPage(request, `${prefix}-Mover`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)
    const existingB = await seedPage(request, `${prefix}-BExisting`, dest.id)
    const existingA = await seedPage(request, `${prefix}-AExisting`, dest.id)

    await openTree(page)
    await expandRow(page, source.id)
    await expandRow(page, dest.id)
    await setGlobalSort(page, 'Title (A to Z)')

    await clickRow(page, mover.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, mover.id)).toHaveAttribute('data-cut', 'true')

    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    // Documented-by-code behaviour: unlike indent/outdent (CP6) and drag,
    // pasteClipboard has NO effective-sort guard — it appends at the end
    // (MAX_SAFE_INTEGER, clamped server-side), which is meaningful under
    // any display sort. So the paste proceeds under Title (A to Z): the
    // mover becomes dest's last child by server position, the display
    // order stays title-sorted, and the sort is not switched for the user.
    await expectParent(request, mover.id, dest.id)
    await expectSiblingOrder(
      request,
      dest.id,
      [existingB.id, existingA.id, mover.id],
      [existingB.id, existingA.id, mover.id]
    )
    await expect(rowById(page, mover.id)).not.toHaveAttribute('data-cut', 'true')

    await setGlobalSort(page, 'Manual order')
  })

  test('failed multi-page paste keeps the cut armed and moves nothing; retry succeeds and clears', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP17')
    const source = await seedPage(request, `${prefix}-S`)
    const a = await seedPage(request, `${prefix}-A`, source.id)
    const b = await seedPage(request, `${prefix}-B`, source.id)
    const c = await seedPage(request, `${prefix}-C`, source.id)
    const dest = await seedPage(request, `${prefix}-D`)
    const existing = await seedPage(request, `${prefix}-Existing`, dest.id)

    await openTree(page)
    await expandRow(page, source.id)
    await expandRow(page, dest.id)

    await clickRow(page, a.id, ['Control'])
    await clickRow(page, b.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, a.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, b.id)).toHaveAttribute('data-cut', 'true')

    // Fail the first batch-move at the route; let the retry through.
    let failNext = true
    const batchMoveBodies: Array<{
      moves: Array<{ id: string; newParentId: string | null }>
    }> = []
    await page.route('**/api/pages/batch-move', async (route) => {
      const req = route.request()
      if (req.method() !== 'POST') {
        await route.continue()
        return
      }
      batchMoveBodies.push(
        JSON.parse(req.postData() ?? '') as {
          moves: Array<{ id: string; newParentId: string | null }>
        }
      )
      if (failNext) {
        failNext = false
        await route.fulfill({
          status: 500,
          contentType: 'application/json',
          body: JSON.stringify({ error: 'Simulated paste failure' })
        })
        return
      }
      await route.continue()
    })

    await clickRow(page, dest.id)
    await expectTabSelected(page, `${prefix}-D`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    // Error reported (asserted first: the banner auto-clears), nothing
    // moved, and the clipboard stays armed for a retry — the
    // pasteClipboard contract — even though the failed batch hook
    // refetched to reconcile (the refetch only prunes vanished ids).
    await expect(page.getByText('Simulated paste failure')).toBeVisible({ timeout: 15_000 })
    expect((await getPage(request, a.id)).parentId).toBe(source.id)
    expect((await getPage(request, b.id)).parentId).toBe(source.id)
    await expect(rowById(page, a.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, b.id)).toHaveAttribute('data-cut', 'true')

    // Retry: the same armed cut now goes through and clears.
    await focusTree(page)
    await page.keyboard.press('Control+v')

    await expectParent(request, a.id, dest.id)
    await expectParent(request, b.id, dest.id)
    await expectSiblingOrder(request, dest.id, [existing.id, a.id, b.id], [existing.id, a.id, b.id])
    expect((await getPage(request, c.id)).parentId).toBe(source.id)
    await expect(rowById(page, a.id)).not.toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, b.id)).not.toHaveAttribute('data-cut', 'true')
    await expectSelectedCount(page, 0)
    expect(batchMoveBodies).toHaveLength(2)
    expect(batchMoveBodies[1]?.moves.map((move) => move.id)).toEqual([a.id, b.id])
    expect(batchMoveBodies[1]?.moves.every((move) => move.newParentId === dest.id)).toBe(true)
  })

  test('mixed-validity multi-page paste refuses the whole batch and keeps the cut armed', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('CP18')
    const ancestor = await seedPage(request, `${prefix}-Ancestor`)
    const child = await seedPage(request, `${prefix}-Child`, ancestor.id)
    const validSibling = await seedPage(request, `${prefix}-ValidSibling`)
    const validDest = await seedPage(request, `${prefix}-ValidDest`)

    await openTree(page)
    await expandRow(page, ancestor.id)

    await clickRow(page, ancestor.id, ['Control'])
    await clickRow(page, validSibling.id, ['Control'])
    await focusTree(page)
    await page.keyboard.press('Control+x')
    await expect(rowById(page, ancestor.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, validSibling.id)).toHaveAttribute('data-cut', 'true')

    let moveRequests = 0
    await page.route('**/api/pages/batch-move', async (route) => {
      if (route.request().method() === 'POST') moveRequests += 1
      await route.continue()
    })
    await page.route('**/api/pages/*/move', async (route) => {
      if (route.request().method() === 'POST') moveRequests += 1
      await route.continue()
    })

    // Pasting [ancestor, validSibling] into ancestor's own child must refuse
    // the entire batch: neither page moves, no move API is called, and the
    // clipboard stays armed.
    await clickRow(page, child.id)
    await expectTabSelected(page, `${prefix}-Child`)
    await focusTree(page)
    await page.keyboard.press('Control+v')
    await page.waitForTimeout(500)

    expect(moveRequests).toBe(0)
    expect((await getPage(request, ancestor.id)).parentId).toBeNull()
    expect((await getPage(request, validSibling.id)).parentId).toBeNull()
    await expect(rowById(page, ancestor.id)).toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, validSibling.id)).toHaveAttribute('data-cut', 'true')

    // Because the clipboard stayed armed, pasting into a valid destination
    // moves both pages atomically and clears the cut state.
    await clickRow(page, validDest.id)
    await expectTabSelected(page, `${prefix}-ValidDest`)
    await focusTree(page)
    await page.keyboard.press('Control+v')

    await expectParent(request, ancestor.id, validDest.id)
    await expectParent(request, validSibling.id, validDest.id)
    await expectSiblingOrder(
      request,
      validDest.id,
      [ancestor.id, validSibling.id],
      [ancestor.id, validSibling.id]
    )
    expect(moveRequests).toBe(1)
    await waitForRow(page, ancestor.id)
    await waitForRow(page, validSibling.id)
    await expect(rowById(page, ancestor.id)).not.toHaveAttribute('data-cut', 'true')
    await expect(rowById(page, validSibling.id)).not.toHaveAttribute('data-cut', 'true')
  })
})
