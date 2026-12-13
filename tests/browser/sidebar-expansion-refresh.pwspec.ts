import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'
import { waitForRow } from './utils/row-visibility.js'

/**
 * A pages refresh must not collapse the tree's expansion.
 *
 * `refreshPages` (used by delete / duplicate / restore) sets `loading`, and
 * the sidebar used to swap the whole tree for a loader while loading. The
 * tree's expansion lived in the Wunderbaum host, which unmounted with it;
 * the session seed that restores expansion is applied once at startup and
 * never re-seeded, so every refresh collapsed the user's expanded nodes.
 *
 * The tree now stays mounted under a loading overlay. This test expands a
 * parent, duplicates another page (which ends in `refreshPages`), slows the
 * refresh's list request so the loading state is observable, and asserts
 * the parent is still expanded — during the refresh and after it.
 *
 * The tree is seeded deep (120 filler pages before the parent/victim) so
 * it virtualises and the reload happens with the viewport scrolled to the
 * bottom. That is the condition that exposed the virtualizer desync:
 * `tree.load()` clamps scrollTop to 0 while clearing, so the reload
 * rendered the top window while the container returned to the old
 * scrollTop — blank rows until the next scroll. The host now restores
 * the pre-reload scrollTop and forces an immediate scroll update
 * (`wb-tree-host.ts` reload), so no test-side scroll reset is needed:
 * `waitForRow` finds the parent in the correctly rendered bottom window.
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
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  return body.page
}

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

test.describe('Sidebar expansion across a refresh', () => {
  test.beforeAll(async ({ request }) => {
    await purgeUntitledPages(request)
  })

  test('expanding a node survives the refreshPages after a duplicate', async ({
    page,
    request
  }) => {
    test.setTimeout(120_000)
    // Deep-tree condition (see header): fillers first so the parent and
    // victim land at the bottom, outside the top virtual window.
    for (let i = 0; i < 120; i += 1) {
      await seedPage(request, uniqueTitle(`ExpandFiller${i}`))
    }
    const parentTitle = uniqueTitle('ExpandParent')
    const childTitle = uniqueTitle('ExpandChild')
    const victimTitle = uniqueTitle('ExpandVictim')
    const parent = await seedPage(request, parentTitle)
    const child = await seedPage(request, childTitle, parent.id)
    const victim = await seedPage(request, victimTitle)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, parent.id)

    const parentRow = rowById(page, parent.id)
    await parentRow.scrollIntoViewIfNeeded()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'false')
    await parentRow.locator('i.wb-expander').click()
    await expect(parentRow).toHaveAttribute('aria-expanded', 'true')
    await expect(rowById(page, child.id), 'the child shows once expanded').toBeVisible()

    // Slow the refresh's list reads so the loading state lasts long enough
    // to observe. Installed only now, so the seeding and first load above
    // ran at full speed; the duplicate POST itself is not delayed.
    await page.route('**/api/pages**', async (route) => {
      if (route.request().method() === 'GET') {
        await new Promise((resolve) => setTimeout(resolve, 1500))
      }
      await route.continue()
    })

    try {
      // Open the victim and duplicate it from the header menu: the
      // controller's duplicate path ends in refreshPages().
      await waitForRow(page, victim.id)
      await rowById(page, victim.id).click()
      await expect(page.getByTestId('editor-title')).toHaveText(victimTitle)
      await page.getByTestId('editor-actions').click()
      await page.getByTestId('editor-duplicate').click()

      // While the refresh is in flight the tree is still mounted, still
      // expanded, under the loading overlay — not swapped for a bare loader.
      await expect(page.getByTestId('sidebar-loading-overlay')).toBeVisible({
        timeout: 15_000
      })
      await expect(
        rowById(page, parent.id),
        'the parent row stays mounted and expanded during the refresh'
      ).toHaveAttribute('aria-expanded', 'true')

      // And once the refresh lands, the expansion is still there. No
      // test-side scroll reset: the host's reload resyncs the virtualizer
      // to the preserved scroll position (see header), so the parent row
      // materialises in the rendered bottom window and `waitForRow`'s
      // fast path finds it.
      await expect(page.getByTestId('sidebar-loading-overlay')).toHaveCount(0, {
        timeout: 20_000
      })
      await waitForRow(page, parent.id)
      await rowById(page, parent.id).scrollIntoViewIfNeeded()
      await expect(rowById(page, parent.id)).toHaveAttribute('aria-expanded', 'true')
      await expect(
        rowById(page, child.id),
        'the child is still visible after the refresh'
      ).toBeVisible()
    } finally {
      await page.unrouteAll({ behavior: 'wait' })
    }
  })
})
