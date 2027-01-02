import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Tree display density (plan Phase 14): the Relaxed/Dense switcher in the
 * header settings popover. Relaxed rows are `LAYOUT.treeRowHeight` (32px)
 * tall, dense rows are `LAYOUT.treeRowHeightDense` (26px) tall — one
 * source, published as `--rtwiki-tree-row-height` and read live by the
 * host via `rowHeightPx`. Switching density must not recreate the tree:
 * expansion, selection, the active page and the scroll/virtual window
 * all survive, and the preference persists across reload.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

/**
 * Every page this spec seeds, soft-deleted in `afterEach`. The browser
 * suite shares one throwaway database per run (workers: 1), so leaving
 * the 40 seeded root pages behind pushes later specs' seeded rows below
 * the tree viewport fold, where the virtualizer never renders them —
 * measured: tree-sorting's order polls then time out when this spec
 * runs before it in the same invocation. Mirrors the tree-badges /
 * tree-cut-paste cleanup.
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

/** Switches density through the header settings popover. */
async function setTreeDensity(page: Page, label: 'Relaxed' | 'Dense'): Promise<void> {
  await page.getByTestId('tree-settings').click()
  await page.getByTestId('tree-density-control').getByText(label, { exact: true }).click()
  await page.keyboard.press('Escape')
}

/**
 * The published `--rtwiki-tree-row-height` resolved under the tree's
 * current density, via a probe carrying the same `data-density`.
 */
async function publishedRowHeight(page: Page): Promise<number> {
  return page.evaluate(() => {
    const tree = document.querySelector('[data-testid="page-tree"]') as HTMLElement
    const probe = document.createElement('div')
    probe.setAttribute('data-density', tree.getAttribute('data-density') ?? 'relaxed')
    probe.style.height = 'var(--rtwiki-tree-row-height)'
    document.body.appendChild(probe)
    const height = probe.getBoundingClientRect().height
    probe.remove()
    return height
  })
}

/** Measured heights of the first real rows, rounded as rendered. */
async function measuredRowHeights(page: Page): Promise<number[]> {
  return page.evaluate(() => {
    const rows = Array.from(
      document.querySelectorAll('[role="treeitem"][data-page-id]')
    ) as HTMLElement[]
    return rows.slice(0, 6).map((r) => Math.round(r.getBoundingClientRect().height))
  })
}

/** Polls until every rendered row is exactly `expected` px tall. */
async function expectRowHeights(page: Page, expected: number): Promise<void> {
  await expect
    .poll(
      async () => {
        const heights = await measuredRowHeights(page)
        return heights.length > 1 && heights.every((h) => h === expected)
      },
      { timeout: 10_000 }
    )
    .toBe(true)
  // And the rendered height is the published variable, not a coincidence.
  expect(
    Math.round(await publishedRowHeight(page)),
    'rows must match the published --rtwiki-tree-row-height'
  ).toBe(expected)
}

test.describe('Tree display density', () => {
  test.afterEach(async ({ request }) => {
    // Children were seeded after their parents, so reverse order
    // deletes leaves first; soft-delete reparents anything left.
    for (const id of [...seededIds].reverse()) {
      await request.delete(`/api/pages/${id}`)
    }
    seededIds.length = 0
  })

  test('relaxed rows are 32px and dense rows are 26px, matching the published variable', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('TDH')
    const parent = await seedPage(request, `${prefix}-P`)
    await seedPage(request, `${prefix}-A`, parent.id)
    await seedPage(request, `${prefix}-B`, parent.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent.id)

    // Relaxed (default): 32px rows, and the Home row follows them.
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'relaxed')
    await expectRowHeights(page, 32)
    const homeRelaxed = await page
      .getByTestId('tree-root-entry')
      .evaluate((el) => Math.round(el.getBoundingClientRect().height))
    expect(homeRelaxed, 'Home row must match relaxed tree rows').toBe(32)

    // Dense: 26px rows, Home row included.
    await setTreeDensity(page, 'Dense')
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'dense')
    await expectRowHeights(page, 26)
    const homeDense = await page
      .getByTestId('tree-root-entry')
      .evaluate((el) => Math.round(el.getBoundingClientRect().height))
    expect(homeDense, 'Home row must match dense tree rows').toBe(26)

    // Back to relaxed.
    await setTreeDensity(page, 'Relaxed')
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'relaxed')
    await expectRowHeights(page, 32)
  })

  test('the scroll and virtual window stay usable after switching density', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('TDS')
    const ids: string[] = []
    for (let i = 0; i < 40; i += 1) {
      const seeded = await seedPage(request, `${prefix}-${String(i).padStart(2, '0')}`)
      ids.push(seeded.id)
    }
    const firstId = ids[0] as string
    const lastId = ids[ids.length - 1] as string

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, lastId)

    const tree = page.getByTestId('page-tree')
    const relaxedScrollHeight = await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      return scroller.scrollHeight
    })
    expect(relaxedScrollHeight, 'relaxed tree must overflow its viewport').toBeGreaterThan(600)

    await setTreeDensity(page, 'Dense')
    await expect(tree).toHaveAttribute('data-density', 'dense')
    await expectRowHeights(page, 26)

    // The content shrank with the rows, and the container still scrolls:
    // the last page is reachable at the bottom and the first at the top.
    const denseScrollHeight = await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      return scroller.scrollHeight
    })
    expect(denseScrollHeight, 'dense tree must be shorter than relaxed').toBeLessThan(
      relaxedScrollHeight
    )
    await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      scroller.scrollTop = scroller.scrollHeight
    })
    await waitForRow(page, lastId)
    await expect(rowById(page, lastId)).toBeVisible()
    await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      scroller.scrollTop = 0
    })
    await waitForRow(page, firstId)
    await expect(rowById(page, firstId)).toBeVisible()

    await setTreeDensity(page, 'Relaxed')
    await expectRowHeights(page, 32)
  })

  test('expansion, selection and active page survive the switch', async ({ page, request }) => {
    const prefix = uniqueTitle('TDE')
    const parent = await seedPage(request, `${prefix}-P`)
    const a = await seedPage(request, `${prefix}-A`, parent.id)
    const b = await seedPage(request, `${prefix}-B`, parent.id)
    const c = await seedPage(request, `${prefix}-C`, parent.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expandRow(page, parent.id)

    // Open A (active), then Ctrl+click B and C (multi-selection).
    await rowById(page, a.id).click()
    await expect(rowById(page, a.id)).toHaveAttribute('data-active', 'true')
    await rowById(page, b.id).click({ modifiers: ['Control'] })
    await rowById(page, c.id).click({ modifiers: ['Control'] })
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')

    await setTreeDensity(page, 'Dense')
    await expectRowHeights(page, 26)
    await waitForRow(page, parent.id)

    // Everything survives: the branch stays expanded, the selection and
    // the active page are untouched.
    await expect(rowById(page, parent.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, a.id)).toBeVisible()
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')
    await expect(rowById(page, b.id)).toHaveAttribute('aria-selected', 'true')
    await expect(rowById(page, c.id)).toHaveAttribute('aria-selected', 'true')
    await expect(rowById(page, a.id)).toHaveAttribute('data-active', 'true')

    await setTreeDensity(page, 'Relaxed')
    await expectRowHeights(page, 32)
    await waitForRow(page, parent.id)
    await expect(rowById(page, parent.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(page.getByTestId('selection-count')).toHaveText('2 selected')
    await expect(rowById(page, a.id)).toHaveAttribute('data-active', 'true')
  })

  test('the density preference persists across reload', async ({ page, request }) => {
    const prefix = uniqueTitle('TDP')
    const seeded = await seedPage(request, `${prefix}-P`)
    // Second root row: `expectRowHeights` requires more than one rendered
    // row, which this test previously got from earlier tests' leftovers.
    // With the afterEach cleanup above it must seed its own.
    await seedPage(request, `${prefix}-Q`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, seeded.id)

    await setTreeDensity(page, 'Dense')
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'dense')
    await expectRowHeights(page, 26)
    const stored = await page.evaluate(() =>
      window.localStorage.getItem('rtwiki.layout.preferences.v1')
    )
    expect(stored, 'density must be written to the layout store').toContain('"treeDensity":"dense"')

    await page.reload()
    await page.getByTestId('page-tree').waitFor()
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'dense')
    await expectRowHeights(page, 26)

    // The switcher itself reflects the persisted value after reload
    // (Mantine renders each segment as a radio input).
    await page.getByTestId('tree-settings').click()
    await expect(
      page.getByTestId('tree-density-control').locator('input[value="dense"]')
    ).toBeChecked()
    await page.keyboard.press('Escape')

    // Restore the default for any later state in this context.
    await setTreeDensity(page, 'Relaxed')
    await expectRowHeights(page, 32)
  })
})
