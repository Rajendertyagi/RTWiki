import { z } from 'zod'
import { LAYOUT } from '../../config/index.js'

/**
 * Versioned browser preference store for shell pane geometry (Slice 2).
 *
 * Stores ONLY explicit user layout choices: pane widths, collapse flags,
 * theme preset, and sidebar-tree display choices (follow-active, density,
 * sort order, backlink counts — parsed/round-tripped here from the start
 * of the tree upgrade plan so its phases only add controls, not storage).
 * Never tabs, page
 * IDs, note content, database data, or temporary responsive state —
 * document/session restoration stays in workspace-session.ts. The version
 * is part of the storage key, so a future schema change starts from
 * defaults instead of misreading old values. Unavailable storage (privacy
 * modes) degrades to session-only preferences.
 */

export const LAYOUT_PREFS_KEY = 'rtwiki.layout.preferences.v1'

export type ThemePreset = 'catppuccin' | 'nord' | 'dark' | 'light'

/** Tree row density (plan Phase 14): relaxed (default) or dense rows. */
export type TreeDensity = 'relaxed' | 'dense'

/**
 * Tree sibling display sort (plan Phase 12): the persisted global sort.
 * Per-branch overrides are session-only React state, never stored here (Q14).
 */
export type TreeSort = 'manual' | 'title-asc' | 'title-desc' | 'updated' | 'created'

/** Tree filter display mode: hide non-matching branches or dim non-matches in place. */
export type TreeFilterMode = 'hide' | 'dim'

export interface LayoutPreferences {
  treeWidth: number
  rightSidebarWidth: number
  treeCollapsed: boolean
  rightSidebarCollapsed: boolean
  themePreset: ThemePreset
  /**
   * When true (default), navigating to a page scrolls/expands the tree to
   * reveal it. When false, navigation only restyles the active row; the
   * tree viewport and expansion stay put until the user locates explicitly.
   */
  followActiveTree: boolean
  /** Row density (plan Phase 14 density toggle in the tree settings popover). */
  treeDensity: TreeDensity
  /** Backlink/reference count pill on tree rows (plan Phase 15). Default off (Q16). */
  showBacklinkCounts: boolean
  /** Global tree display sort (plan Phase 12 switcher in the tree settings popover). */
  treeSort: TreeSort
  /** Vertical indent guide lines on nested tree rows. Default on. */
  showTreeGuides: boolean
  /** Sidebar tree filter display mode ('hide' or 'dim'). Default 'hide'. */
  treeFilterMode: TreeFilterMode
}

export function defaultLayoutPreferences(): LayoutPreferences {
  return {
    treeWidth: LAYOUT.treePaneWidth,
    rightSidebarWidth: LAYOUT.rightSidebarWidth,
    treeCollapsed: false,
    rightSidebarCollapsed: false,
    themePreset: 'catppuccin',
    followActiveTree: true,
    treeDensity: 'relaxed',
    showBacklinkCounts: false,
    treeSort: 'manual',
    showTreeGuides: true,
    treeFilterMode: 'hide'
  }
}

const ThemePresetSchema = z.enum(['catppuccin', 'nord', 'dark', 'light'])
const TreeDensitySchema = z.enum(['relaxed', 'dense'])
const TreeSortSchema = z.enum(['manual', 'title-asc', 'title-desc', 'updated', 'created'])
const TreeFilterModeSchema = z.enum(['hide', 'dim'])

const LayoutPreferencesSchema = z.object({
  treeWidth: z
    .number()
    .finite()
    .transform((value) =>
      Math.min(Math.max(value, LAYOUT.treePaneMinWidth), LAYOUT.treePaneMaxWidth)
    )
    .catch(LAYOUT.treePaneWidth),
  rightSidebarWidth: z
    .number()
    .finite()
    .transform((value) =>
      Math.min(Math.max(value, LAYOUT.rightSidebarMinWidth), LAYOUT.rightSidebarMaxWidth)
    )
    .catch(LAYOUT.rightSidebarWidth),
  treeCollapsed: z.boolean().catch(false),
  rightSidebarCollapsed: z.boolean().catch(false),
  themePreset: ThemePresetSchema.catch('catppuccin'),
  // Default true: only an explicit stored `false` disables follow-active,
  // so stores written before this field existed keep today's behaviour.
  followActiveTree: z.boolean().catch(true),
  treeDensity: TreeDensitySchema.catch('relaxed'),
  showBacklinkCounts: z.boolean().catch(false),
  treeSort: TreeSortSchema.catch('manual'),
  showTreeGuides: z.boolean().catch(true),
  treeFilterMode: TreeFilterModeSchema.catch('hide')
})

function readStorage(): string | null {
  try {
    if (typeof window === 'undefined' || !window.localStorage) return null
    return window.localStorage.getItem(LAYOUT_PREFS_KEY)
  } catch {
    return null
  }
}

export function loadLayoutPreferences(): LayoutPreferences {
  const fallback = defaultLayoutPreferences()
  try {
    const raw = readStorage()
    if (!raw) return fallback
    const parsed = LayoutPreferencesSchema.safeParse(JSON.parse(raw))
    return parsed.success ? parsed.data : fallback
  } catch {
    return fallback
  }
}

export function saveLayoutPreferences(prefs: LayoutPreferences): void {
  try {
    if (typeof window === 'undefined' || !window.localStorage) return
    window.localStorage.setItem(LAYOUT_PREFS_KEY, JSON.stringify(prefs))
  } catch {
    // Privacy modes can throw on access; preferences stay session-only.
  }
}

/**
 * Clears the persisted preference store and returns the defaults. Used by the
 * Settings > Layout reset action; the caller re-applies the returned defaults
 * to the live shell. Never touches tabs, page data or session state.
 */
export function resetLayoutPreferences(): LayoutPreferences {
  try {
    if (typeof window !== 'undefined' && window.localStorage) {
      window.localStorage.removeItem(LAYOUT_PREFS_KEY)
    }
  } catch {
    // Privacy modes can throw on access; the in-memory reset still applies.
  }
  return defaultLayoutPreferences()
}
