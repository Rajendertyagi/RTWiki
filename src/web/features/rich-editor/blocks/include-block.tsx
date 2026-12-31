import { createReactBlockSpec } from '@blocknote/react'
import { ActionIcon, Badge, Box, Button, Group, Loader, Select, Text, Tooltip } from '@mantine/core'
import type { PageDocument } from '@rtwiki/shared/contracts/pages'
import { IconAlertTriangle, IconArrowUpRight, IconRefresh, IconTrash } from '@tabler/icons-react'
import { QueryClientContext, useQueries } from '@tanstack/react-query'
import type { JSX } from 'react'
import { createContext, useContext } from 'react'
import { PageTypeIcon } from '../../../components/page-type-icon.js'
import { LAYOUT, UI_TEXT } from '../../../config/index.js'
import { ApiError } from '../../../services/http.js'
import {
  appQueryClient,
  isPageDocumentCurrent,
  pageDocumentQueryOptions,
  pageQueryKeys
} from '../../../services/query-client.js'
import classes from './include-block.module.css'
import {
  extractNestedIncludeTargets,
  type IncludePage,
  type IncludeResolution,
  MAX_INCLUDE_DEPTH,
  resolveInclude
} from './include-resolution.js'

/**
 * The read-only Include block.
 *
 * It stores only the target page ID — the authoritative relation — and renders
 * a safe, static preview through {@link resolveInclude}. It deliberately does
 * NOT create a BlockNote editor, a Markdown workspace or any autosave hook, so
 * an include can never start a second mutable editor or a second save
 * lifecycle. The linked-page card remains the navigation affordance; this
 * block is the embedding one.
 */

export interface IncludeContextValue {
  /** Living pages with their canonical content, for preview resolution. */
  pages: IncludePage[]
  /** The page hosting the include, so a page cannot include itself. */
  hostPageId: string
  /** Opens a page through RTWiki's normal tab/navigation flow. */
  openPage: (id: string) => void
}

export const IncludeContext = createContext<IncludeContextValue | null>(null)

export function useIncludeContext(): IncludeContextValue | null {
  return useContext(IncludeContext)
}

/** User-facing text for each non-ok resolution state. */
function resolutionMessage(resolution: Exclude<IncludeResolution, { kind: 'ok' }>): string {
  switch (resolution.kind) {
    case 'loading':
      return UI_TEXT.includeLoadingLabel
    case 'error':
      return UI_TEXT.includeErrorLabel
    case 'missing':
      return UI_TEXT.includeMissingLabel
    case 'cycle':
      return UI_TEXT.includeCycleLabel
    case 'too-deep':
      return UI_TEXT.includeTooDeepLabel
    case 'excluded':
      return UI_TEXT.includeExcludedLabel
  }
}

export interface IncludeBlockRenderProps {
  block: {
    props: { targetId?: string }
  }
  editor: {
    removeBlocks: (blocks: unknown[]) => void
    updateBlock: (block: unknown, update: unknown) => void
  }
  contentRef: (node: HTMLElement | null) => void
}

/** The read-only Include card renderer, exported for direct UI tests. */
export function IncludeBlockRender({
  block,
  editor,
  contentRef
}: IncludeBlockRenderProps): JSX.Element {
  const ctx = useIncludeContext()
  const queryClient = useContext(QueryClientContext) ?? appQueryClient
  const targetId = (block.props.targetId as string) ?? ''
  const basePages = ctx?.pages ?? []
  const hostPageId = ctx?.hostPageId ?? ''

  // Discover all living non-render include targets reachable from `targetId`
  // up to MAX_INCLUDE_DEPTH using inline or already-cached content.
  const idsToFetch: string[] = []
  if (targetId) {
    const byId = new Map(basePages.map((p) => [p.id, p]))
    const seenMissing = new Set<string>()
    const walk = (id: string, ancestors: readonly string[], depth: number): void => {
      if (depth > MAX_INCLUDE_DEPTH || ancestors.includes(id)) return
      const page = byId.get(id)
      if (!page || (page.deletedAt ?? null) !== null || page.pageType === 'render') return
      if (page.content === undefined && !seenMissing.has(id)) {
        seenMissing.add(id)
        idsToFetch.push(id)
      }
      const cachedDoc = queryClient.getQueryData<PageDocument>(pageQueryKeys.document(id))
      const knownContent =
        page.content ??
        (isPageDocumentCurrent(queryClient, cachedDoc) ? cachedDoc.content : undefined)
      if (page.pageType === 'rich' && knownContent !== undefined) {
        for (const nestedId of extractNestedIncludeTargets(knownContent)) {
          walk(nestedId, [...ancestors, id], depth + 1)
        }
      }
    }
    walk(targetId, hostPageId ? [hostPageId] : [], 1)
  }

  const queries = useQueries(
    {
      queries: idsToFetch.map((id) => pageDocumentQueryOptions(id, queryClient))
    },
    queryClient
  )

  const removeSelf = (): void => {
    try {
      editor.removeBlocks([block as never])
    } catch {
      editor.updateBlock(block as never, { props: { targetId: '' } } as never)
    }
  }

  const changeTarget = (): void => {
    editor.updateBlock(block as never, { props: { targetId: '' } } as never)
  }

  const hiddenHost = <div ref={contentRef} className={classes.hiddenHost} aria-hidden="true" />

  // No target yet: a picker, mirroring the linked-page card but labelled
  // as an inclusion. The host page is excluded so it cannot include itself.
  if (!targetId) {
    const options = (ctx?.pages ?? [])
      .filter((page) => page.id !== ctx?.hostPageId)
      .map((page) => ({ value: page.id, label: page.title || UI_TEXT.untitledPage }))
    return (
      <Box className={classes.picker} data-testid="include-picker">
        {hiddenHost}
        <Select
          searchable
          nothingFoundMessage={UI_TEXT.wikiLinkEmptyLabel}
          placeholder={UI_TEXT.includePickLabel}
          data={options}
          comboboxProps={{ withinPortal: true, zIndex: LAYOUT.overlayZIndex }}
          onChange={(value) => {
            if (value) {
              editor.updateBlock(block as never, { props: { targetId: value } } as never)
            }
          }}
          data-testid="include-select"
          aria-label={UI_TEXT.includePickLabel}
        />
      </Box>
    )
  }

  const hydratedPages: IncludePage[] =
    idsToFetch.length === 0
      ? basePages
      : basePages
          .map((page): IncludePage | null => {
            const idx = idsToFetch.indexOf(page.id)
            if (idx === -1) return page
            const query = queries[idx]
            if (!query || query.isPending) {
              return { ...page, loadState: 'loading' }
            }
            if (query.isError) {
              if (query.error instanceof ApiError && query.error.status === 404) {
                return null
              }
              return { ...page, loadState: 'error' }
            }
            if (!isPageDocumentCurrent(queryClient, query.data)) {
              return { ...page, loadState: 'loading' }
            }
            return { ...page, content: query.data.content, loadState: 'ready' }
          })
          .filter((page): page is IncludePage => page !== null)

  const resolution = resolveInclude(targetId, hydratedPages, {
    ancestorIds: hostPageId ? [hostPageId] : [],
    depth: 1
  })

  const changeRemoveActions = (
    <Group gap={2} className={classes.cardActions}>
      <Tooltip label={UI_TEXT.linkedPageChangeLabel} position="top">
        <ActionIcon
          variant="subtle"
          size="sm"
          aria-label={UI_TEXT.linkedPageChangeLabel}
          onClick={changeTarget}
          data-testid="include-change"
        >
          <IconRefresh size={14} />
        </ActionIcon>
      </Tooltip>
      <Tooltip label={UI_TEXT.linkedPageRemoveLabel} position="top">
        <ActionIcon
          variant="subtle"
          size="sm"
          aria-label={UI_TEXT.linkedPageRemoveLabel}
          onClick={removeSelf}
          data-testid="include-remove"
        >
          <IconTrash size={14} />
        </ActionIcon>
      </Tooltip>
    </Group>
  )

  if (resolution.kind === 'loading') {
    return (
      <div className={classes.card} data-testid="include-loading" role="status">
        {hiddenHost}
        <Box className={classes.cardIcon}>
          <Loader size={16} />
        </Box>
        <Box className={classes.cardBody}>
          <Text size="sm" c="dimmed">
            {resolutionMessage(resolution)}
          </Text>
        </Box>
        {changeRemoveActions}
      </div>
    )
  }

  if (resolution.kind !== 'ok') {
    return (
      <div
        className={`${classes.card} ${classes.broken}`}
        data-testid={`include-${resolution.kind}`}
        role="alert"
      >
        {hiddenHost}
        <Box className={classes.cardIcon}>
          <IconAlertTriangle size={16} />
        </Box>
        <Box className={classes.cardBody}>
          <Text size="sm" className={classes.brokenText}>
            {resolutionMessage(resolution)}
          </Text>
          <Text size="xs" c="dimmed">
            {targetId}
          </Text>
        </Box>
        {changeRemoveActions}
      </div>
    )
  }

  const { page, preview } = resolution
  return (
    <div className={classes.card} data-testid="include-card" data-readonly="true">
      {hiddenHost}
      <Box className={classes.cardIcon} aria-hidden="true">
        <PageTypeIcon pageType={page.pageType} size={16} />
      </Box>
      <Box className={classes.cardBody}>
        <Group gap="xs" wrap="nowrap">
          <div className={classes.cardTitle} title={page.title}>
            {page.title || UI_TEXT.untitledPage}
          </div>
          <Badge size="xs" variant="light" color="gray">
            {UI_TEXT.includeReadOnlyBadge}
          </Badge>
        </Group>
        {preview.text ? <div className={classes.cardPreview}>{preview.text}</div> : null}
      </Box>
      <Group gap={2} className={classes.cardActions}>
        <Button
          size="compact-xs"
          variant="light"
          leftSection={<IconArrowUpRight size={14} />}
          onClick={() => ctx?.openPage(page.id)}
          data-testid="include-open"
        >
          {UI_TEXT.openLabel}
        </Button>
        {changeRemoveActions}
      </Group>
    </div>
  )
}

export const createReactIncludeSpec = () =>
  createReactBlockSpec(
    {
      type: 'include',
      propSchema: {
        targetId: { default: '' }
      },
      // 'plain' mirrors the linked-page block: an empty hidden text host lets
      // BlockNote attach content while the visible UI is the include card.
      content: 'plain'
    },
    {
      render: IncludeBlockRender as never
    }
  )()
