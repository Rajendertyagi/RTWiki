import { expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Sidebar peek (plan Phase 16): while the desktop tree is collapsed, a thin
 * strip at main's left edge (or Alt+[) overlays the SAME mounted tree
 * without changing main's bounding box. Esc closes peek before the tree
 * host's cut-cancel/selection-clear (peek is the transient top layer).
 * Mobile drawer behaviour is unchanged.
 */

const DESKTOP = { width: 1280, height: 800 }

/** Narrows a measured box that must exist, failing with a diagnostic if not. */
function must<T>(value: T | null | undefined, what: string): T {
  if (value === null || value === undefined) {
    throw new Error(`${what} is missing - the test premise did not hold`)
  }
  return value
}

function uniqueTitle(base: string): string {
  return `${base} ${Date.now()}-${Math.floor(Math.random() * 10_000)}`
}

async function createPage(
  request: {
    post: (url: string, opts: { data: unknown }) => Promise<{ json: () => Promise<unknown> }>
  },
  title: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'rich', content: '' }
  })
  const body = (await res.json()) as { page?: { id: string } }
  if (!body.page?.id) throw new Error(`page creation failed for ${title}`)
  return body.page.id
}

/** Collapses the desktop tree via the rail toggle, from either start state. */
async function collapseTree(page: Page): Promise<void> {
  const toggle = page.getByTestId('tree-toggle')
  await expect(toggle).toBeVisible({ timeout: 20_000 })
  if ((await toggle.getAttribute('aria-label')) === 'Collapse page tree') {
    await toggle.click()
  }
  await expect(toggle).toHaveAttribute('aria-label', 'Expand page tree')
  await expect(page.getByTestId('page-tree')).toBeHidden()
}

async function expectFocusInTree(page: Page): Promise<void> {
  await expect
    .poll(
      () =>
        page.evaluate(() => {
          const active = document.activeElement
          return active !== null && active.closest('[data-testid="page-tree"]') !== null
        }),
      { timeout: 10_000 }
    )
    .toBe(true)
}

test.describe('Sidebar peek', () => {
  test('strip opens the overlay without moving main or remounting the tree', async ({
    page,
    request
  }) => {
    await page.setViewportSize(DESKTOP)
    const title = uniqueTitle('PeekA')
    const id = await createPage(request, title)
    await page.goto('/')
    await waitForRow(page, id)
    await collapseTree(page)

    const mainBefore = must(await page.locator('main').boundingBox(), 'main box before peek')

    const strip = page.getByTestId('sidebar-peek-strip')
    await expect(strip).toBeVisible()
    const stripBox = must(await strip.boundingBox(), 'peek strip box')
    // ~6px wide at main's left edge (x = rail width 48).
    expect(stripBox.width).toBeGreaterThanOrEqual(4)
    expect(stripBox.width).toBeLessThanOrEqual(8)
    expect(Math.abs(stripBox.x - 48)).toBeLessThanOrEqual(1)

    await strip.click()
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await expect(page.getByTestId('sidebar-peek-backdrop')).toBeVisible()
    await waitForRow(page, id)

    // Same mounted instance: exactly one tree in the DOM, before and after.
    expect(await page.getByTestId('page-tree').count()).toBe(1)

    const mainAfter = must(await page.locator('main').boundingBox(), 'main box after peek')
    expect(Math.abs(mainAfter.x - mainBefore.x)).toBeLessThanOrEqual(1)
    expect(Math.abs(mainAfter.y - mainBefore.y)).toBeLessThanOrEqual(1)
    expect(Math.abs(mainAfter.width - mainBefore.width)).toBeLessThanOrEqual(1)
    expect(Math.abs(mainAfter.height - mainBefore.height)).toBeLessThanOrEqual(1)

    // The overlay sits over main starting at the rail's right edge.
    const treeBox = must(await page.getByTestId('page-tree').boundingBox(), 'peek tree box')
    expect(treeBox.x).toBeGreaterThanOrEqual(48)
    expect(treeBox.x).toBeLessThan(64)
    expect(treeBox.width).toBeGreaterThan(280)
  })

  test('Alt+[ toggles peek and focus returns to the strip on close', async ({ page, request }) => {
    await page.setViewportSize(DESKTOP)
    await createPage(request, uniqueTitle('PeekB'))
    await page.goto('/')
    await collapseTree(page)

    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await expectFocusInTree(page)

    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('page-tree')).toBeHidden()
    await expect(page.getByTestId('sidebar-peek-strip')).toBeFocused()

    // Reopen and close with Escape; focus returns to the strip again.
    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(page.getByTestId('page-tree')).toBeHidden()
    await expect(page.getByTestId('sidebar-peek-strip')).toBeFocused()
  })

  test('backdrop click closes peek and returns focus to the strip', async ({ page, request }) => {
    await page.setViewportSize(DESKTOP)
    await createPage(request, uniqueTitle('PeekC'))
    await page.goto('/')
    await collapseTree(page)

    await page.getByTestId('sidebar-peek-strip').click()
    await expect(page.getByTestId('page-tree')).toBeVisible()

    await page.getByTestId('sidebar-peek-backdrop').click({ position: { x: 200, y: 200 } })
    await expect(page.getByTestId('page-tree')).toBeHidden()
    await expect(page.getByTestId('sidebar-peek-strip')).toBeFocused()
  })

  test('Escape closes peek before clearing the tree selection', async ({ page, request }) => {
    await page.setViewportSize(DESKTOP)
    await createPage(request, uniqueTitle('PeekD'))
    await page.goto('/')
    await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })

    // Select every visible row, then collapse (selection survives: the
    // mounted tree is only display:none).
    await page.getByTestId('page-tree').focus()
    await page.keyboard.press('Control+a')
    const selectedBefore = await page.getByTestId('page-tree').getAttribute('data-selected-count')
    expect(Number(selectedBefore)).toBeGreaterThan(0)

    await collapseTree(page)
    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await expectFocusInTree(page)

    // This Escape closes peek only; the selection must survive it.
    await page.keyboard.press('Escape')
    await expect(page.getByTestId('page-tree')).toBeHidden()
    await expect(page.getByTestId('page-tree')).toHaveAttribute(
      'data-selected-count',
      selectedBefore ?? ''
    )

    // With peek gone, the next Escape (tree focused) clears the selection.
    await page.getByTestId('tree-toggle').click()
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await page.getByTestId('page-tree').focus()
    await page.keyboard.press('Escape')
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '0')
  })

  test('Alt+[ does not fire while an editable surface has focus', async ({ page, request }) => {
    await page.setViewportSize(DESKTOP)
    const title = uniqueTitle('PeekE')
    const id = await createPage(request, title)
    await page.goto('/')
    await waitForRow(page, id)
    await page.locator(`[role="treeitem"][data-page-id="${id}"]`).click()
    await expect(page.locator('.bn-editor')).toBeVisible({ timeout: 15_000 })

    // Collapse first (the toggle click itself moves focus), then put focus
    // in the editor: a click, with a direct focus fallback for the empty
    // editor whose placeholder does not take click-focus reliably.
    await collapseTree(page)
    await page.locator('.bn-editor').click()
    await page
      .locator('.bn-editor')
      .evaluate((el) => (el as HTMLElement).focus())
      .catch(() => undefined)
    await expect(page.locator('.bn-editor')).toBeFocused({ timeout: 15_000 })

    // Focus is in the editor (contenteditable): Alt+[ must not peek.
    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('page-tree')).toBeHidden()
    await expect(page.getByTestId('sidebar-peek-backdrop')).toHaveCount(0)

    // While peeking, the search input owns the keyboard: Alt+[ must not
    // toggle peek closed from inside it (Escape still closes).
    await page.getByTestId('sidebar-peek-strip').click()
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await page.getByLabel('Search pages').click()
    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(page.getByTestId('page-tree')).toBeHidden()
  })

  test('mobile drawer is unchanged and peek never applies below sm', async ({ page, request }) => {
    await page.setViewportSize(DESKTOP)
    await createPage(request, uniqueTitle('PeekF'))
    await page.goto('/')
    await collapseTree(page)

    await page.setViewportSize({ width: 390, height: 844 })
    await page.getByRole('button', { name: 'Toggle navigation' }).click()
    await expect(page.getByTestId('page-tree')).toBeVisible()
    await expect(page.getByTestId('sidebar-peek-strip')).toBeHidden()

    await page.keyboard.press('Alt+[')
    await expect(page.getByTestId('sidebar-peek-backdrop')).toHaveCount(0)
    await expect(page.getByTestId('page-tree')).toBeVisible()
  })
})
