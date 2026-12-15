import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Backlink/reference count pill (plan Phase 15).
 *
 * With the `showBacklinkCounts` preference off (default, Q16) no pill
 * renders. With it on, a row whose page has incoming internal links shows
 * a small count pill after the title: seeded A→B, A→C, B→C ⇒ C shows 2,
 * B shows 1, A shows none. The preference persists across reload, and a
 * refreshed page list (after an edit adds a link) updates the counts.
 * The pill must not change the fixed 32px row height.
 */

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

/** Rich-note content: one paragraph linking to each target page. */
function richContentWithLinks(targetIds: string[]): string {
  return JSON.stringify([
    {
      id: 'p',
      type: 'paragraph',
      content: targetIds.map((targetId) => ({
        type: 'link',
        href: `#/page/${targetId}`,
        content: [{ type: 'text', text: 'related', styles: {} }]
      }))
    }
  ])
}

async function seedPage(
  request: APIRequestContext,
  title: string,
  content = ''
): Promise<{ id: string; version: number }> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'rich', content }
  })
  expect(res.status(), `seed ${title}`).toBe(201)
  const body = (await res.json()) as { page: { id: string; version: number } }
  return body.page
}

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

function pillFor(page: Page, id: string) {
  return rowById(page, id).getByTestId('tree-backlink-count')
}

async function showRow(page: Page, id: string): Promise<void> {
  await waitForRow(page, id)
  await rowById(page, id).scrollIntoViewIfNeeded()
}

/**
 * Current checked state of the settings-popover switch, or null while the
 * popover is closed. Mantine puts `data-testid` on the switch input itself
 * (visually hidden), so read `checked` directly instead of waiting for
 * visibility Playwright will never grant it.
 */
async function backlinkSwitchChecked(page: Page): Promise<boolean | null> {
  return page.evaluate(() => {
    const el = document.querySelector(
      '[data-testid="tree-backlink-counts-toggle"]'
    ) as HTMLInputElement | null
    return el ? el.checked : null
  })
}

/** Flips the "Show reference counts" switch in the tree settings popover. */
async function setShowBacklinkCounts(page: Page, on: boolean): Promise<void> {
  await page.getByTestId('tree-settings').click()
  await expect
    .poll(async () => await backlinkSwitchChecked(page), { timeout: 10_000 })
    .not.toBeNull()
  if ((await backlinkSwitchChecked(page)) !== on) {
    // Click the switch input itself: Mantine overlays it on the track/label,
    // so a label click never receives events (Playwright retries forever).
    await page.getByTestId('tree-backlink-counts-toggle').click()
  }
  await expect.poll(async () => await backlinkSwitchChecked(page), { timeout: 10_000 }).toBe(on)
  await page.keyboard.press('Escape')
}

/** Seeds A→B, A→C, B→C under one unique prefix. */
async function seedLinkedPages(
  request: APIRequestContext,
  prefix: string
): Promise<{ a: string; b: string; c: string }> {
  const b = await seedPage(request, `${prefix}-B`)
  const c = await seedPage(request, `${prefix}-C`)
  const a = await seedPage(request, `${prefix}-A`, richContentWithLinks([b.id, c.id]))
  const patch = await request.patch(`/api/pages/${b.id}`, {
    data: { content: richContentWithLinks([c.id]), version: b.version }
  })
  expect(patch.status(), 'B links to C').toBe(200)
  return { a: a.id, b: b.id, c: c.id }
}

test.describe('Tree backlink count pill', () => {
  test('no pill while the toggle is off; counts render when it is on', async ({
    page,
    request
  }) => {
    test.setTimeout(120_000)
    const prefix = uniqueTitle('TBL')
    const { a, b, c } = await seedLinkedPages(request, prefix)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    for (const id of [a, b, c]) await showRow(page, id)

    // Default off (Q16): no pill on any row.
    await expect(pillFor(page, c), 'no pill while toggle off').toHaveCount(0)
    await expect(pillFor(page, b)).toHaveCount(0)
    await expect(pillFor(page, a)).toHaveCount(0)

    await setShowBacklinkCounts(page, true)
    for (const id of [a, b, c]) await showRow(page, id)

    const cPill = pillFor(page, c)
    await expect(cPill).toBeVisible()
    await expect(cPill).toHaveText('2')
    // The pill itself is aria-hidden (the row aria-label announces the
    // count); its title carries the same phrase for sighted hover.
    await expect(cPill).toHaveAttribute('aria-hidden', 'true')
    await expect(cPill).toHaveAttribute('title', '2 references')
    await expect(rowById(page, c)).toHaveAttribute('aria-label', /2 references/)
    const bPill = pillFor(page, b)
    await expect(bPill).toBeVisible()
    await expect(bPill).toHaveText('1')
    await expect(bPill).toHaveAttribute('aria-hidden', 'true')
    await expect(bPill).toHaveAttribute('title', '1 references')
    await expect(rowById(page, b)).toHaveAttribute('aria-label', /1 references/)
    await expect(pillFor(page, a), 'A has no incoming links').toHaveCount(0)

    // Geometry: the pill must not change the fixed row height.
    const box = await rowById(page, c).boundingBox()
    expect(box?.height, 'row height stays 32px with a backlink pill').toBe(32)

    // Toggling back off removes every pill.
    await setShowBacklinkCounts(page, false)
    await expect(pillFor(page, c)).toHaveCount(0)
    await expect(pillFor(page, b)).toHaveCount(0)
  })

  test('the toggle persists across reload and counts refresh after an edit', async ({
    page,
    request
  }) => {
    test.setTimeout(120_000)
    const prefix = uniqueTitle('TBP')
    const { a, b, c } = await seedLinkedPages(request, prefix)
    const d = await seedPage(request, `${prefix}-D`)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await setShowBacklinkCounts(page, true)
    await showRow(page, c)
    await expect(pillFor(page, c)).toHaveText('2')

    // Persisted in the layout store and honoured after reload.
    const stored = await page.evaluate(() =>
      window.localStorage.getItem('rtwiki.layout.preferences.v1')
    )
    expect(stored, 'toggle must be written to the layout store').toContain(
      '"showBacklinkCounts":true'
    )
    await page.reload()
    await page.getByTestId('page-tree').waitFor()
    await showRow(page, c)
    await expect(pillFor(page, c), 'pill survives reload').toHaveText('2')
    await page.getByTestId('tree-settings').click()
    await expect.poll(async () => await backlinkSwitchChecked(page), { timeout: 10_000 }).toBe(true)
    await page.keyboard.press('Escape')

    // Edit D to link to C, refresh: C's count goes 2 → 3.
    const patch = await request.patch(`/api/pages/${d.id}`, {
      data: { content: richContentWithLinks([c]), version: d.version }
    })
    expect(patch.status(), 'D links to C').toBe(200)
    await page.reload()
    await page.getByTestId('page-tree').waitFor()
    await showRow(page, c)
    await expect(pillFor(page, c), 'count refreshes after edit + reload').toHaveText('3')
    await showRow(page, b)
    await expect(pillFor(page, b)).toHaveText('1')
    await showRow(page, a)
    await expect(pillFor(page, a)).toHaveCount(0)

    // Restore the default for any later state in this context.
    await setShowBacklinkCounts(page, false)
    await expect(pillFor(page, c)).toHaveCount(0)
  })
})
