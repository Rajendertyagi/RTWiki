/**
 * Pure session-tab model for the workspace tab strip.
 *
 * Tabs are an in-session view of open pages: they never own data, they only
 * reference page ids and mirror display fields. All transitions are pure
 * functions so the behaviour is unit-testable without React.
 */

import type { PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { reorderByIds } from '../../util/reorder.js'

export interface OpenTab {
  pageId: string
  title: string
  pageType: PageType
  /** Mirrored per-page identity so the tab shows the same badge as the tree. */
  icon: NoteIcon | null
  color: NoteColor | null
}

export interface CloseTabResult {
  tabs: OpenTab[]
  /** Tab to activate after closing, or null when the last tab closed. */
  activatePageId: string | null
}

export function findTab(tabs: OpenTab[], pageId: string): OpenTab | undefined {
  return tabs.find((tab) => tab.pageId === pageId)
}

/**
 * Opens a page in a tab. Opening an already-open page only activates its
 * existing tab — never a duplicate.
 */
export function openInTabs(
  tabs: OpenTab[],
  page: {
    id: string
    title: string
    pageType: PageType
    icon?: NoteIcon | null
    color?: NoteColor | null
  },
  untitledLabel: string
): OpenTab[] {
  if (findTab(tabs, page.id)) return tabs
  return [
    ...tabs,
    {
      pageId: page.id,
      title: page.title || untitledLabel,
      pageType: page.pageType,
      icon: page.icon ?? null,
      color: page.color ?? null
    }
  ]
}

/**
 * Closes a tab. Closing the active tab activates the nearest sensible
 * neighbour (right first, else left); closing a background tab leaves the
 * active selection untouched. Closing the final tab yields null (Home).
 */
export function closeInTabs(
  tabs: OpenTab[],
  pageId: string,
  activePageId: string | null
): CloseTabResult {
  const index = tabs.findIndex((tab) => tab.pageId === pageId)
  if (index === -1) return { tabs, activatePageId: activePageId }
  const next = tabs.filter((tab) => tab.pageId !== pageId)
  if (next.length === 0) return { tabs: next, activatePageId: null }
  if (activePageId !== pageId) return { tabs: next, activatePageId: activePageId }
  const neighbour = next[Math.min(index, next.length - 1)]
  return { tabs: next, activatePageId: neighbour.pageId }
}

/**
 * Closes every tab whose page is in `ids`, threading the activation through
 * the single-tab `closeInTabs` so bulk Trash lands on exactly the neighbour
 * repeated single closes would: the active tab's right neighbour first,
 * then left, and null (dashboard) when nothing remains. Closing a
 * background tab never disturbs the active one.
 */
export function closeManyInTabs(
  tabs: OpenTab[],
  ids: readonly string[],
  activePageId: string | null
): CloseTabResult {
  let result: CloseTabResult = { tabs, activatePageId: activePageId }
  for (const id of ids) {
    result = closeInTabs(result.tabs, id, result.activatePageId)
  }
  return result
}

/** Renames every tab mirroring the renamed page. */
export function renameInTabs(
  tabs: OpenTab[],
  pageId: string,
  title: string,
  untitledLabel: string
): OpenTab[] {
  return tabs.map((tab) =>
    tab.pageId === pageId ? { ...tab, title: title || untitledLabel } : tab
  )
}

/**
 * Moves the tab at `from` to `to`, leaving the others in order.
 *
 * The single source of truth for tab reordering, shared by the pointer drag and
 * the Ctrl+Arrow keyboard shortcut, so both produce identical results. A no-op
 * that returns the *same array reference* when nothing moves, so React can skip
 * the re-render.
 *
 * Out-of-range indices are ignored rather than throwing: the indices come from
 * measured pointer positions and from key repeat, and a stale one must not be
 * able to corrupt the order.
 */
export function moveInTabs(tabs: OpenTab[], from: number, to: number): OpenTab[] {
  const last = tabs.length - 1
  if (from < 0 || from > last || to < 0 || to > last || from === to) return tabs
  const next = [...tabs]
  const [moved] = next.splice(from, 1)
  if (!moved) return tabs
  next.splice(to, 0, moved)
  return next
}

/**
 * Reorders tabs to match an externally supplied list of ids.
 *
 * A thin wrapper over the shared `reorderByIds`, so the tab strip and the
 * diagram blocks it will join cannot drift apart on the two rules that matter:
 * an id the caller omitted is appended rather than dropped, and an id listed
 * twice does not clone anything.
 */
export function reorderInTabs(tabs: OpenTab[], orderedIds: readonly string[]): OpenTab[] {
  return reorderByIds(tabs, orderedIds, (tab) => tab.pageId)
}
