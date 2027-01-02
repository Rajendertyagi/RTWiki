import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * WP-3A React Arborist real-browser & real-Rust-backend audit suite.
 *
 * Exercises the production `<PageTree>` in real Chromium against the live
 * Rust backend (`/api/pages`, `/api/pages/batch-move`, `PATCH /api/pages/:id`)
 * with zero mocked mutation endpoints.
 */

interface SeedPage {
  id: string
  title: string
  version: number
  parentId: string | null
  position: number
}

let seq = 0
function stampTitle(prefix: string): string {
  seq += 1
  return `${prefix}-${Date.now()}-${seq}`
}

async function createPage(
  request: APIRequestContext,
  title: string,
  parentId?: string,
  content = '',
  pageType: 'rich' | 'markdown' = 'rich'
): Promise<SeedPage> {
  const res = await request.post('/api/pages', {
    data: { title, pageType, content, ...(parentId ? { parentId } : {}) }
  })
  expect(res.status(), `createPage(${title}) status`).toBe(201)
  const body = (await res.json()) as { page: SeedPage }
  return body.page
}

async function deletePages(request: APIRequestContext, ids: string[]): Promise<void> {
  for (const id of ids) {
    await request.delete(`/api/pages/${id}`).catch(() => {})
  }
}

async function listPages(request: APIRequestContext): Promise<SeedPage[]> {
  const res = await request.get('/api/pages')
  expect(res.status()).toBe(200)
  const body = (await res.json()) as { pages: SeedPage[] }
  return body.pages
}

function rowById(page: Page, id: string) {
  return page.locator(`[role="treeitem"][data-page-id="${id}"]`)
}

/**
 * Scrolls the Arborist virtualised scroll container until a row mounts in DOM.
 * Uses only public DOM scroll containers — never private library internals.
 */
async function ensureRowVisible(page: Page, pageId: string, timeoutMs = 15_000): Promise<void> {
  const row = rowById(page, pageId)
  if ((await row.count()) > 0) {
    await row.scrollIntoViewIfNeeded()
    return
  }
  const deadline = Date.now() + timeoutMs
  let scrollTop = 0
  while (Date.now() < deadline) {
    if ((await row.count()) > 0) {
      await row.scrollIntoViewIfNeeded()
      return
    }
    const advanced = await page.getByTestId('page-tree').evaluate((host, nextTop) => {
      const scroller = host.querySelector<HTMLElement>('.rtwiki-scroll')
      if (!scroller) return false
      if (scroller.scrollTop >= scroller.scrollHeight - scroller.clientHeight && nextTop > 0) {
        scroller.scrollTop = 0
        return true
      }
      scroller.scrollTop = nextTop
      return true
    }, scrollTop)
    scrollTop += 320
    if (!advanced) {
      await page.waitForTimeout(100)
    } else {
      await page.waitForTimeout(80)
    }
  }
  await expect(row).toBeVisible({ timeout: 2000 })
}

test.describe('WP-3A React Arborist real-browser audit', () => {
  test.beforeEach(async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 840 })
  })

  test('Selection: collapsed-descendant badge survives sibling click and hide-filter reconciles hidden selection', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const parent = await createPage(request, stampTitle('SelParent'))
      const child = await createPage(request, stampTitle('SelChild'), parent.id)
      const sibling = await createPage(request, stampTitle('SelSibling'))
      created.push(child.id, parent.id, sibling.id)

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, parent.id)

      // Expand parent, Ctrl+click child, then collapse parent.
      await rowById(page, parent.id).getByTestId('tree-expander').click()
      await expect(rowById(page, child.id)).toBeVisible()
      await rowById(page, child.id).click({ modifiers: ['Control'] })
      await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '1')

      await rowById(page, parent.id).getByTestId('tree-expander').click()
      await expect(rowById(page, child.id)).toHaveCount(0)
      await expect(rowById(page, parent.id).locator('[data-badge-kind="selection"]')).toHaveText(
        '1'
      )

      // Ctrl+click sibling: collapsed child must remain selected (count = 2) and badge = 1.
      await ensureRowVisible(page, sibling.id)
      await rowById(page, sibling.id).click({ modifiers: ['Control'] })
      await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')
      await expect(rowById(page, parent.id).locator('[data-badge-kind="selection"]')).toHaveText(
        '1'
      )

      // Filter in hide mode: entering filter clears selection per RTWiki contract.
      const searchInput = page.getByRole('textbox', { name: 'Search pages' })
      await searchInput.fill(sibling.title)
      await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '0')
    } finally {
      await deletePages(request, created)
    }
  })

  test('Session restoration & Follow Active: restores expansion on reload without stealing editor focus', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const parent = await createPage(request, stampTitle('NavParent'))
      const child = await createPage(request, stampTitle('NavChild'), parent.id)
      const other = await createPage(request, stampTitle('NavOther'))
      created.push(child.id, parent.id, other.id)

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, parent.id)

      // Expand parent and open child so sessionStorage persists expansion + active tab.
      await rowById(page, parent.id).getByTestId('tree-expander').click()
      await expect(rowById(page, child.id)).toBeVisible()
      await rowById(page, child.id).click()
      await expect(page.getByTestId('editor-title')).toHaveText(child.title, { timeout: 10_000 })

      // Reload the browser: late-arriving seedExpandedIds must restore expansion.
      await page.reload()
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, parent.id)
      await expect(rowById(page, parent.id)).toHaveAttribute('aria-expanded', 'true')
      await expect(rowById(page, child.id)).toBeVisible()

      // Focus the editor title/surface and verify Follow Active does not steal focus.
      const editorTitle = page.getByTestId('editor-title')
      await editorTitle.click()
      const focusInsideTree = await page.evaluate(() => {
        const tree = document.querySelector('[data-testid="page-tree"]')
        return Boolean(tree && document.activeElement && tree.contains(document.activeElement))
      })
      expect(focusInsideTree).toBe(false)
    } finally {
      await deletePages(request, created)
    }
  })

  test('Inline rename: Escape cancels, Enter persists to Rust backend, and stale version triggers 409 conflict', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const target = await createPage(request, stampTitle('RenameTarget'))
      created.push(target.id)

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, target.id)

      // Focus row, press F2, then Escape -> no rename, and DOM focus returns to the row.
      await rowById(page, target.id).click()
      await page.keyboard.press('F2')
      const input = page.getByTestId('tree-rename-input')
      await expect(input).toBeVisible()
      await input.fill('Canceled Rename')
      await page.keyboard.press('Escape')
      await expect(input).toHaveCount(0)
      await expect(rowById(page, target.id).getByTestId('tree-row-title')).toHaveText(target.title)
      await expect
        .poll(() =>
          page.evaluate(() => document.activeElement?.getAttribute('data-page-id') ?? null)
        )
        .toBe(target.id)

      // Immediately press F2 without refocusing, press unchanged Enter -> focus returns to row.
      await page.keyboard.press('F2')
      await expect(input).toBeVisible()
      await page.keyboard.press('Enter')
      await expect(input).toHaveCount(0)
      await expect
        .poll(() =>
          page.evaluate(() => document.activeElement?.getAttribute('data-page-id') ?? null)
        )
        .toBe(target.id)

      // Immediately press F2 without refocusing -> rename -> Enter -> verify persisted in Rust backend.
      const renamedTitle = stampTitle('RenamedOK')
      await page.keyboard.press('F2')
      await expect(input).toBeVisible()
      await input.fill(renamedTitle)
      const saveRespPromise = page.waitForResponse(
        (res) => res.url().includes(`/api/pages/${target.id}`) && res.request().method() === 'PATCH'
      )
      await page.keyboard.press('Enter')
      const saveResp = await saveRespPromise
      expect(saveResp.status()).toBe(200)

      const afterSave = (await listPages(request)).find((p) => p.id === target.id)
      expect(afterSave?.title).toBe(renamedTitle)
      await expect(input).toHaveCount(0)
      await expect
        .poll(() =>
          page.evaluate(() => document.activeElement?.getAttribute('data-page-id') ?? null)
        )
        .toBe(target.id)

      // Start F2 rename (captures current version), externally mutate via API, then submit -> 409 Conflict.
      await rowById(page, target.id).focus()
      await page.keyboard.press('F2')
      await expect(input).toBeVisible()

      const externalTitle = stampTitle('ExternalConcurrent')
      const patchRes = await request.patch(`/api/pages/${target.id}`, {
        data: { title: externalTitle, version: afterSave?.version }
      })
      expect(patchRes.status()).toBe(200)

      await input.fill(stampTitle('StaleOverwriteAttempt'))
      const conflictRespPromise = page.waitForResponse(
        (res) => res.url().includes(`/api/pages/${target.id}`) && res.request().method() === 'PATCH'
      )
      await page.keyboard.press('Enter')
      const conflictResp = await conflictRespPromise
      expect(conflictResp.status()).toBe(409)

      // Backend must still hold the external concurrent edit, not the stale overwrite,
      // and focus must return to the tree row after the failed rename closes edit mode.
      const afterConflict = (await listPages(request)).find((p) => p.id === target.id)
      expect(afterConflict?.title).toBe(externalTitle)
      await expect(input).toHaveCount(0)
      await expect(rowById(page, target.id).getByTestId('tree-row-title')).toHaveText(externalTitle)
      await expect
        .poll(() =>
          page.evaluate(() => document.activeElement?.getAttribute('data-page-id') ?? null)
        )
        .toBe(target.id)
    } finally {
      await deletePages(request, created)
    }
  })

  test('Layout geometry: official 100% sizing, zero horizontal overflow at narrow width, density switching, and floating settings trigger', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const longTitle = stampTitle(
        'VeryLongPageTitleThatMustTruncateCleanlyWithEllipsisAtNarrowSidebarWidth'
      )
      const p = await createPage(request, longTitle)
      created.push(p.id)

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, p.id)

      const metrics = await page.evaluate((pageId) => {
        const host = document.querySelector<HTMLElement>('[data-testid="page-tree"]')
        const scroller = host?.querySelector<HTMLElement>('.rtwiki-scroll')
        const row = document.querySelector<HTMLElement>(
          `[role="treeitem"][data-page-id="${pageId}"]`
        )
        const titleEl = row?.querySelector<HTMLElement>('[data-testid="tree-row-title"]')
        const trigger = document.querySelector<HTMLElement>('[data-testid="tree-settings"]')
        return {
          hostHeight: host?.getBoundingClientRect().height ?? 0,
          hostWidth: host?.getBoundingClientRect().width ?? 0,
          scrollerScrollWidth: scroller?.scrollWidth ?? 0,
          scrollerClientWidth: scroller?.clientWidth ?? 0,
          scrollerOverflowX: scroller ? getComputedStyle(scroller).overflowX : '',
          rowWidth: row?.getBoundingClientRect().width ?? 0,
          rowHeightRelaxed: row?.getBoundingClientRect().height ?? 0,
          titleOverflow: titleEl ? getComputedStyle(titleEl).textOverflow : '',
          triggerVisible: Boolean(trigger && trigger.getBoundingClientRect().width > 0)
        }
      }, p.id)

      expect(metrics.hostHeight).toBeGreaterThan(200)
      expect(metrics.hostWidth).toBeGreaterThan(100)
      expect(metrics.scrollerScrollWidth).toBeLessThanOrEqual(metrics.scrollerClientWidth + 1)
      expect(metrics.rowWidth).toBeLessThanOrEqual(metrics.hostWidth + 1)
      expect(metrics.titleOverflow).toBe('ellipsis')
      expect(metrics.triggerVisible).toBe(true)

      // Verify floating settings clearance: Arborist's ListInnerElement adds paddingBottom (44px)
      // to inner.style.height rather than CSS padding-bottom, reserving space below the last row.
      const clearance = await page.evaluate(() => {
        const trigger = document.querySelector<HTMLElement>('[data-testid="tree-settings"]')
        const scroller = document.querySelector<HTMLElement>(
          '[data-testid="page-tree"] .rtwiki-scroll'
        )
        const inner = scroller?.firstElementChild as HTMLElement | null
        const triggerHeight = trigger?.getBoundingClientRect().height ?? 0
        if (!inner) return { triggerHeight, reservedBottomClearance: 0 }
        const innerRect = inner.getBoundingClientRect()
        let maxRowBottom = 0
        for (const child of Array.from(inner.children)) {
          const bottom = child.getBoundingClientRect().bottom - innerRect.top
          if (bottom > maxRowBottom) maxRowBottom = bottom
        }
        return {
          triggerHeight,
          reservedBottomClearance: Math.round(innerRect.height - maxRowBottom)
        }
      })
      expect(clearance.triggerHeight).toBeGreaterThan(0)
      expect(clearance.reservedBottomClearance).toBeGreaterThanOrEqual(clearance.triggerHeight)

      // Verify dynamic viewport resizing updates Arborist's official 100% height cleanly without overflow.
      const originalViewport = page.viewportSize()
      await page.setViewportSize({ width: 960, height: 540 })
      await page.waitForTimeout(150)
      const resizedMetrics = await page.evaluate(() => {
        const host = document.querySelector<HTMLElement>('[data-testid="page-tree"]')
        const scroller = host?.querySelector<HTMLElement>('.rtwiki-scroll')
        return {
          hostHeight: host?.getBoundingClientRect().height ?? 0,
          scrollerScrollWidth: scroller?.scrollWidth ?? 0,
          scrollerClientWidth: scroller?.clientWidth ?? 0
        }
      })
      expect(resizedMetrics.hostHeight).toBeGreaterThan(100)
      expect(resizedMetrics.hostHeight).toBeLessThan(metrics.hostHeight)
      expect(resizedMetrics.scrollerScrollWidth).toBeLessThanOrEqual(
        resizedMetrics.scrollerClientWidth + 1
      )
      if (originalViewport) {
        await page.setViewportSize(originalViewport)
      }

      // Open floating settings popover and switch density to dense; row height must shrink.
      await page.getByTestId('tree-settings').click()
      await page.getByTestId('tree-density-control').getByText('Dense', { exact: true }).click()
      await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'dense')
      const denseHeight = await rowById(page, p.id).evaluate(
        (el) => el.getBoundingClientRect().height
      )
      expect(denseHeight).toBeLessThan(metrics.rowHeightRelaxed)
      // Restore relaxed density so shared user prefs stay clean.
      await page.getByTestId('tree-density-control').getByText('Relaxed', { exact: true }).click()
    } finally {
      await deletePages(request, created)
    }
  })

  test('Prefetch measurement: 150ms intent delay, cache reuse, additional HTTP requests and retained payload bytes', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const pages: SeedPage[] = []
      for (let i = 0; i < 4; i++) {
        const p = await createPage(request, stampTitle(`PrefetchItem${i}`), undefined, '', 'rich')
        pages.push(p)
        created.push(p.id)
      }

      const prefetchRequests: Array<{ id: string; bytes: number }> = []
      const trackedIds = new Set(pages.map((p) => p.id))
      page.on('response', async (res) => {
        if (res.request().method() !== 'GET') return
        const m = res.url().match(/\/api\/pages\/([^/?#]+)$/)
        if (!m) return
        const id = m[1]
        if (!trackedIds.has(id)) return
        const buf = await res.body().catch(() => Buffer.alloc(0))
        prefetchRequests.push({ id, bytes: buf.byteLength })
      })

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      for (const p of pages) {
        await ensureRowVisible(page, p.id)
      }

      // 1. Brief hover (< 150ms) on page[0] then move to root entry -> 0 prefetch requests.
      await rowById(page, pages[0].id).hover()
      await page.waitForTimeout(50)
      await page.getByTestId('tree-root-entry').hover()
      await page.waitForTimeout(250)
      expect(prefetchRequests.filter((r) => r.id === pages[0].id).length).toBe(0)

      const heapBeforeBytes = await page.evaluate(() => {
        const perf = performance as Performance & {
          memory?: { usedJSHeapSize: number }
        }
        return perf.memory?.usedJSHeapSize ?? null
      })

      // 2. Sustained hover (> 150ms) on each of the 4 pages -> 1 request per page.
      for (const p of pages) {
        await rowById(page, p.id).hover()
        await page.waitForTimeout(300)
      }
      await page.waitForTimeout(200)
      const countAfterFirstPass = prefetchRequests.length
      expect(countAfterFirstPass).toBe(4)

      // 3. Re-hovering already prefetched pages within staleTime -> 0 extra HTTP requests.
      for (const p of pages) {
        await rowById(page, p.id).hover()
        await page.waitForTimeout(220)
      }
      expect(prefetchRequests.length).toBe(countAfterFirstPass)

      const heapAfterBytes = await page.evaluate(() => {
        const perf = performance as Performance & {
          memory?: { usedJSHeapSize: number }
        }
        return perf.memory?.usedJSHeapSize ?? null
      })

      const totalRetainedPayloadBytes = prefetchRequests.reduce((sum, r) => sum + r.bytes, 0)
      const distinctCachedEntries = new Set(prefetchRequests.map((r) => r.id)).size
      const jsHeapDeltaBytes =
        heapBeforeBytes !== null && heapAfterBytes !== null
          ? heapAfterBytes - heapBeforeBytes
          : null
      console.log(
        `[WP-3A Prefetch Measurement] pagesHovered=4 briefHoverRequests=0 sustainedRequests=${countAfterFirstPass} rehoverExtraRequests=${prefetchRequests.length - countAfterFirstPass} cachedEntries=${distinctCachedEntries} serializedPayloadBytes=${totalRetainedPayloadBytes} avgSerializedPayloadBytes=${Math.round(totalRetainedPayloadBytes / countAfterFirstPass)} jsHeapBeforeBytes=${heapBeforeBytes ?? 'unavailable'} jsHeapAfterBytes=${heapAfterBytes ?? 'unavailable'} jsHeapDeltaBytes=${jsHeapDeltaBytes ?? 'unavailable'}`
      )
    } finally {
      await deletePages(request, created)
    }
  })

  test('Drag and drop: multi-row drag of B and C to end of A..E persists A, D, E, B, C in Rust backend', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const container = await createPage(request, stampTitle('DndRoot'))
      const a = await createPage(request, stampTitle('RowA'), container.id)
      const b = await createPage(request, stampTitle('RowB'), container.id)
      const c = await createPage(request, stampTitle('RowC'), container.id)
      const d = await createPage(request, stampTitle('RowD'), container.id)
      const e = await createPage(request, stampTitle('RowE'), container.id)
      created.push(a.id, b.id, c.id, d.id, e.id, container.id)

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, container.id)
      await rowById(page, container.id).getByTestId('tree-expander').click()
      await expect(rowById(page, e.id)).toBeVisible()

      // Select B and C via Ctrl+Click.
      await rowById(page, b.id).click({ modifiers: ['Control'] })
      await rowById(page, c.id).click({ modifiers: ['Control'] })
      await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')

      // Drag B down to the bottom edge of E to drop after E.
      const bBox = await rowById(page, b.id).boundingBox()
      const eBox = await rowById(page, e.id).boundingBox()
      expect(bBox).not.toBeNull()
      expect(eBox).not.toBeNull()
      if (!bBox || !eBox) return

      const batchMovePromise = page.waitForResponse(
        (res) => res.url().includes('/api/pages/batch-move') && res.request().method() === 'POST'
      )

      await page.mouse.move(bBox.x + bBox.width / 2, bBox.y + bBox.height / 2)
      await page.mouse.down()
      // Move past dnd-kit's 8px activation distance in steps.
      await page.mouse.move(eBox.x + eBox.width / 2, eBox.y + eBox.height - 2, { steps: 14 })
      await page.waitForTimeout(80)
      await page.mouse.up()

      const moveRes = await batchMovePromise
      expect(moveRes.status()).toBe(200)

      // Verify exact sibling order persisted in the real Rust backend: A, D, E, B, C.
      const children = (await listPages(request))
        .filter((p) => p.parentId === container.id)
        .sort((x, y) => x.position - y.position)
        .map((p) => p.id)
      expect(children).toEqual([a.id, d.id, e.id, b.id, c.id])
    } finally {
      await deletePages(request, created)
    }
  })

  test('Keyboard outdent: parent + child selection uses explicit batch mode and promotes both to root in Rust backend', async ({
    page,
    request
  }) => {
    const created: string[] = []
    try {
      const root = await createPage(request, stampTitle('OutdentRoot'))
      const parent = await createPage(request, stampTitle('OutdentParent'), root.id)
      const child = await createPage(request, stampTitle('OutdentChild'), parent.id)
      created.push(child.id, parent.id, root.id)

      await page.goto('/')
      await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
      await ensureRowVisible(page, root.id)
      await rowById(page, root.id).getByTestId('tree-expander').click()
      await expect(rowById(page, parent.id)).toBeVisible()
      await rowById(page, parent.id).getByTestId('tree-expander').click()
      await expect(rowById(page, child.id)).toBeVisible()

      // Select both Parent and Child via Ctrl+Click.
      await rowById(page, parent.id).click({ modifiers: ['Control'] })
      await rowById(page, child.id).click({ modifiers: ['Control'] })
      await expect(page.getByTestId('page-tree')).toHaveAttribute('data-selected-count', '2')

      const batchMovePromise = page.waitForResponse(
        (res) => res.url().includes('/api/pages/batch-move') && res.request().method() === 'POST'
      )

      await rowById(page, child.id).focus()
      await page.keyboard.press('Control+ArrowLeft')

      const moveRes = await batchMovePromise
      expect(moveRes.status()).toBe(200)
      const reqBody = moveRes.request().postDataJSON() as {
        preserveSubtrees?: boolean
        moves: Array<{ id: string; newParentId: string | null }>
      }
      expect(reqBody.preserveSubtrees).toBe(false)
      expect(reqBody.moves.map((m) => m.id)).toEqual([parent.id, child.id])

      const resBody = (await moveRes.json()) as { movedIds: string[]; total: number }
      expect(resBody).toEqual({ movedIds: [parent.id, child.id], total: 2 })

      // Verify both Parent and Child are now root siblings in the real Rust backend.
      const allPages = await listPages(request)
      const parentAfter = allPages.find((p) => p.id === parent.id)
      const childAfter = allPages.find((p) => p.id === child.id)
      expect(parentAfter?.parentId).toBeNull()
      expect(childAfter?.parentId).toBeNull()
      expect((parentAfter?.position ?? -1) < (childAfter?.position ?? -1)).toBe(true)
    } finally {
      await deletePages(request, created)
    }
  })
})
