import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import { z } from 'zod'

/**
 * Bounded client-side record of genuinely opened pages, persisted across
 * restarts via localStorage. Deliberately metadata-only (IDs + timestamps):
 * no schema change, no `updated_at` mutation, dashboard/home never recorded,
 * and virtual HTML subfiles resolve to their parent page by the caller.
 */

const STORAGE_KEY = 'rtwiki.recent-pages'
export const RECENT_PAGES_MAX = 20

export interface RecentPageEntry {
  id: string
  openedAt: number
}

const RecentPageEntrySchema = z.object({
  id: z.string(),
  openedAt: z.number()
})

export function loadRecentPages(): RecentPageEntry[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw) as unknown
    if (!Array.isArray(parsed)) return []
    const entries: RecentPageEntry[] = []
    for (const item of parsed) {
      const checked = RecentPageEntrySchema.safeParse(item)
      if (checked.success) {
        entries.push(checked.data)
      }
    }
    // Newest first; bound enforced on write too, but prune here defensively.
    entries.sort((a, b) => b.openedAt - a.openedAt)
    return entries.slice(0, RECENT_PAGES_MAX)
  } catch {
    return []
  }
}

/** Records an open: moves the page to the top, bounds the list at 20. */
export function recordRecentPage(pageId: string): void {
  if (!pageId) return
  const entries = loadRecentPages().filter((e) => e.id !== pageId)
  entries.unshift({ id: pageId, openedAt: Date.now() })
  saveEntries(entries.slice(0, RECENT_PAGES_MAX))
}

function saveEntries(entries: RecentPageEntry[]): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(entries))
  } catch {
    // Storage unavailable — recents are best-effort.
  }
}

/**
 * Resolves stored IDs against the current living pages, discarding deleted
 * or missing entries, preserving newest-first order.
 */
export function resolveRecentPages<T extends PageSummary>(
  entries: RecentPageEntry[],
  pages: T[]
): T[] {
  const byId = new Map(pages.map((p) => [p.id, p]))
  const out: T[] = []
  const seen = new Set<string>()
  for (const entry of entries) {
    const page = byId.get(entry.id)
    if (page && !seen.has(entry.id)) {
      out.push(page)
      seen.add(entry.id)
    }
  }
  return out
}
