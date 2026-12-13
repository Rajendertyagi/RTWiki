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

      // And once the refresh lands, the expansion is still there.
      await expect(page.getByTestId('sidebar-loading-overlay')).toHaveCount(0, {
        timeout: 20_000
      })
      // The parent row may no longer exist in the DOM at this point, and that
      // is virtualisation, not collapsed expansion. Measured with a tree
      // deep enough to virtualise (120 seeded pages): the reload retains the
      // container's scrollTop (at its maximum, 3360 of 3968) while the
      // virtualiser re-renders its first window, so the parent row is simply
      // not materialised — and `waitForRow` alone cannot recover it, because
      // it only scrolls down and scrolling down from the maximum is a no-op
      // that never re-renders the parent's window. Resetting scrollTop to 0
      // resynchronises the virtualiser (a real scroll event), after which
      // `waitForRow`'s progressive downward scroll materialises the row
      // again. The assertion below is unchanged: expansion is tree-model
      // state, and it must still read `true` once the row exists.
      await page.evaluate(() => {
        const tree = document.querySelector('[data-testid="page-tree"]') as HTMLElement | null
        const wb = tree?.querySelector('.wunderbaum') as HTMLElement | null
        if (wb) {
          wb.scrollTop = 0
        } else if (tree) {
          tree.scrollTop = 0
        }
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
