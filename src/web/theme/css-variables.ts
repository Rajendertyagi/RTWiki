import { LAYOUT, MOTION, Z_INDEX } from '../config/index.js'
import { resolvePrimaryFilledHex, resolveThemeSurfaces, type ThemeSurfaceInput } from './tokens.js'

/**
 * Server-safe CSS variable construction (ADR-054 decision 5).
 *
 * This module deliberately imports only config and token definitions — never
 * the registry (which uses Vite's import.meta.glob) or Mantine runtime code.
 * The server pre-paint bootstrap calls `buildPrePaintSurfaceVariables`
 * directly; the client resolver spreads Mantine's default resolver output
 * merged with the same function, so first paint and hydrated paint agree.
 */
export interface ThemeCssVariables {
  variables: Record<string, string>
  light: Record<string, string>
  dark: Record<string, string>
}

/** The narrow theme shape both callers can supply (parsed definition or AppTheme). */
export interface ThemeCssVariablesInput extends ThemeSurfaceInput {
  id?: string
  primaryColor?: string
  primaryShade?: number | { light?: number; dark?: number }
  accent?: { light: string; dark: string }
}

/**
 * Legacy `--rtwiki-*` surface aliases renamed once to their canonical vars
 * (ADR-054 decision 7). Phase 2 dual-emits the legacy names as aliases of the
 * canonical vars until the Phase 3 sweep removes them.
 */
export const THEME_TOKEN_RENAME_MAP = {
  '--rtwiki-canvas': '--mantine-color-body',
  '--rtwiki-pane': '--rtwiki-surface-chrome',
  '--rtwiki-chrome-surface': '--rtwiki-surface-chrome',
  '--rtwiki-rail': '--rtwiki-surface-rail',
  '--rtwiki-elevated': '--rtwiki-surface-floating',
  '--rtwiki-border': '--mantine-color-default-border',
  '--rtwiki-chrome-border': '--mantine-color-default-border'
} as const

function schemeVariables(
  input: ThemeCssVariablesInput,
  scheme: 'light' | 'dark'
): Record<string, string> {
  const surfaces = resolveThemeSurfaces(input)[scheme]
  const filled = resolvePrimaryFilledHex(
    {
      primaryColor: input.primaryColor ?? input.definition?.primaryColor,
      primaryShade: input.primaryShade ?? input.definition?.primaryShade,
      accent: input.accent ?? input.definition?.accent,
      colors: input.colors ?? input.definition?.colors
    },
    scheme
  )
  const hover =
    scheme === 'light'
      ? 'color-mix(in srgb, var(--mantine-color-text) 4%, transparent)'
      : 'color-mix(in srgb, var(--mantine-color-text) 6%, transparent)'
  const selected = `color-mix(in srgb, var(--mantine-primary-color-filled) ${scheme === 'light' ? '12%' : '18%'}, transparent)`
  return {
    '--mantine-color-body': surfaces.canvas,
    '--rtwiki-surface-chrome': surfaces.chrome,
    '--rtwiki-surface-rail': surfaces.rail,
    '--rtwiki-surface-floating': surfaces.floating,
    '--mantine-color-default-border': surfaces.border,
    '--mantine-color-text': surfaces.text,
    '--mantine-color-default-color': surfaces.text,
    '--mantine-color-bright': surfaces.text,
    '--mantine-color-dimmed': surfaces.textMuted,
    '--mantine-color-placeholder': surfaces.textMuted,
    '--mantine-color-disabled-color': surfaces.textMuted,
    '--mantine-color-default-hover': hover,
    '--rtwiki-surface-selected': selected,
    '--mantine-color-default': surfaces.defaultSurface,
    '--mantine-color-disabled': surfaces.disabled,
    '--mantine-color-disabled-border': surfaces.disabledBorder,
    '--mantine-primary-color-filled': filled,
    '--mantine-color-anchor': filled,
    // Legacy aliases dual-emitted until Phase 3 (no-fallback consumers).
    '--rtwiki-canvas': surfaces.canvas,
    '--rtwiki-pane': surfaces.chrome,
    '--rtwiki-chrome-surface': surfaces.chrome,
    '--rtwiki-rail': surfaces.rail,
    '--rtwiki-elevated': surfaces.floating,
    '--rtwiki-border': surfaces.border,
    '--rtwiki-chrome-border': surfaces.border,
    '--rtwiki-text': surfaces.text,
    '--rtwiki-text-muted': surfaces.textMuted,
    '--rtwiki-hover': hover,
    '--rtwiki-selected': selected
  }
}

/**
 * Builds the pre-paint surface variables emitted identically server- and
 * client-side: the 5-level ladder, text/border/control surfaces, distinct
 * default-vs-disabled surfaces, and the single-hex primary fill.
 */
export function buildPrePaintSurfaceVariables(input: ThemeCssVariablesInput): ThemeCssVariables {
  return {
    variables: {
      // Shared overlay stacking level for every floating layer.
      '--rtwiki-overlay-z-index': String(LAYOUT.overlayZIndex),
      '--rtwiki-update-banner-z-index': String(LAYOUT.updateBannerZIndex),
      // Layout dimensions, published as custom properties so CSS can own layout.
      '--rtwiki-rail-width': `${LAYOUT.railWidth}px`,
      '--rtwiki-divider-hit-width': `${LAYOUT.dividerHitWidth}px`,
      '--rtwiki-divider-step-width': `${LAYOUT.dividerStepWidth}px`,
      '--rtwiki-mobile-drawer-width': `${LAYOUT.mobileDrawerWidth}px`,
      '--rtwiki-status-bar-height': `${LAYOUT.statusBarHeight}px`,
      '--rtwiki-scrollbar-size': `${LAYOUT.scrollbar.size}px`,
      '--rtwiki-row-height': `${LAYOUT.tabStripHeight}px`,
      '--rtwiki-panel-max-height': `${LAYOUT.panelMaxHeight}px`,
      '--rtwiki-panel-max-width': `${LAYOUT.panelMaxWidth}px`,
      '--rtwiki-workspace-min-width': `${LAYOUT.workspaceMinWidth}px`,
      '--rtwiki-settings-nav-width': `${LAYOUT.settingsNavWidth}px`,
      '--rtwiki-block-controls-min-height': `${LAYOUT.blockControlsMinHeight}px`,
      '--rtwiki-visual-page-block-min-height': `${LAYOUT.visualPageBlockMinHeight}px`,
      // Focus ring geometry shared by shell chrome controls.
      '--rtwiki-focus-ring-width': `${LAYOUT.focusRingWidth}px`,
      '--rtwiki-focus-ring-offset': `${LAYOUT.focusRingOffset}px`,
      // Utility rail geometry.
      '--rtwiki-rail-padding-inline': `${LAYOUT.railPaddingInline}px`,
      '--rtwiki-status-dot-size': `${LAYOUT.statusDotSize}px`,
      // Tab strip geometry.
      '--rtwiki-tab-gap': `${LAYOUT.tabGap}px`,
      '--rtwiki-tab-drag-spacer-width': `${LAYOUT.tabDragSpacerWidth}px`,
      '--rtwiki-tab-max-width': `${LAYOUT.tabMaxWidth}px`,
      '--rtwiki-tab-min-width': `${LAYOUT.tabMinWidth}px`,
      '--rtwiki-tab-active-inset': `${LAYOUT.tabActiveInset}px`,
      '--rtwiki-tab-pad-inline-start': `${LAYOUT.tabPadInlineStart}px`,
      '--rtwiki-tab-pad-inline-end': `${LAYOUT.tabPadInlineEnd}px`,
      '--rtwiki-tab-separator-inset': `${LAYOUT.tabSeparatorInset}px`,
      '--rtwiki-tab-close-size': `${LAYOUT.tabCloseSize}px`,
      // Status bar compact geometry.
      '--rtwiki-status-bar-pad-inline': LAYOUT.statusBarPadInline,
      '--rtwiki-status-bar-font-size': LAYOUT.statusBarFontSize,
      '--rtwiki-status-bar-actions-pad': LAYOUT.statusBarActionsPad,
      '--rtwiki-status-bar-actions-gap': LAYOUT.statusBarActionsGap,
      '--rtwiki-status-bar-breadcrumb-gap': `${LAYOUT.statusBarBreadcrumbGap}px`,
      '--rtwiki-status-bar-crumb-pad-block': `${LAYOUT.statusBarCrumbPadBlock}px`,
      '--rtwiki-status-bar-crumb-pad-inline': `${LAYOUT.statusBarCrumbPadInline}px`,
      '--rtwiki-status-bar-action-gap': `${LAYOUT.statusBarActionGap}px`,
      '--rtwiki-status-bar-action-height': `${LAYOUT.statusBarActionHeight}px`,
      '--rtwiki-status-bar-action-pad-inline': LAYOUT.statusBarActionPadInline,
      '--rtwiki-status-bar-action-text-font-size': LAYOUT.statusBarActionTextFontSize,
      '--rtwiki-status-bar-backlinks-min-width': `${LAYOUT.statusBarBacklinksMinWidth}px`,
      '--rtwiki-status-bar-backlinks-max-width': `${LAYOUT.statusBarBacklinksMaxWidth}px`,
      '--rtwiki-status-bar-dropdown-header-margin-bottom': `${LAYOUT.statusBarDropdownHeaderMarginBottom}px`,
      '--rtwiki-status-bar-backlink-item-pad-block': `${LAYOUT.statusBarBacklinkItemPadBlock}px`,
      '--rtwiki-status-bar-backlink-item-pad-inline': `${LAYOUT.statusBarBacklinkItemPadInline}px`,
      '--rtwiki-status-bar-info-min-width': `${LAYOUT.statusBarInfoMinWidth}px`,
      // Motion durations. Each token is a separate interaction decision from
      // MOTION; equal numbers do not mean a shared token (different easing/feel).
      '--rtwiki-motion-fast': `${MOTION.fast}ms`,
      '--rtwiki-motion-tab': `${MOTION.tab}ms`,
      '--rtwiki-motion-tree-hover': `${MOTION.treeHover}ms`,
      '--rtwiki-motion-card-hover': `${MOTION.cardHover}ms`,
      // Tab strip z-index scale.
      '--rtwiki-z-tab-handle': String(Z_INDEX.tabHandle),
      '--rtwiki-z-tab-close': String(Z_INDEX.tabClose),
      '--rtwiki-z-tab-active': String(Z_INDEX.tabActive),
      '--rtwiki-z-tab-drag': String(Z_INDEX.tabDrag)
    },
    light: schemeVariables(input, 'light'),
    dark: schemeVariables(input, 'dark')
  }
}
