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
    '--mantine-color-anchor': filled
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
      // Desktop chrome band height (LAYOUT.chromeBandHeight): the native
      // alt layout's peek overlay starts below the band (app-shell.module.css).
      '--rtwiki-chrome-band-height': `${LAYOUT.chromeBandHeight}px`,
      '--rtwiki-scrollbar-size': `${LAYOUT.scrollbar.size}px`,
      '--rtwiki-row-height': `${LAYOUT.tabStripHeight}px`,
      '--rtwiki-panel-max-height': `${LAYOUT.panelMaxHeight}px`,
      '--rtwiki-panel-max-width': `${LAYOUT.panelMaxWidth}px`,
      '--rtwiki-workspace-min-width': `${LAYOUT.workspaceMinWidth}px`,
      '--rtwiki-settings-nav-width': `${LAYOUT.settingsNavWidth}px`,
      '--rtwiki-block-controls-min-height': `${LAYOUT.blockControlsMinHeight}px`,
      '--rtwiki-visual-page-block-min-height': `${LAYOUT.visualPageBlockMinHeight}px`,
      // Page-tree row geometry (plan Phase 14): the single source in LAYOUT,
      // published here so stylesheets and the tree host read one number. The
      // `-dense` tokens are selected under `[data-density="dense"]` in
      // customization.css; the relaxed tokens are the default everywhere.
      '--rtwiki-tree-row-height': `${LAYOUT.treeRowHeight}px`,
      '--rtwiki-tree-row-height-dense': `${LAYOUT.treeRowHeightDense}px`,
      '--rtwiki-tree-row-inner-height': `${LAYOUT.treeRowInnerHeight}px`,
      '--rtwiki-tree-row-inner-height-dense': `${LAYOUT.treeRowInnerHeightDense}px`,
      '--rtwiki-tree-subfile-row-height': `${LAYOUT.treeSubfileRowHeight}px`,
      '--rtwiki-tree-subfile-row-height-dense': `${LAYOUT.treeSubfileRowHeightDense}px`,
      '--rtwiki-tree-icon-outer-height': `${LAYOUT.treeIconOuterHeight}px`,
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
      // Tab strip and sidebar selection-bar z-index scale.
      '--rtwiki-z-tab-handle': String(Z_INDEX.tabHandle),
      '--rtwiki-z-tab-close': String(Z_INDEX.tabClose),
      '--rtwiki-z-tab-active': String(Z_INDEX.tabActive),
      '--rtwiki-z-tab-drag': String(Z_INDEX.tabDrag),
      '--rtwiki-z-selection-bar': String(Z_INDEX.selectionBar)
    },
    light: schemeVariables(input, 'light'),
    dark: schemeVariables(input, 'dark')
  }
}
