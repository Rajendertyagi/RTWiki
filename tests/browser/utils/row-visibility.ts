import type { Page } from '@playwright/test'

/**
 * Wait until a tree row materialises in the DOM, scrolling the virtualised
 * tree container progressively if needed.
 *
 * Wunderbaum renders only the rows that sit inside the viewport (plus a small
 * overscan). Rows outside never exist as DOM nodes, so a plain
 * `locator.waitFor()` hangs until the test-timeout. This helper scrolls the
 * tree container in large increments, yielding briefly after each step so the
 * virtualiser can attach the new rows, then retries until the target is found
 * or we have scrolled past the full document height.
 *
 * @param page       Playwright page handle.
 * @param pageId     UUID of the page row to wait for.
 * @param timeoutMs   Maximum total time to spend scrolling (default 20 s).
 */
export async function waitForRow(page: Page, pageId: string, timeoutMs = 20_000): Promise<void> {
  const selector = `[role="treeitem"][data-page-id="${pageId}"]`
  const row = page.locator(selector)
  const tree = page.getByTestId('page-tree')

  // Fast path: row is already in the DOM.
  try {
    await row.waitFor({ timeout: Math.min(timeoutMs, 1500) })
    return
  } catch {
    // Not yet visible — use Wunderbaum's supported API to scroll the node into view.
  }

  const deadline = Date.now() + timeoutMs

  while (Date.now() < deadline) {
    try {
      await tree.evaluate(async (el: HTMLElement, id: string) => {
        interface WbNodeApi {
          scrollIntoView?: () => Promise<void> | void
        }
        interface WbTreeApi {
          findKey?: (key: string) => WbNodeApi | null
        }
        const host = el as HTMLElement & { _wb_tree?: WbTreeApi }
        const wbInner = el.querySelector('.wunderbaum') as
          | (HTMLElement & { _wb_tree?: WbTreeApi })
          | null
        const wbTree = host._wb_tree ?? wbInner?._wb_tree
        const node = wbTree?.findKey?.(id)
        if (node?.scrollIntoView) {
          try {
            await node.scrollIntoView()
          } catch {
            // Ignore scrollIntoView rejection when a collapsed ancestor hides the node.
          }
        }
      }, pageId)
    } catch {
      // Page may have been closed during reload — give up gracefully.
      return
    }

    try {
      await row.waitFor({ timeout: Math.min(1000, Math.max(100, deadline - Date.now())) })
      return
    } catch {
      // Keep waiting while tree data finishes loading or virtualizer renders.
    }
  }

  // Final diagnostic: tell the user exactly what we found.
  const count = await row.count()
  const totalRows = await page.locator('[role="treeitem"][data-page-id]').count()
  const label = `page[${pageId}]`
  throw new Error(
    `Tree row ${label} did not materialize after ${timeoutMs} ms of scrolling. ` +
      `DOM row count = ${count}, total tree rows = ${totalRows}. ` +
      `The page may not exist, or the tree API returned no results.`
  )
}

/** Convenience wrapper for page rows. */
export async function scrollToPageRow(
  page: Page,
  pageId: string,
  timeoutMs = 20_000
): Promise<void> {
  await waitForRow(page, pageId, timeoutMs)
}
