import { AppShell, Box, Burger, UnstyledButton } from '@mantine/core'
import { type ReactElement, type ReactNode, useEffect, useRef, useState } from 'react'
import { LAYOUT, UI_TEXT } from '../config/index.js'
import type { CSSVars } from '../style-props.js'
import classes from './app-shell.module.css'
import { PaneDivider } from './pane-divider.js'

/**
 * Desktop breakpoint for sidebar peek (plan Phase 16). Must match the
 * `min-width: 48em` media query in app-shell.module.css (Mantine `sm`):
 * below it the mobile drawer owns navigation and peek never applies.
 */
const PEEK_DESKTOP_QUERY = '(min-width: 48em)'

/** Id of the sidebar column the peek strip controls (its `aria-controls`). */
const PEEK_COLUMN_ID = 'sidebar-peek-column'

interface AppShellLayoutProps {
  utilityRail: React.ReactNode
  navbar: React.ReactNode
  /**
   * Desktop-only chrome band (tab strip + window controls), rendered into
   * `AppShell.Header`. Supplying it makes AppShell reserve its height and
   * switch to the `alt` layout, so the launcher rail and page tree run the full
   * window height beside the band and the document never grows past the
   * viewport. Browser mode omits it and the layout is unchanged.
   */
  chrome?: ReactNode
  /** In-session document tabs. Browser mode only; native mode tabs go in `chrome`. */
  tabStrip?: React.ReactNode
  /** Desktop-only page-tree visibility; owned by the composition root. */
  treeOpen: boolean
  /** Current desktop tree-pane width (persisted user preference; Slice 2). */
  treeWidth: number
  /** Live tree-width updates during divider drag (unsaved until commit). */
  onTreeWidthChange: (width: number) => void
  /** Divider pointer-up / keyboard commit (persist the width). */
  onTreeWidthCommit: (width: number) => void
  /** Global application status bar, always visible at the viewport bottom. */
  statusBar?: ReactNode
  children: React.ReactNode
}

/**
 * Shell regions, outermost first:
 *   rail (full viewport height) -> page tree pane -> central workspace.
 *
 * There is deliberately no global header row: with no `header` prop the
 * Mantine navbar spans the full viewport height, so the launcher rail
 * starts at the very top of the screen. The tree pane is independently
 * collapsible on desktop; on mobile the drawer always exposes BOTH the
 * rail and the tree regardless of that collapsed state (the pane is only
 * hidden through a >=sm media query, never unmounted).
 */
export function AppShellLayout({
  utilityRail,
  navbar,
  chrome,
  tabStrip,
  treeOpen,
  treeWidth,
  onTreeWidthChange,
  onTreeWidthCommit,
  statusBar,
  children
}: AppShellLayoutProps): ReactElement {
  const [mobileNavOpened, setMobileNavOpened] = useState(false)
  // Sidebar peek (plan Phase 16): a transient overlay that repositions the
  // SAME mounted sidebar column (see .peekColumn) while `treeOpen` stays
  // false, so AppShell's reserved navbar width — and main's box — never
  // change. Desktop only; the mobile drawer already overlays.
  const [peekOpen, setPeekOpen] = useState(false)
  const effectivePeekOpen = peekOpen && !treeOpen
  const sidebarColumnRef = useRef<HTMLDivElement>(null)
  const peekStripRef = useRef<HTMLButtonElement>(null)
  const wasPeekOpenRef = useRef(false)

  // Peek keyboard contract (plan Phase 16, Q18):
  // - `Alt + [` toggles peek, but never while an input, textarea, select or
  //   contenteditable has focus, and never during IME composition.
  // - `Escape` closes peek FIRST — before the tree host's cut-cancel and
  //   selection-clear — because peek is the transient top layer. Three
  //   yields: IME composition owns Escape (same `isComposing` guard as
  //   Alt+[), a rename edit in progress owns Escape (the host discards the
  //   edit), and an open Mantine layer (menu/popover/dialog) owns it (that
  //   layer closes on this press; peek closes on the next). The listener
  //   runs in the capture phase so a peek-closing Escape never reaches
  //   the tree.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (
        event.altKey &&
        !event.ctrlKey &&
        !event.metaKey &&
        (event.key === '[' || event.code === 'BracketLeft')
      ) {
        if (treeOpen || event.isComposing) return
        const target = event.target as HTMLElement | null
        const inEditable =
          target !== null &&
          (target.tagName === 'INPUT' ||
            target.tagName === 'TEXTAREA' ||
            target.tagName === 'SELECT' ||
            target.isContentEditable)
        if (inEditable) return
        if (!window.matchMedia(PEEK_DESKTOP_QUERY).matches) return
        event.preventDefault()
        setPeekOpen((open) => !open)
        return
      }
      if (effectivePeekOpen && event.key === 'Escape' && !event.isComposing) {
        const target = event.target as HTMLElement | null
        // A rename edit in progress owns this Escape (the tree host
        // discards the edit); peek stays open for the next press.
        if (target !== null && target.closest('input.wb-input-edit') !== null) return
        // An open Mantine layer (context menu, popover, dialog) owns this
        // Escape and closes on it; peek closes on the next press. Mantine
        // unmounts closed dropdowns, so presence in the DOM means open.
        if (document.querySelector('[data-mantine-popover-dropdown], [role="dialog"]') !== null) {
          return
        }
        event.preventDefault()
        event.stopPropagation()
        setPeekOpen(false)
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [effectivePeekOpen, treeOpen])

  // Opening the tree permanently ends peek: clear the transient state so
  // collapsing again later cannot resurrect a stale peek overlay.
  useEffect(() => {
    if (treeOpen) setPeekOpen(false)
  }, [treeOpen])

  // Shrinking below the desktop breakpoint closes peek: the drawer owns
  // navigation there, and a stale open peek must not reappear on regrow.
  useEffect(() => {
    const query = window.matchMedia(PEEK_DESKTOP_QUERY)
    const onChange = (): void => {
      if (!query.matches) setPeekOpen(false)
    }
    query.addEventListener('change', onChange)
    return () => query.removeEventListener('change', onChange)
  }, [])

  // Focus follows the layer: opening peek moves focus into the tree (the
  // tree container holds DOM focus; the search input is the fallback), and
  // closing returns it to the peek strip that reopens it. When peek ends
  // because the tree was permanently opened, the strip is unmounted and
  // the focus call is a no-op.
  useEffect(() => {
    const wasOpen = wasPeekOpenRef.current
    wasPeekOpenRef.current = effectivePeekOpen
    if (!wasOpen && effectivePeekOpen) {
      const column = sidebarColumnRef.current
      const tree = column?.querySelector<HTMLElement>('[data-testid="page-tree"]')
      tree?.focus()
      if (document.activeElement !== tree) {
        column?.querySelector<HTMLElement>('input')?.focus()
      }
    } else if (wasOpen && !effectivePeekOpen) {
      peekStripRef.current?.focus()
    }
  }, [effectivePeekOpen])

  return (
    <AppShell
      navbar={{
        // Mobile drawer keeps its own named width; desktop uses the persisted
        // tree width (or the rail alone when collapsed).
        width: { base: LAYOUT.mobileDrawerWidth, sm: treeOpen ? treeWidth : LAYOUT.railWidth },
        breakpoint: 'sm',
        collapsed: { mobile: !mobileNavOpened }
      }}
      // Global status bar pinned to the viewport bottom, always visible.
      footer={{ height: LAYOUT.statusBarHeight }}
      // Chrome band (desktop shell only), with the `alt` layout so the navbar
      // spans the full window height and the band sits beside it rather than
      // above it. Mantine derives the band's offset and Main's padding from
      // this height, so no region is positioned by hand. `padding: 0` keeps
      // that offset exact — AppShell's padding is additive, and a non-zero
      // value would push main past the viewport.
      header={chrome ? { height: LAYOUT.chromeBandHeight } : undefined}
      layout={chrome ? 'alt' : undefined}
      padding={0}
      // Borderless shell: regions separate by surface tone. The Navbar's edge
      // is owned by PaneDivider (hover/drag only) and the status bar supplies
      // its own edge if one is ever needed.
      withBorder={false}
    >
      {chrome ? <AppShell.Header className={classes.chromeHeader}>{chrome}</AppShell.Header> : null}

      <AppShell.Navbar p={0}>
        <div
          className={classes.navbarInner}
          // Native alt layout marker: peek column/backdrop/strip start below
          // the chrome band instead of covering the tab strip (see the
          // `[data-chrome-band]` rules in app-shell.module.css). Absent in
          // browser mode, where peek starts at the viewport top.
          data-chrome-band={chrome ? 'true' : undefined}
          // Runtime-calculated exception (see style-props.ts): treeWidth is
          // the persisted user pane width, changed by divider drag, so it is
          // published as a custom property for the peek overlay CSS instead
          // of an inline layout rule. The navbar's own width stays a prop.
          style={{ '--rtwiki-tree-width': `${treeWidth}px` } as CSSVars}
        >
          {/* Width comes from the published layout token rather than an inline
              style, so the CSS owns the box. With the tree open this column
              sits inside a wider navbar and would otherwise take whatever width
              its content needed, which is how the rail came to render 2px wider
              than the configured value. */}
          <div className={classes.railColumn}>{utilityRail}</div>
          {/* Peek backdrop (plan Phase 16): dims main while the peek overlay
              is open; a click closes peek. Pointer-only — the keyboard
              equivalents are Escape and Alt+[ above. */}
          {effectivePeekOpen ? (
            <div
              className={classes.peekBackdrop}
              data-testid="sidebar-peek-backdrop"
              aria-hidden="true"
              onClick={() => setPeekOpen(false)}
            />
          ) : null}
          <div
            ref={sidebarColumnRef}
            id={PEEK_COLUMN_ID}
            className={
              treeOpen
                ? classes.sidebarColumn
                : effectivePeekOpen
                  ? `${classes.sidebarColumn} ${classes.peekColumn}`
                  : `${classes.sidebarColumn} ${classes.treeCollapsedDesktop}`
            }
          >
            {navbar}
          </div>
          {/* Peek strip (plan Phase 16): the pointer affordance at main's
              left edge while the tree is collapsed. Click (or keyboard
              activation) opens the overlay; hover only highlights — opening
              on hover would steal focus on mere pointer transit. */}
          {!treeOpen && !effectivePeekOpen ? (
            <UnstyledButton
              ref={peekStripRef}
              className={classes.peekStrip}
              data-testid="sidebar-peek-strip"
              aria-label={UI_TEXT.peekTreeLabel}
              aria-expanded={peekOpen}
              aria-controls={PEEK_COLUMN_ID}
              onClick={() => setPeekOpen(true)}
            />
          ) : null}
          {/* Tree divider: resizes the actual Mantine desktop navbar width.
              Rendered only while the tree is expanded; inert below sm via
              the shared divider CSS (mobile drawer owns navigation). */}
          {treeOpen ? (
            <PaneDivider
              value={treeWidth}
              min={LAYOUT.treePaneMinWidth}
              max={LAYOUT.treePaneMaxWidth}
              direction={1}
              onChange={onTreeWidthChange}
              onCommit={onTreeWidthCommit}
              ariaLabel={UI_TEXT.resizeTreePaneLabel}
              testId="tree-pane-divider"
            />
          ) : null}
        </div>
      </AppShell.Navbar>

      <AppShell.Main className={classes.main}>
        {/* Mobile-only nav affordance; desktop has the in-rail toggle. */}
        <Box className={classes.mobileBar} hiddenFrom="sm">
          <Burger
            opened={mobileNavOpened}
            onClick={() => setMobileNavOpened((o) => !o)}
            size="sm"
            aria-label={UI_TEXT.toggleNavigation}
          />
        </Box>
        {tabStrip}
        <div className={classes.mainContent}>{children}</div>
      </AppShell.Main>

      <AppShell.Footer className={classes.footer}>{statusBar}</AppShell.Footer>
    </AppShell>
  )
}
