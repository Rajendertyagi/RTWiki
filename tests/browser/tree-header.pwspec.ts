import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Tree header utility controls (plan Phase 10): Locate Active Page, the
 * Follow Active Page toggle, Collapse All, and the context-menu
 * Expand/Collapse Subtree actions.
 *
 * Each test seeds its own hierarchy with unique titles so rows stay
 * findable in the shared throwaway database. Scroll assertions read the
 * React Arborist scroll viewport (`.rtwiki-scroll` inside the page-tree
 * container), which is the element that actually scrolls.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

/**
 * Every page this spec seeds, soft-deleted in `afterEach`. The browser
 * suite shares one throwaway database per run (workers: 1), so leaving
 * the 40 seeded filler root pages (two tests) behind pushes later
 * specs' seeded rows below the tree viewport fold, where the
 * virtualizer never renders them. Mirrors the tree-cut-paste cleanup.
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

async function clickRow(page: Page, id: string): Promise<void> {
  await waitForRow(page, id)
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await row.click()
}

async function expandRow(page: Page, id: string): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await expect(row).toHaveAttribute('aria-expanded', 'false')
  await row.getByTestId('tree-expander').click()
  await expect(row).toHaveAttribute('aria-expanded', 'true')
}

async function collapseRow(page: Page, id: string): Promise<void> {
  const row = rowById(page, id)
  await row.scrollIntoViewIfNeeded()
  await expect(row).toHaveAttribute('aria-expanded', 'true')
  await row.getByTestId('tree-expander').click()
  await expect(row).toHaveAttribute('aria-expanded', 'false')
}

async function openTreeSettings(page: Page): Promise<void> {
  const locate = page.getByTestId('tree-locate-active')
  if (await locate.isVisible().catch(() => false)) return
  await page.getByTestId('tree-settings').click()
  await expect(locate).toBeVisible({ timeout: 5_000 })
}

async function closeTreeSettings(page: Page): Promise<void> {
  if (
    await page
      .getByTestId('tree-locate-active')
      .isVisible()
      .catch(() => false)
  ) {
    await page.keyboard.press('Escape')
  }
}
async function expectTabSelected(page: Page, title: string): Promise<void> {
  await expect(page.getByRole('tab', { name: title })).toHaveAttribute('aria-selected', 'true', {
    timeout: 15_000
  })
}

async function treeScrollTop(page: Page): Promise<number> {
  return page.getByTestId('page-tree').evaluate((el) => {
    const scroller = el.querySelector('.rtwiki-scroll') as HTMLElement | null
    return (scroller ?? el).scrollTop
  })
}

async function setTreeScrollTop(page: Page, top: number): Promise<void> {
  await page.getByTestId('page-tree').evaluate((el, value) => {
    const scroller = el.querySelector('.rtwiki-scroll') as HTMLElement | null
    ;(scroller ?? el).scrollTop = value
  }, top)
  await page.waitForTimeout(300)
}

/**
 * Opens the tree context menu on a row via a dispatched native
 * `contextmenu` event (the host listens for bubbling contextmenu on the
 * tree container). Dispatched rather than a physical right-click: on a
 * virtualized row Playwright's hit-target/stability checks can hang
 * (same workaround as sidebar-multiselect).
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

test.describe('Tree header utilities', () => {
  test.afterEach(async ({ request }) => {
    // Children were seeded after their parents, so reverse order
    // deletes leaves first; soft-delete reparents anything left.
    for (const id of [...seededIds].reverse()) {
      await request.delete(`/api/pages/${id}`)
    }
    seededIds.length = 0
  })

  test('Locate reveals a collapsed, scrolled-out active page', async ({ page, request }) => {
    const prefix = uniqueTitle('THL')
    // Fillers first so the hierarchy lands below the fold.
    for (let i = 0; i < 40; i += 1) {
      await seedPage(request, `${prefix}-F${i}`)
    }
    const p = await seedPage(request, `${prefix}-P`)
    const c = await seedPage(request, `${prefix}-C`, p.id)
    const g = await seedPage(request, `${prefix}-G`, c.id)

    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, p.id)
    await expandRow(page, p.id)
    await waitForRow(page, c.id)
    await expandRow(page, c.id)
    await clickRow(page, g.id)
    await expect(rowById(page, g.id)).toHaveAttribute('data-active', 'true')
    await expectTabSelected(page, `${prefix}-G`)

    // Fold the chain (collapseRow asserts P's aria-expanded="false" while
    // it is still rendered) and park the viewport at the top: G is now
    // neither expanded-to nor rendered.
    await collapseRow(page, p.id)
    await setTreeScrollTop(page, 0)
    await expect(rowById(page, g.id)).toBeHidden()

    await openTreeSettings(page)
    await page.getByTestId('tree-locate-active').click()
    await closeTreeSettings(page)

    await expect(rowById(page, g.id)).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, p.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, c.id)).toHaveAttribute('aria-expanded', 'true')
    // G sits inside the tree viewport, not merely somewhere in the DOM.
    const inside = await page.evaluate((gid) => {
      const tree = document.querySelector('[data-testid="page-tree"]') as HTMLElement
      const row = document.querySelector(`[data-page-id="${gid}"]`) as HTMLElement | null
      if (!row) return false
      const t = tree.getBoundingClientRect()
      const r = row.getBoundingClientRect()
      return r.top >= t.top && r.bottom <= t.bottom
    }, g.id)
    expect(inside, 'located row must be inside the tree viewport').toBe(true)
    // The focus ring moved to the located row.
    await expect(rowById(page, g.id)).toHaveAttribute('data-focused', 'true', { timeout: 10_000 })
  })

  test('Follow off keeps the tree still on navigation; Locate reveals; Follow on scrolls', async ({
    page,
    request
  }) => {
    const prefix = uniqueTitle('THF')
    for (let i = 0; i < 40; i += 1) {
      await seedPage(request, `${prefix}-F${i}`)
    }
    const pa = await seedPage(request, `${prefix}-PA`)
    const ca = await seedPage(request, `${prefix}-CA`, pa.id)
    const pb = await seedPage(request, `${prefix}-PB`)
    const cb = await seedPage(request, `${prefix}-CB`, pb.id)

    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, pa.id)
    await expandRow(page, pa.id)
    await waitForRow(page, pb.id)
    await expandRow(page, pb.id)
    await clickRow(page, ca.id)
    await expectTabSelected(page, `${prefix}-CA`)
    await clickRow(page, cb.id)
    await expectTabSelected(page, `${prefix}-CB`)

    // Fold CB's chain (CA's stays expanded as the control), park the
    // viewport at the top, and record the exact scroll position.
    await collapseRow(page, pb.id)
    await expect(rowById(page, cb.id)).toBeHidden()
    await expect(rowById(page, pa.id)).toHaveAttribute('aria-expanded', 'true')
    await setTreeScrollTop(page, 0)
    const scrollBefore = await treeScrollTop(page)

    // Follow OFF, then navigate to CB via its tab: the tree must not move.
    await openTreeSettings(page)
    await page.getByTestId('tree-follow-active').click()
    await expect(page.getByTestId('tree-follow-active')).toHaveAttribute('aria-checked', 'false')
    await closeTreeSettings(page)
    await page.getByRole('tab', { name: `${prefix}-CB` }).click()
    await expectTabSelected(page, `${prefix}-CB`)
    await page.waitForTimeout(600)
    expect(await treeScrollTop(page), 'follow-off navigation must not scroll the tree').toBe(
      scrollBefore
    )
    await expect(rowById(page, cb.id)).toBeHidden()
    // Expansion must also be untouched: scroll back down to PB (the scroll
    // assertion above already passed) and confirm its chain stayed folded.
    // PB is virtualized out at the top position, so it cannot be asserted
    // there directly.
    await waitForRow(page, pb.id)
    await expect(rowById(page, pb.id)).toHaveAttribute('aria-expanded', 'false')

    // Locate is the explicit override: it reveals CB even with follow off.
    await openTreeSettings(page)
    await page.getByTestId('tree-locate-active').click()
    await closeTreeSettings(page)
    await expect(rowById(page, cb.id)).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, pb.id)).toHaveAttribute('aria-expanded', 'true')

    // Follow ON again: navigating back to CA scrolls the tree to it.
    await openTreeSettings(page)
    await page.getByTestId('tree-follow-active').click()
    await expect(page.getByTestId('tree-follow-active')).toHaveAttribute('aria-checked', 'true')
    await closeTreeSettings(page)
    await setTreeScrollTop(page, 0)
    await page.getByRole('tab', { name: `${prefix}-CA` }).click()
    await expectTabSelected(page, `${prefix}-CA`)
    await expect(rowById(page, ca.id)).toBeVisible({ timeout: 15_000 })
    expect(await treeScrollTop(page), 'follow-on navigation must scroll the tree').toBeGreaterThan(
      0
    )
  })

  test('Collapse All hides rows but keeps the active page visible', async ({ page, request }) => {
    const prefix = uniqueTitle('THC')
    const p = await seedPage(request, `${prefix}-P`)
    const c = await seedPage(request, `${prefix}-C`, p.id)
    const g = await seedPage(request, `${prefix}-G`, c.id)
    const p2 = await seedPage(request, `${prefix}-P2`)
    const c2 = await seedPage(request, `${prefix}-C2`, p2.id)
    const g2 = await seedPage(request, `${prefix}-G2`, c2.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, p.id)
    await expandRow(page, p.id)
    await expandRow(page, c.id)
    await waitForRow(page, p2.id)
    await expandRow(page, p2.id)
    await expandRow(page, c2.id)
    await expect(rowById(page, g2.id)).toBeVisible()
    await clickRow(page, g.id)
    await expectTabSelected(page, `${prefix}-G`)

    await openTreeSettings(page)
    await page.getByTestId('tree-collapse-all').click()
    await closeTreeSettings(page)
    // The active chain survives; the other branch is fully folded.
    await expect(rowById(page, g.id)).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, p.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, c.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, p2.id)).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, c2.id)).toBeHidden()
    await expect(rowById(page, g2.id)).toBeHidden()
    await expect(rowById(page, g.id)).toHaveAttribute('data-active', 'true')
    await expectTabSelected(page, `${prefix}-G`)

    // Deep-collapse proof: re-expanding P2 shows C2 still folded (its own
    // expanded flag was cleared, not merely hidden under P2).
    await expandRow(page, p2.id)
    await expect(rowById(page, c2.id)).toBeVisible()
    await expect(rowById(page, c2.id)).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, g2.id)).toBeHidden()
  })

  test('Collapse All with no active page folds every branch', async ({ page, request }) => {
    const prefix = uniqueTitle('THCNone')
    const p = await seedPage(request, `${prefix}-P`)
    const c = await seedPage(request, `${prefix}-C`, p.id)
    const g = await seedPage(request, `${prefix}-G`, c.id)
    const p2 = await seedPage(request, `${prefix}-P2`)
    const c2 = await seedPage(request, `${prefix}-C2`, p2.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    // No page is opened in this test: the dashboard is active, so there
    // is no active chain for Collapse All to preserve.
    await openTreeSettings(page)
    await expect(page.getByTestId('tree-locate-active')).toBeDisabled()
    await closeTreeSettings(page)
    await waitForRow(page, p.id)
    await expandRow(page, p.id)
    await expandRow(page, c.id)
    await waitForRow(page, p2.id)
    await expandRow(page, p2.id)
    await expect(rowById(page, g.id)).toBeVisible()
    await expect(rowById(page, c2.id)).toBeVisible()

    await openTreeSettings(page)
    await page.getByTestId('tree-collapse-all').click()
    await closeTreeSettings(page)
    // Every branch folds; nothing is re-expanded for an active page.
    await expect(rowById(page, p.id)).toHaveAttribute('aria-expanded', 'false', {
      timeout: 15_000
    })
    await expect(rowById(page, p2.id)).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, c.id)).toBeHidden()
    await expect(rowById(page, g.id)).toBeHidden()
    await expect(rowById(page, c2.id)).toBeHidden()
    await expect(page.locator('[role="treeitem"][data-active="true"]')).toHaveCount(0)

    // Deep-collapse proof: re-expanding P shows C still folded.
    await expandRow(page, p.id)
    await expect(rowById(page, c.id)).toBeVisible()
    await expect(rowById(page, c.id)).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, g.id)).toBeHidden()
  })

  test('Expand/Collapse Subtree act on descendants only', async ({ page, request }) => {
    const prefix = uniqueTitle('THS')
    const p = await seedPage(request, `${prefix}-P`)
    const c = await seedPage(request, `${prefix}-C`, p.id)
    const g = await seedPage(request, `${prefix}-G`, c.id)
    const p2 = await seedPage(request, `${prefix}-P2`)
    const c2 = await seedPage(request, `${prefix}-C2`, p2.id)
    const g2 = await seedPage(request, `${prefix}-G2`, c2.id)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, p.id)
    await expandRow(page, p.id)
    await waitForRow(page, p2.id)
    await expandRow(page, p2.id)
    await expect(rowById(page, g.id)).toBeHidden()
    await expect(rowById(page, g2.id)).toBeHidden()

    await openContextMenu(page, p.id)
    await page.getByRole('menuitem', { name: 'Expand subtree' }).click()
    await expect(rowById(page, g.id)).toBeVisible({ timeout: 15_000 })
    await expect(rowById(page, c.id)).toHaveAttribute('aria-expanded', 'true')
    // The target node itself is unchanged, and the control branch is
    // untouched.
    await expect(rowById(page, p.id)).toHaveAttribute('aria-expanded', 'true')
    await waitForRow(page, c2.id)
    await expect(rowById(page, c2.id)).toHaveAttribute('aria-expanded', 'false')
    await expect(rowById(page, g2.id)).toBeHidden()

    await waitForRow(page, p.id)
    await openContextMenu(page, p.id)
    await page.getByRole('menuitem', { name: 'Collapse subtree' }).click()
    await expect(rowById(page, g.id)).toBeHidden({ timeout: 15_000 })
    await expect(rowById(page, c.id)).toHaveAttribute('aria-expanded', 'false')
    // C itself remains visible under the still-expanded P.
    await expect(rowById(page, c.id)).toBeVisible()
    await expect(rowById(page, p.id)).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, c2.id)).toHaveAttribute('aria-expanded', 'false')
  })

  test('followActiveTree persists across reload', async ({ page }) => {
    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await expect(page.getByTestId('tree-settings')).toBeVisible()
    await openTreeSettings(page)
    const toggle = page.getByTestId('tree-follow-active')
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    // No active page on the dashboard: Locate is disabled.
    await expect(page.getByTestId('tree-locate-active')).toBeDisabled()

    await toggle.click()
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    const stored = await page.evaluate(() =>
      window.localStorage.getItem('rtwiki.layout.preferences.v1')
    )
    expect(stored, 'follow preference must be written to the layout store').toContain(
      '"followActiveTree":false'
    )

    await page.reload()
    await page.getByTestId('page-tree').waitFor()
    await openTreeSettings(page)
    await expect(page.getByTestId('tree-follow-active')).toHaveAttribute('aria-checked', 'false')
  })
})
