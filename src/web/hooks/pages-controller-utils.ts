import type { Page } from '@rtwiki/shared/contracts/pages'

/**
 * Pure helper: find the page to select after deleting a page.
 *
 * If the deleted page was the selected page, the caller should select null
 * (return to dashboard). If a different page was selected, keep it.
 */
export function findSelectionAfterDeletion(
  selectedPage: Page | null,
  deletedId: string
): Page | null {
  if (!selectedPage) return null
  if (selectedPage.id === deletedId) return null
  return selectedPage
}

/**
 * Pure helper: sync the selected page with the latest pages list.
 *
 * Returns the updated selected page, or null if it was removed.
 */
export function syncSelectionWithPages(selectedPage: Page | null, pages: Page[]): Page | null {
  if (!selectedPage) return null
  const found = pages.find((p) => p.id === selectedPage.id) ?? null
  return found
}

/**
 * Pure helper: find a page by ID in the pages list.
 */
export function findPageById(pages: Page[], id: string): Page | null {
  return pages.find((p) => p.id === id) ?? null
}

/**
 * Pure helper: filter pages by search query (title match, case-insensitive).
 */
export function filterPagesByQuery(pages: Page[], query: string): Page[] {
  const trimmed = query.trim().toLowerCase()
  if (!trimmed) return pages
  return pages.filter((p) => p.title.toLowerCase().includes(trimmed))
}

/**
 * Pure helper: ancestor IDs that must be expanded so every match of a local
 * sidebar title filter is visible in the tree.
 *
 * Returns only ancestors on paths from matching pages to roots. A matching page
 * that is not an ancestor of another match is not included. The walk is
 * cycle-guarded and stops at a missing parent, so a malformed hierarchy cannot
 * hang the render. An empty or whitespace-only query returns an empty set.
 */
export function filterAncestorIds(pages: Page[], query: string): ReadonlySet<string> {
  const trimmed = query.trim()
  if (!trimmed) return new Set<string>()

  const matches = filterPagesByQuery(pages, trimmed)
  if (matches.length === 0) return new Set<string>()

  const byId = new Map(pages.map((page) => [page.id, page]))
  const ancestorIds = new Set<string>()

  for (const match of matches) {
    const seen = new Set<string>([match.id])
    let parentId = match.parentId
    while (parentId !== null) {
      if (seen.has(parentId)) break
      seen.add(parentId)
      const parent = byId.get(parentId)
      if (!parent) break
      ancestorIds.add(parent.id)
      parentId = parent.parentId
    }
  }

  return ancestorIds
}

/**
 * Pure helper: the pages the sidebar tree should render for a local title
 * filter.
 *
 * A matching page is shown together with its whole ancestor path, so a deeply
 * nested result stays reachable instead of appearing as an orphan. The input
 * collection is never mutated or reordered: the result is a filtered view of
 * `pages` in its original order, and the controller's `allPages` stays intact
 * for hierarchy, drag-and-drop index math, Quick Finder and every other
 * consumer.
 *
 * The ancestor walk is cycle-guarded and stops at a missing parent, so a
 * malformed hierarchy cannot hang the render.
 */
export function visiblePagesForTree(pages: Page[], query: string): Page[] {
  const trimmed = query.trim()
  if (!trimmed) return pages

  const matches = filterPagesByQuery(pages, trimmed)
  if (matches.length === 0) return []

  const byId = new Map(pages.map((page) => [page.id, page]))
  const visibleIds = new Set<string>()

  for (const match of matches) {
    visibleIds.add(match.id)
    const seen = new Set<string>([match.id])
    let parentId = match.parentId
    while (parentId !== null) {
      if (seen.has(parentId)) break
      seen.add(parentId)
      const parent = byId.get(parentId)
      if (!parent) break
      visibleIds.add(parent.id)
      parentId = parent.parentId
    }
  }

  return pages.filter((page) => visibleIds.has(page.id))
}
