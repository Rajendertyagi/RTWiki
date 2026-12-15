import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Multi-page drag & drop (sidebar-tree Phase 9): `dnd.multiSource` is dead
 * in Wunderbaum 0.15.0, so the host captures the ancestor-deduped selection
 * at dragStart and commits one atomic `POST /api/pages/batch-move` at drop.
 *
 * Server truth (parentage) is asserted through the API; selection/active
 * state through the DOM mirrors (`data-selected-count`, `data-active`).
 * Each test seeds its own pages so rows are findable in the shared database.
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

async function expandRow(page: Page, id: string): Promise<void> {
  await waitForRow(page, id)
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  if ((await row.getAttribute('aria-expanded')) === 'true') return
  await row.locator('i.wb-expander').click()
  await expect(row).toHaveAttribute('aria-expanded', 'true')
}

async function listPages(
  request: APIRequestContext
): Promise<Array<{ id: string; parentId: string | null; position: number }>> {
  const res = await request.get('/api/pages?limit=100')
  expect(res.status()).toBe(200)
  const body = (await res.json()) as {
    pages: Array<{ id: string; parentId: string | null; position: number }>
  }
  return body.pages
}

async function parentOf(request: APIRequestContext, id: string): Promise<string | null> {
  const pages = await listPages(request)
  const found = pages.find((p) => p.id === id)
  if (!found) throw new Error(`page ${id} missing from list`)
  return found.parentId
}

/** Ctrl+click toggles selection without navigating (Phase 1 contract). */
async function ctrlClickRow(page: Page, id: string): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await row.click({ modifiers: ['Control'] })
}

/** Drags a row onto the centre of a target row (the "over" drop region). */
async function dragOver(page: Page, sourceId: string, targetId: string): Promise<void> {
  const target = rowById(page, targetId)
  await target.scrollIntoViewIfNeeded()
  const box = await target.boundingBox()
  if (!box) throw new Error('target row is not visible')
  await rowById(page, sourceId).dragTo(target, {
    targetPosition: {
      x: Math.round(box.width / 2),
      y: Math.max(2, Math.round(box.height / 2))
    }
  })
}

/** Drags a row onto the top edge of a target row (the "before" drop region). */
async function dragBefore(page: Page, sourceId: string, targetId: string): Promise<void> {
  const target = rowById(page, targetId)
  await target.scrollIntoViewIfNeeded()
  const box = await target.boundingBox()
  if (!box) throw new Error('target row is not visible')
  await rowById(page, sourceId).dragTo(target, {
    targetPosition: {
      x: Math.round(box.width / 2),
      y: 2
    }
  })
}

/** Sets the global sort through the header settings popover. */
async function setGlobalSort(page: Page, label: string): Promise<void> {
  await page.getByTestId('tree-settings').click()
  await page.getByTestId('tree-sort-select').click()
  await page.getByRole('option', { name: label }).click()
  await page.keyboard.press('Escape')
}

test.describe('Tree multi-page drag & drop', () => {
  test('dragging one of two selected pages moves both onto the target, clears selection, keeps the active page', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('MDM')
    const target = await seedPage(request, `${prefix}-Target`)
    const source = await seedPage(request, `${prefix}-Source`)
    const first = await seedPage(request, `${prefix}-First`, source.id)
    const second = await seedPage(request, `${prefix}-Second`, source.id)
    const open = await seedPage(request, `${prefix}-Open`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, source.id)
    await waitForRow(page, first.id)
    await waitForRow(page, second.id)

    // Open an unrelated page first: it must stay active across the drag.
    await rowById(page, open.id).scrollIntoViewIfNeeded()
    await rowById(page, open.id).click()
    await expect(rowById(page, open.id)).toHaveAttribute('data-active', 'true')

    // Select both source children without navigating away from `open`.
    await ctrlClickRow(page, first.id)
    await ctrlClickRow(page, second.id)
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')
    await expect(rowById(page, open.id)).toHaveAttribute('data-active', 'true')

    // Drag the first selected row onto the target (centre = "over").
    await dragOver(page, first.id, target.id)

    // Both pages became children of the target (server truth).
    await expect
      .poll(async () => [await parentOf(request, first.id), await parentOf(request, second.id)], {
        timeout: 15_000
      })
      .toEqual([target.id, target.id])

    // Selection cleared after the committed batch move; active page kept.
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '0', {
      timeout: 15_000
    })
    await expect(page.getByTestId('selection-bar')).toHaveCount(0)
    await expect(rowById(page, open.id)).toHaveAttribute('data-active', 'true')
  })

  test('dragging two selected pages through the before region moves both contiguously before the target', async ({
    page,
    request
  }) => {
    // Regression shape (unit-tested in wb-adapter.test.ts): siblings
    // [a, d2, X, Y] under S, dragged [a, d2] dropped before Y must land
    // [X, a, d2, Y] — never interleaved as [a, X, d2, Y].
    const prefix = uniqueTitle('MDB')
    const s = await seedPage(request, `${prefix}-S`)
    const a = await seedPage(request, `${prefix}-A`, s.id)
    const d2 = await seedPage(request, `${prefix}-D2`, s.id)
    const x = await seedPage(request, `${prefix}-X`, s.id)
    const y = await seedPage(request, `${prefix}-Y`, s.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, s.id)
    await waitForRow(page, y.id)

    await ctrlClickRow(page, a.id)
    await ctrlClickRow(page, d2.id)
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')

    // Drag the first selected row onto the top edge of Y ("before").
    await dragBefore(page, a.id, y.id)

    // Server truth: all four siblings stay under S, in contiguous order.
    await expect
      .poll(
        async () => {
          const pages = await listPages(request)
          return pages
            .filter((p) => p.parentId === s.id)
            .sort((p1, p2) => p1.position - p2.position)
            .map((p) => p.id)
        },
        { timeout: 15_000 }
      )
      .toEqual([x.id, a.id, d2.id, y.id])

    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '0', {
      timeout: 15_000
    })
  })

  test('dragging onto a descendant of a selected page is refused', async ({ page, request }) => {
    const prefix = uniqueTitle('MDR')
    const parent = await seedPage(request, `${prefix}-Parent`)
    const child = await seedPage(request, `${prefix}-Child`, parent.id)
    const other = await seedPage(request, `${prefix}-Other`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent.id)
    await waitForRow(page, child.id)
    await waitForRow(page, other.id)

    await ctrlClickRow(page, parent.id)
    await ctrlClickRow(page, other.id)
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')

    // The child is a descendant of a selected page: no drop region is
    // offered and nothing moves.
    await dragOver(page, parent.id, child.id)
    await page.waitForTimeout(700)

    expect(await parentOf(request, parent.id)).toBeNull()
    expect(await parentOf(request, other.id)).toBeNull()
    expect(await parentOf(request, child.id)).toBe(parent.id)
  })

  test('multi-drag is refused under a non-manual sort (existing guard)', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('MDN')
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

    await ctrlClickRow(page, bravo.id)
    await ctrlClickRow(page, alpha.id)
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')

    // dragStart refuses while the source branch is sorted non-manually:
    // neither page moves.
    await dragOver(page, bravo.id, alpha.id)
    await page.waitForTimeout(700)
    expect(await snapshot(), 'multi-drag under title-asc must not move pages').toBe(before)

    await setGlobalSort(page, 'Manual order')
  })
})
