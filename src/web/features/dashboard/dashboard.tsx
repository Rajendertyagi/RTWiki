import { Button, Group, ScrollArea, Stack, Text, Title } from '@mantine/core'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import { IconNotes, IconPlus } from '@tabler/icons-react'
import { EmptyState, ErrorState, LoadingState } from '../../components/workspace-state.js'
import { UI_TEXT } from '../../config/index.js'
import classes from './dashboard.module.css'
import { PageCard } from './page-card.js'

interface DashboardProps {
  pages: PageSummary[]
  loading: boolean
  error: string | null
  onOpen: (id: string) => void
  onDuplicate: (id: string) => void
  onDelete: (id: string) => void
  onCreateRich: () => void
  onCreateHtml: () => void
}
/** Orders dashboard cards by most recently updated first with a stable ID tie-breaker. */
export function sortPagesByRecentlyUpdated(pages: readonly PageSummary[]): PageSummary[] {
  return [...pages].sort((a, b) => {
    const diff = Date.parse(b.updatedAt) - Date.parse(a.updatedAt)
    if (Number.isFinite(diff) && diff !== 0) return diff
    if (b.updatedAt !== a.updatedAt) return b.updatedAt > a.updatedAt ? 1 : -1
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0
  })
}

export function Dashboard(props: DashboardProps): JSX.Element {
  return (
    <ScrollArea
      className={classes.scrollRegion}
      data-testid="dashboard-scroll"
      type="always"
      scrollbars="y"
    >
      <DashboardContent {...props} />
    </ScrollArea>
  )
}

function DashboardContent({
  pages,
  loading,
  error,
  onOpen,
  onDuplicate,
  onDelete,
  onCreateRich,
  onCreateHtml
}: DashboardProps): JSX.Element {
  if (loading) {
    return <LoadingState label={UI_TEXT.loadingPages} />
  }

  if (error) {
    return <ErrorState title={UI_TEXT.errorTitle} description={error} />
  }

  if (pages.length === 0) {
    return (
      <EmptyState
        testId="dashboard-empty"
        icon={<IconNotes size={48} />}
        title={UI_TEXT.emptyTitle}
        description={UI_TEXT.emptyDescription}
        action={
          <Group justify="center" gap="sm">
            <Button leftSection={<IconPlus size={16} />} onClick={onCreateRich}>
              {UI_TEXT.createRichNote}
            </Button>
            <Button leftSection={<IconPlus size={16} />} variant="outline" onClick={onCreateHtml}>
              {UI_TEXT.createHtmlPage}
            </Button>
          </Group>
        }
      />
    )
  }

  return (
    <Stack gap="md">
      <div className={classes.header}>
        <div>
          <Title order={3}>{UI_TEXT.dashboardTitle}</Title>
          <Text size="sm" c="dimmed">
            {UI_TEXT.appName} — {pages.length} {pages.length === 1 ? 'page' : 'pages'}
          </Text>
        </div>
      </div>

      <div className={classes.grid}>
        {sortPagesByRecentlyUpdated(pages).map((page) => (
          <PageCard
            key={page.id}
            page={page}
            onOpen={onOpen}
            onDuplicate={onDuplicate}
            onDelete={onDelete}
          />
        ))}
      </div>
    </Stack>
  )
}
