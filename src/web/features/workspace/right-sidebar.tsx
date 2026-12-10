import { ActionIcon, Divider, ScrollArea, Stack, Text, Tooltip } from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { IconLayoutSidebar } from '@tabler/icons-react'
import { useEffect, useRef, useState } from 'react'
import { PageIdentityBadge } from '../../components/page-identity-badge.js'
import { LAYOUT, UI_TEXT } from '../../config/index.js'
import { getBacklinks } from '../../services/pages-api.js'
import type { CSSVars } from '../../style-props.js'
import type { DocumentOutlineEntry } from '../rich-editor/document.js'
import classes from './right-sidebar.module.css'

export interface BacklinkEntryView {
  id: string
  title: string
  snippet: string | null
}

interface RightSidebarProps {
  /**
   * Heading outline, or omitted for a page type that has no headings.
   *
   * Optional rather than always-passed-and-empty because "this page has no
   * outline" and "this page does not have the concept of one" are different
   * things, and rendering an empty "Outline" heading on a diagram page is noise.
   */
  outline?: DocumentOutlineEntry[]
  pageTypeLabel: string
  /** Identity of the open page; optional so legacy callers keep working. */
  pageType?: PageType
  icon?: NoteIcon | null
  color?: NoteColor | null
  createdDate: string
  updatedDate: string
  /** Page whose backlinks are listed; omitted on legacy callers. */
  pageId?: string
  onNavigateToHeading?: (blockId: string) => void
  /** Opens a backlink source through the controller/tab flow. */
  onOpenPage?: (pageId: string) => void
  onCollapse: () => void
  /**
   * Explicit pane width (persisted user preference). Valid dynamic inline
   * geometry (same contract as block-resize.tsx); the stylesheet keeps the
   * default as fallback.
   */
  width?: number
}

/**
 * Contextual right sidebar for an open page: heading outline where the page type
 * has headings, ID-exact backlinks, and basic page information. Collapsible; the
 * document expands when hidden.
 */
export function RightSidebar({
  outline,
  pageTypeLabel,
  pageType,
  icon,
  color,
  createdDate,
  updatedDate,
  pageId,
  onNavigateToHeading,
  onOpenPage,
  onCollapse,
  width = LAYOUT.rightSidebarWidth
}: RightSidebarProps): JSX.Element {
  const [backlinks, setBacklinks] = useState<BacklinkEntryView[] | null>(null)
  const backlinksKeyRef = useRef<string | null>(null)

  // Backlinks are fetched per open page and refetched when the page changes.
  // A null list means "not loaded / not applicable"; errors degrade to the
  // empty state rather than blocking the sidebar.
  useEffect(() => {
    if (!pageId) {
      setBacklinks(null)
      return
    }
    // The cache key includes updatedDate so a save while the page is open
    // (link added/removed) refreshes the list without remounting.
    const cacheKey = `${pageId}:${updatedDate}`
    if (backlinksKeyRef.current === cacheKey) return
    backlinksKeyRef.current = cacheKey
    let cancelled = false
    setBacklinks(null)
    getBacklinks(pageId)
      .then((entries) => {
        if (!cancelled) setBacklinks(entries)
      })
      .catch(() => {
        if (!cancelled) setBacklinks([])
      })
    return () => {
      cancelled = true
    }
  }, [pageId, updatedDate])
  return (
    <aside
      className={classes.panel}
      // User-resizable, so the value is passed as a custom property and the CSS
      // keeps the box model.
      style={{ '--rtwiki-pane-width': `${width}px` } as CSSVars}
      aria-label={UI_TEXT.rightSidebarLabel}
    >
      <div className={classes.header}>
        <Text size="xs" fw={600} c="dimmed">
          {UI_TEXT.rightSidebarLabel}
        </Text>
        <Tooltip label={UI_TEXT.collapseSidebarLabel} position="left">
          <ActionIcon
            variant="subtle"
            size="sm"
            aria-label={UI_TEXT.collapseSidebarLabel}
            onClick={onCollapse}
          >
            <IconLayoutSidebar size={16} />
          </ActionIcon>
        </Tooltip>
      </div>

      {/*
       * `ScrollArea` so the outline/backlinks/page-info column carries RTWiki's
       * scrollbar. It is the only scrollable element in this pane and nothing scrolls
       * it programmatically, so the conversion is a presentation change only.
       */}
      <ScrollArea className={classes.scrollArea} type="always" scrollbars="y">
        {/* The outline section is omitted entirely for a page type with no
            headings. Passing an empty list instead would render an "Outline"
            heading over "no headings", which is noise on a diagram page. */}
        {outline ? (
          <>
            <Text size="xs" fw={600} c="dimmed" className={classes.sectionTitle}>
              {UI_TEXT.outlineTitle}
            </Text>
            {outline.length === 0 ? (
              <Text size="xs" c="dimmed" className={classes.emptyOutline}>
                {UI_TEXT.outlineEmpty}
              </Text>
            ) : (
              <Stack gap={2}>
                {outline.map((entry) => (
                  <button
                    key={entry.blockId}
                    type="button"
                    className={classes.outlineEntry}
                    // Indent depth is data, so it arrives as a custom property and
                    // the spacing rule stays in the stylesheet.
                    style={{ '--rtwiki-indent-level': entry.level } as CSSVars}
                    onClick={() => onNavigateToHeading?.(entry.blockId)}
                  >
                    {entry.text || UI_TEXT.untitledPage}
                  </button>
                ))}
              </Stack>
            )}
            <Divider my="sm" />
          </>
        ) : null}

        <Text size="xs" fw={600} c="dimmed" className={classes.sectionTitle}>
          {UI_TEXT.backlinksHeading}
        </Text>
        <div data-testid="backlinks-section">
          {backlinks !== null && backlinks.length > 0 ? (
            <Stack gap={2} data-testid="backlinks-list">
              {backlinks.map((entry) => (
                <button
                  key={entry.id}
                  type="button"
                  className={classes.outlineEntry}
                  data-testid="backlink-entry"
                  onClick={() => onOpenPage?.(entry.id)}
                  title={entry.snippet ?? undefined}
                >
                  {entry.title || UI_TEXT.untitledPage}
                </button>
              ))}
            </Stack>
          ) : (
            <Text
              size="xs"
              c="dimmed"
              className={classes.emptyOutline}
              data-testid="backlinks-empty"
            >
              {UI_TEXT.backlinksEmptyLabel}
            </Text>
          )}
        </div>

        <Divider my="sm" />

        <Text size="xs" fw={600} c="dimmed" className={classes.sectionTitle}>
          {UI_TEXT.pageInfoTitle}
        </Text>
        <Stack gap={4} className={classes.infoBlock}>
          <Text size="xs">
            {UI_TEXT.pageInfoType}:{' '}
            {pageType ? (
              <PageIdentityBadge
                pageType={pageType}
                icon={icon}
                color={color}
                size={12}
                withLabel
                testId="right-sidebar-identity"
              />
            ) : (
              pageTypeLabel
            )}
          </Text>
          <Text size="xs">
            {UI_TEXT.pageInfoCreated}: {createdDate}
          </Text>
          <Text size="xs">
            {UI_TEXT.pageInfoUpdated}: {updatedDate}
          </Text>
        </Stack>
      </ScrollArea>
    </aside>
  )
}
