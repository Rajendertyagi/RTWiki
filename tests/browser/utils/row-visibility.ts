import type { Page } from '@playwright/test'

/**
 * Wait until a tree row materialises in the DOM, scrolling the virtualised
 * tree container progressively if needed.
 *
 * React Arborist renders only the rows that sit inside the viewport (plus a small
 * overscan). Rows outside never exist as DOM nodes, so a plain
 * `locator.waitFor()` hangs until the test-timeout. This helper scrolls the
 * tree's `.rtwiki-scroll` container in viewport-sized steps, yielding briefly
 * after each step so the virtualiser can attach the new rows, then retries until
 * the target is found or we have scanned the full scroll height.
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
    await row.waitFor({ timeout: Math.min(timeoutMs, 1000) })
    return
  } catch {
    // Not yet visible — progressively scroll the Arborist viewport to materialize it.
  }

  const deadline = Date.now() + timeoutMs
  let nextTop: number | null = null

  while (Date.now() < deadline) {
    try {
      const scan: { next: number; maxTop: number } = await tree.evaluate(
        (el: HTMLElement, targetTop: number | null) => {
          const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
          const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight)
          const step = Math.max(200, Math.floor(scroller.clientHeight * 0.75))
          const current = targetTop === null ? scroller.scrollTop + step : targetTop
          const clamped = Math.min(current, maxTop)
          scroller.scrollTop = clamped
          const next = clamped >= maxTop ? 0 : clamped + step
          return { next, maxTop }
        },
        nextTop
      )
      nextTop = scan.next
    } catch {
      // Page may have been closed during reload — give up gracefully.
      return
    }

    try {
      await row.waitFor({ timeout: Math.min(150, Math.max(50, deadline - Date.now())) })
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
