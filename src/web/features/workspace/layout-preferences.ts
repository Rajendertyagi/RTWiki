import { LAYOUT } from '../../config/index.js'

/**
 * Versioned browser preference store for shell pane geometry (Slice 2).
 *
 * Stores ONLY explicit user layout choices: pane widths, collapse flags,
 * theme preset, and sidebar-tree display choices (follow-active, density,
 * sort order, backlink counts — the latter three reserved by the tree
 * upgrade plan for Phases 12/14/15 and parsed/round-tripped here from the
 * start so later phases only add controls, not storage). Never tabs, page
 * IDs, note content, database data, or temporary responsive state —
 * document/session restoration stays in workspace-session.ts. The version
 * is part of the storage key, so a future schema change starts from
 * defaults instead of misreading old values. Unavailable storage (privacy
 * modes) degrades to session-only preferences.
 */

export const LAYOUT_PREFS_KEY = 'rtwiki.layout.preferences.v1'

export type ThemePreset = 'catppuccin' | 'nord' | 'dark' | 'light'

/** Tree row density (plan Phase 14). Reserved here; consumed by Phase 14. */
export type TreeDensity = 'relaxed' | 'dense'

/**
 * Tree sibling display sort (plan Phase 12): the persisted global sort.
 * Per-branch overrides are session-only React state, never stored here (Q14).
 */
export type TreeSort = 'manual' | 'title-asc' | 'title-desc' | 'updated' | 'created'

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
  /** Reserved for plan Phase 14 (density toggle in the tree settings popover). */
  treeDensity: TreeDensity
  /** Reserved for plan Phase 15 (backlink count pill). Default off (Q16). */
  showBacklinkCounts: boolean
  /** Global tree display sort (plan Phase 12 switcher in the tree settings popover). */
  treeSort: TreeSort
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
    treeSort: 'manual'
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null
}

function clampPrefWidth(value: unknown, min: number, max: number, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return Math.min(Math.max(value, min), max)
}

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
    const parsed: unknown = JSON.parse(raw)
    if (!isRecord(parsed)) return fallback
    const presetRaw = parsed.themePreset
    const themePreset: ThemePreset =
      presetRaw === 'nord' ||
      presetRaw === 'dark' ||
      presetRaw === 'light' ||
      presetRaw === 'catppuccin'
        ? presetRaw
        : fallback.themePreset
    const densityRaw = parsed.treeDensity
    const treeDensity: TreeDensity =
      densityRaw === 'dense' || densityRaw === 'relaxed' ? densityRaw : fallback.treeDensity
    const sortRaw = parsed.treeSort
    const treeSort: TreeSort =
      sortRaw === 'manual' ||
      sortRaw === 'title-asc' ||
      sortRaw === 'title-desc' ||
      sortRaw === 'updated' ||
      sortRaw === 'created'
        ? sortRaw
        : fallback.treeSort
    return {
      treeWidth: clampPrefWidth(
        parsed.treeWidth,
        LAYOUT.treePaneMinWidth,
        LAYOUT.treePaneMaxWidth,
        fallback.treeWidth
      ),
      rightSidebarWidth: clampPrefWidth(
        parsed.rightSidebarWidth,
        LAYOUT.rightSidebarMinWidth,
        LAYOUT.rightSidebarMaxWidth,
        fallback.rightSidebarWidth
      ),
      treeCollapsed: parsed.treeCollapsed === true,
      rightSidebarCollapsed: parsed.rightSidebarCollapsed === true,
      themePreset,
      // Default true: only an explicit stored `false` disables follow-active,
      // so stores written before this field existed keep today's behaviour.
      followActiveTree: parsed.followActiveTree !== false,
      treeDensity,
      showBacklinkCounts: parsed.showBacklinkCounts === true,
      treeSort
    }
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
