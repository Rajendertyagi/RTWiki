import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Tree display sorting (plan Phase 12): the global switcher in the header
 * settings popover, per-branch "Sort children by" overrides from the context
 * menu, and the positional guards (drag + Move up/down disabled while a
 * branch is sorted non-manually).
 *
 * Order assertions read the rendered DOM order of a seeded parent's children
 * (filtering the virtualised row list to the seeded ids), so they do not
 * depend on where the parent sits in the shared throwaway database. Server
 * truth (positions) is asserted through the API for the drag test.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

/**
 * Every page this spec seeds, soft-deleted in `afterEach`. The browser
 * suite shares one throwaway database per run (workers: 1), so leaving
 * seeded root parents behind pushes later specs' seeded rows below the
 * tree viewport fold, where the virtualizer never renders them.
 * Mirrors the tree-cut-paste cleanup.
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

/** Touches a page's content so its `updatedAt` becomes the newest. */
async function touchPage(request: APIRequestContext, id: string): Promise<void> {
  const getRes = await request.get(`/api/pages/${id}`)
  expect(getRes.status()).toBe(200)
  const { page } = (await getRes.json()) as { page: { version: number } }
  const res = await request.patch(`/api/pages/${id}`, {
    data: {
      // Rich content must be valid BlockNote JSON (server-enforced).
      content: JSON.stringify([{ type: 'paragraph', content: `touched ${Date.now()}` }]),
      version: page.version
    }
  })
  expect(res.status(), `touch page: ${await res.text()}`).toBe(200)
}

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

async function expandRow(page: Page, id: string): Promise<void> {
  await waitForRow(page, id)
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  if ((await row.getAttribute('aria-expanded')) === 'true') return
  await row.locator('i.wb-expander').click()
  await expect(row).toHaveAttribute('aria-expanded', 'true')
}

/**
 * Visual order of the given ids, polled until equal. Wunderbaum absolutely
 * positions its rows, so DOM order is creation order, not display order —
 * sort by bounding-box top instead.
 */
async function expectVisibleOrder(page: Page, ids: string[], expected: string[]): Promise<void> {
  await expect
    .poll(
      async () =>
        page.getByTestId('page-tree').evaluate((el, wanted: string[]) => {
          const rows = [...el.querySelectorAll('[role="treeitem"][data-page-id]')]
            .filter((row) => wanted.includes(row.getAttribute('data-page-id') ?? ''))
            .map((row) => ({
              id: row.getAttribute('data-page-id') ?? '',
              top: row.getBoundingClientRect().top
            }))
          return rows.sort((a, b) => a.top - b.top).map((row) => row.id)
        }, ids),
      { timeout: 15_000 }
    )
    .toEqual(expected)
}

/** Sets the global sort through the header settings popover. */
async function setGlobalSort(page: Page, label: string): Promise<void> {
  await page.getByTestId('tree-settings').click()
  await page.getByTestId('tree-sort-select').click()
  await page.getByRole('option', { name: label }).click()
  await page.keyboard.press('Escape')
}

/**
 * Opens the tree context menu on a row via a dispatched native `contextmenu`
 * event (same workaround as tree-header: physical right-click hit-target
 * checks can hang on virtualised rows).
 */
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

/** Picks a "Sort children by" entry from the open context menu. */
async function pickBranchSort(page: Page, label: string): Promise<void> {
  const target = page.getByTestId('tree-sort-children')
  const option = page.getByRole('menuitem', { name: label })
  await expect(async () => {
    // Mantine Menu.Sub opens on hover after openDelay (80ms). Hover can be
    // missed in full-suite CI; ArrowRight is the deterministic keyboard open
    // for a focused Sub.Item. Retry until the submenu item is mounted.
    await target.hover()
    if ((await option.count()) === 0) {
      await target.focus()
      await page.keyboard.press('ArrowRight')
    }
    await expect(option).toBeAttached({ timeout: 2_000 })
  }).toPass({ timeout: 10_000 })
  // The sort action is the contract under test; force-click avoids a flaky
  // visibility/positioning gate on a mounted submenu item.
  await option.click({ force: true })
}

/** Seeds a parent with Charlie/Alpha/Bravo children in that creation order. */
async function seedBranch(
  request: APIRequestContext,
  prefix: string
): Promise<{ parent: string; charlie: string; alpha: string; bravo: string }> {
  const parent = await seedPage(request, `${prefix}-P`)
  const charlie = await seedPage(request, `${prefix}-Charlie`, parent.id)
  const alpha = await seedPage(request, `${prefix}-Alpha`, parent.id)
  const bravo = await seedPage(request, `${prefix}-Bravo`, parent.id)
  return { parent: parent.id, charlie: charlie.id, alpha: alpha.id, bravo: bravo.id }
}

async function listPages(
  request: APIRequestContext
): Promise<Array<{ id: string; parentId: string | null; position: number }>> {
  const res = await request.get('/api/pages')
  expect(res.status()).toBe(200)
  const body = (await res.json()) as {
    pages: Array<{ id: string; parentId: string | null; position: number }>
  }
  return body.pages
}

test.describe('Tree display sorting', () => {
  test.afterEach(async ({ request }) => {
    // Children were seeded after their parents, so reverse order
    // deletes leaves first; soft-delete reparents anything left.
    for (const id of [...seededIds].reverse()) {
      await request.delete(`/api/pages/${id}`)
    }
    seededIds.length = 0
  })

  test('global title-asc, title-desc and manual restore', async ({ page, request }) => {
    const prefix = uniqueTitle('TSG')
    const { parent, charlie, alpha, bravo } = await seedBranch(request, prefix)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent)
    // Manual (default): creation/position order.
    await expectVisibleOrder(page, [charlie, alpha, bravo], [charlie, alpha, bravo])

    await setGlobalSort(page, 'Title (A to Z)')
    await expectVisibleOrder(page, [charlie, alpha, bravo], [alpha, bravo, charlie])
    // Expansion survives the in-place sort.
    await expect(rowById(page, parent)).toHaveAttribute('aria-expanded', 'true')

    await setGlobalSort(page, 'Title (Z to A)')
    await expectVisibleOrder(page, [charlie, alpha, bravo], [charlie, bravo, alpha])

    await setGlobalSort(page, 'Manual order')
    await expectVisibleOrder(page, [charlie, alpha, bravo], [charlie, alpha, bravo])
  })

  test('updated sort puts the most recently touched page first', async ({ page, request }) => {
    const prefix = uniqueTitle('TSU')
    const parent = await seedPage(request, `${prefix}-P`)
    // Second-granularity server timestamps: space the creations out so the
    // untouched order is deterministic (C newest, then B, then A).
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    await page.waitForTimeout(1100)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    await page.waitForTimeout(1100)
    const c = await seedPage(request, `${prefix}-C`, parent.id)
    await touchPage(request, a.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent.id)

    await setGlobalSort(page, 'Recently updated')
    await expectVisibleOrder(page, [a.id, b.id, c.id], [a.id, c.id, b.id])
  })

  test('created sort is newest first and ignores later touches', async ({ page, request }) => {
    const prefix = uniqueTitle('TSC')
    const parent = await seedPage(request, `${prefix}-P`)
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    await page.waitForTimeout(1100)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    await page.waitForTimeout(1100)
    const c = await seedPage(request, `${prefix}-C`, parent.id)
    // Touching B makes it the most recently updated, but not the newest created.
    await touchPage(request, b.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent.id)

    await setGlobalSort(page, 'Recently created')
    await expectVisibleOrder(page, [a.id, b.id, c.id], [c.id, b.id, a.id])

    // The two date keys are distinct: updated now leads with the touched B.
    await setGlobalSort(page, 'Recently updated')
    await expectVisibleOrder(page, [a.id, b.id, c.id], [b.id, c.id, a.id])
  })

  test('per-branch override wins over the global sort', async ({ page, request }) => {
    const prefix = uniqueTitle('TSB')
    const p = await seedBranch(request, prefix)
    const q = await seedBranch(request, `${prefix}Q`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, p.parent)
    await expandRow(page, q.parent)

    await setGlobalSort(page, 'Title (A to Z)')
    await expectVisibleOrder(page, [p.charlie, p.alpha, p.bravo], [p.alpha, p.bravo, p.charlie])
    await expectVisibleOrder(page, [q.charlie, q.alpha, q.bravo], [q.alpha, q.bravo, q.charlie])

    // Override P's children to title-desc: P flips, Q keeps the global asc.
    await openContextMenu(page, p.parent)
    await pickBranchSort(page, 'Title (Z to A)')
    await expectVisibleOrder(page, [p.charlie, p.alpha, p.bravo], [p.charlie, p.bravo, p.alpha])
    await expectVisibleOrder(page, [q.charlie, q.alpha, q.bravo], [q.alpha, q.bravo, q.charlie])

    // Override P back to Manual: position order returns for P only.
    await openContextMenu(page, p.parent)
    await pickBranchSort(page, 'Manual order')
    await expectVisibleOrder(page, [p.charlie, p.alpha, p.bravo], [p.charlie, p.alpha, p.bravo])
    await expectVisibleOrder(page, [q.charlie, q.alpha, q.bravo], [q.alpha, q.bravo, q.charlie])
  })

  test('global sort persists across reload', async ({ page, request }) => {
    const prefix = uniqueTitle('TSP')
    const { parent, charlie, alpha, bravo } = await seedBranch(request, prefix)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent)

    await setGlobalSort(page, 'Title (Z to A)')
    await expectVisibleOrder(page, [charlie, alpha, bravo], [charlie, bravo, alpha])
    const stored = await page.evaluate(() =>
      window.localStorage.getItem('rtwiki.layout.preferences.v1')
    )
    expect(stored, 'global sort must be written to the layout store').toContain(
      '"treeSort":"title-desc"'
    )

    await page.reload()
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent)
    await expectVisibleOrder(page, [charlie, alpha, bravo], [charlie, bravo, alpha])

    // The switcher itself reflects the persisted value after reload.
    await page.getByTestId('tree-settings').click()
    await expect(page.getByTestId('tree-sort-select')).toHaveValue('Title (Z to A)')
  })

  test('selection and active page survive a sort change', async ({ page, request }) => {
    const prefix = uniqueTitle('TSS')
    const { parent, charlie, alpha, bravo } = await seedBranch(request, prefix)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent)

    // Open Charlie (active), then Ctrl+click Alpha and Bravo (selection).
    await rowById(page, charlie).click()
    await expect(rowById(page, charlie)).toHaveAttribute('data-active', 'true')
    await rowById(page, alpha).click({ modifiers: ['Control'] })
    await rowById(page, bravo).click({ modifiers: ['Control'] })
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')

    await setGlobalSort(page, 'Title (A to Z)')

    await expectVisibleOrder(page, [charlie, alpha, bravo], [alpha, bravo, charlie])
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')
    await expect(rowById(page, alpha)).toHaveAttribute('aria-selected', 'true')
    await expect(rowById(page, bravo)).toHaveAttribute('aria-selected', 'true')
    await expect(rowById(page, charlie)).toHaveAttribute('data-active', 'true')
    await expect(rowById(page, parent)).toHaveAttribute('aria-expanded', 'true')
  })

  test('drag and Move up/down are disabled while sorted non-manually', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('TSM')
    // Manual root order is [Bravo, Alpha] (creation order); title-asc flips it.
    const bravo = await seedPage(request, `${prefix}-Bravo`)
    const alpha = await seedPage(request, `${prefix}-Alpha`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, alpha.id)
    await waitForRow(page, bravo.id)

    const snapshot = async (): Promise<string> =>
      JSON.stringify(
        (await listPages(request))
          .filter((p) => p.id === alpha.id || p.id === bravo.id)
          .sort((x, y) => x.id.localeCompare(y.id))
      )
    const before = await snapshot()

    await setGlobalSort(page, 'Title (A to Z)')

    // Move up/down are disabled under a non-manual sort.
    await openContextMenu(page, alpha.id)
    await expect(page.getByRole('menuitem', { name: 'Move up' })).toBeDisabled()
    await expect(page.getByRole('menuitem', { name: 'Move down' })).toBeDisabled()
    await page.keyboard.press('Escape')

    // A drag that would reorder under manual math must be refused: the
    // server positions stay exactly as they were.
    const target = rowById(page, alpha.id)
    await target.scrollIntoViewIfNeeded()
    const box = await target.boundingBox()
    if (!box) throw new Error('target row is not visible')
    await rowById(page, bravo.id).dragTo(target, {
      targetPosition: { x: Math.round(box.width / 2), y: Math.max(2, Math.round(box.height * 0.9)) }
    })
    await page.waitForTimeout(500)
    expect(await snapshot(), 'drag under title-asc must not move pages').toBe(before)

    // Back to Manual: Move up/down re-enable and the same drag commits.
    await setGlobalSort(page, 'Manual order')
    await openContextMenu(page, alpha.id)
    await expect(page.getByRole('menuitem', { name: 'Move up' })).toBeEnabled()
    await page.keyboard.press('Escape')

    await waitForRow(page, alpha.id)
    const target2 = rowById(page, alpha.id)
    await target2.scrollIntoViewIfNeeded()
    const box2 = await target2.boundingBox()
    if (!box2) throw new Error('target row is not visible')
    await rowById(page, bravo.id).dragTo(target2, {
      targetPosition: {
        x: Math.round(box2.width / 2),
        y: Math.max(2, Math.round(box2.height * 0.9))
      }
    })
    await expect
      .poll(
        async () =>
          (await listPages(request))
            .filter((p) => p.id === alpha.id || p.id === bravo.id)
            .sort((x, y) => x.position - y.position)
            .map((p) => p.id),
        { timeout: 10_000 }
      )
      .toEqual([alpha.id, bravo.id])
  })
})
