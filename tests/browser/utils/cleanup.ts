import type { APIRequestContext } from '@playwright/test'

/**
 * Removes leftover 'Untitled' pages from the shared dev database.
 *
 * Creation-menu tests intentionally produce them; other suites fill dialog
 * fields via getByLabel('Title'), which substring-matches every tree row
 * labelled "Open Untitled" / "Actions for Untitled". The list endpoint is
 * paginated, so this loops bounded windows until a sweep removes nothing.
 */
export async function purgeUntitledPages(request: APIRequestContext): Promise<void> {
  // MAX_PAGE_LIMIT is 100; a larger value is rejected with 400. Each sweep
  // paginates through *every* page (collecting first, deleting after, so
  // offsets do not shift mid-scan) — checking only the first window would
  // miss Untitled pages buried past row 100 and return as if none existed.
  // Sweeps repeat until a full scan finds nothing, bounded at 50 with the
  // progress check that a sweep with no targets is the exit condition.
  const PAGE_SIZE = 100
  for (let sweep = 0; sweep < 50; sweep++) {
    const targets: string[] = []
    for (let offset = 0; ; offset += PAGE_SIZE) {
      const res = await request.get(`/api/pages?limit=${PAGE_SIZE}&offset=${offset}`)
      const list = (await res.json()) as { pages: Array<{ id: string; title: string }> }
      for (const page of list.pages) {
        if (page.title === 'Untitled') targets.push(page.id)
      }
      if (list.pages.length < PAGE_SIZE) break
    }
    if (targets.length === 0) return
    for (const id of targets) {
      await request.delete(`/api/pages/${id}`)
    }
  }
}

/**
 * Removes every page from the shared dev database.
 *
 * ## Why a spec would need this
 *
 * The suite shares one long-lived database and a full run accumulates well over a
 * thousand pages. The sidebar tree is virtualised, so a spec that must interact
 * with a *tree row* — expanding it, right-clicking it, renaming it with F2 —
 * cannot reach a page that is buried hundreds of rows down: the row is not in the
 * DOM, and scrolling for it does not reliably reach it.
 *
 * Specs that only need to *open* a page should not use this. They should use
 * `openPageViaFinder`, which finds a page at any database size. This is for the
 * specs whose subject is the tree itself.
 *
 * Safe under `workers: 1`: a file's `beforeAll` runs after the previous file has
 * finished, so a spec that seeds its own pages is unaffected.
 */
export async function purgeAllPages(request: APIRequestContext): Promise<void> {
  for (let sweep = 0; sweep < 200; sweep++) {
    // MAX_PAGE_LIMIT is 100; a larger value is rejected with 400. The outer
    // sweep loop handles pagination, so a bounded window is sufficient.
    const res = await request.get('/api/pages?limit=100')
    const list = (await res.json()) as { pages: Array<{ id: string }> }
    if (list.pages.length === 0) return
    for (const page of list.pages) {
      await request.delete(`/api/pages/${page.id}`)
    }
  }
}
