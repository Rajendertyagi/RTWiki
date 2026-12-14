import {
  Alert,
  Badge,
  Card,
  CloseButton,
  Combobox,
  Drawer,
  Input,
  Kbd,
  type MantineThemeOverride,
  Menu,
  Modal,
  Paper,
  Popover,
  ScrollArea,
  SegmentedControl,
  Select,
  Tooltip
} from '@mantine/core'
import { Notifications } from '@mantine/notifications'

import { LAYOUT } from '../config/index.js'
import { FLOATING, NOTIFICATION } from './constants.js'

/**
 * Immutable Mantine theme overrides (ADR-054 decision 1): compact geometry
 * plus every component default, at module scope — never inline in render.
 * Built themes compose via `createTheme({ ...BASE_THEME_OVERRIDES, ...parsed })`;
 * Mantine deep-merges over DEFAULT_THEME (only changed steps are overridden;
 * colour tuples replace wholesale).
 *
 * Checkbox/Radio/NavLink global rules stay in customization.css as a
 * documented exception (ADR-054 decision 6): they are scheme-scoped /
 * pseudo-state rules the Styles API cannot express.
 */
export const BASE_THEME_OVERRIDES: MantineThemeOverride = {
  fontFamily: 'system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif',
  // Consumed as --mantine-font-family-monospace by editor-theme.ts and
  // markdown-columns.css. Verbatim Mantine default so rendering is unchanged.
  fontFamilyMonospace:
    'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, Liberation Mono, Courier New, monospace',
  defaultRadius: 'sm',
  radius: { xs: '4px', sm: '6px', md: '8px', lg: '10px', xl: '14px' },
  spacing: {
    // Fine steps for icon/optical spacing, extending Mantine's own scale via its
    // documented custom-key support (assignSizeVariables emits --mantine-spacing-*).
    xxs: '4px',
    xxs2: '6px',
    xs: '8px',
    sm: '10px',
    md: '14px',
    lg: '18px',
    xl: '24px'
  },
  fontSizes: {
    xs: '0.75rem',
    sm: '0.8125rem',
    md: '0.875rem',
    lg: '1rem',
    xl: '1.125rem'
  },
  fontWeights: { regular: '400', medium: '500', bold: '600' },
  shadows: {
    xs: '0 1px 2px rgba(0, 0, 0, 0.04)',
    sm: '0 2px 8px rgba(0, 0, 0, 0.07)',
    md: '0 6px 20px rgba(0, 0, 0, 0.10)',
    lg: '0 10px 28px rgba(0, 0, 0, 0.14)'
  },
  autoContrast: true,
  luminanceThreshold: 0.3,
  focusRing: 'auto',
  cursorType: 'pointer',
  // Owner decision 4 (P4 accessibility): honour the OS reduced-motion setting.
  respectReducedMotion: true,
  components: {
    // Mantine uppercases Badge labels by default; RTWiki badges carry
    // sentence-case state text, so the transform is disabled centrally.
    Badge: Badge.extend({ defaultProps: { tt: 'none' } }),
    // Flat inline surfaces: no shadow; body background when no className owns
    // the surface (a caller-supplied className keeps its own surface).
    Card: Card.extend({
      styles: (_theme, props) => ({
        root: props.className
          ? { boxShadow: 'none' }
          : { boxShadow: 'none', backgroundColor: 'var(--mantine-color-body)' }
      })
    }),
    Paper: Paper.extend({
      styles: (_theme, props) => ({
        root: props.className
          ? { boxShadow: 'none' }
          : { boxShadow: 'none', backgroundColor: 'var(--mantine-color-body)' }
      })
    }),
    // Alert keeps its tinted background; only the shadow is flattened.
    Alert: Alert.extend({
      styles: { root: { boxShadow: 'none' } }
    }),
    Kbd: Kbd.extend({
      styles: { root: { backgroundColor: 'var(--rtwiki-surface-chrome)' } }
    }),
    SegmentedControl: SegmentedControl.extend({
      styles: { root: { backgroundColor: 'var(--rtwiki-surface-chrome)' } }
    }),
    Combobox: Combobox.extend({
      classNames: { dropdown: FLOATING },
      styles: { dropdown: { backgroundColor: 'var(--rtwiki-surface-floating)' } }
    }),
    Select: Select.extend({
      classNames: { dropdown: FLOATING },
      styles: { dropdown: { backgroundColor: 'var(--rtwiki-surface-floating)' } }
    }),
    /*
     * Mantine's Input declares its border from `--input-bd` on the wrapper,
     * shadowing the resolver's `--mantine-color-default-border`. Map the
     * component variable centrally for the default variant only.
     */
    Input: Input.extend({
      vars: (_theme, props) => {
        const borderVar: string = '--input-bd'
        return {
          wrapper: {
            [borderVar]:
              (props.variant === undefined || props.variant === 'default') &&
              !props.error &&
              !props.success
                ? 'var(--mantine-color-default-border)'
                : undefined
          }
        }
      }
    }),
    Menu: Menu.extend({ classNames: { dropdown: FLOATING } }),
    Popover: Popover.extend({ classNames: { dropdown: FLOATING } }),
    Modal: Modal.extend({ classNames: { content: FLOATING } }),
    Notifications: Notifications.extend({
      classNames: { notification: `${FLOATING} ${NOTIFICATION}` }
    }),
    Drawer: Drawer.extend({ classNames: { content: FLOATING } }),
    // Dates popovers render through Mantine's internal Popover, so the
    // Popover FLOATING default above is their floating treatment (the Dates
    // inputs expose no dropdown Styles API slot in 9.8.2).
    Tooltip: Tooltip.extend({
      classNames: { tooltip: FLOATING },
      vars: () => ({ tooltip: { '--tooltip-color': 'var(--mantine-color-text)' } })
    }),
    CloseButton: CloseButton.extend({
      defaultProps: { 'aria-label': 'Close' } as unknown as NonNullable<
        Parameters<typeof CloseButton.extend>[0]['defaultProps']
      >
    }),
    ScrollArea: ScrollArea.extend({
      defaultProps: { scrollbarSize: LAYOUT.scrollbar.size }
    })
  }
}
