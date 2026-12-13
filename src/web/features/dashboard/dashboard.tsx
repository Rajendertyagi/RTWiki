import { Alert, Loader, ScrollArea, Stack, Text, Title } from '@mantine/core'
import type { Page } from '@rtwiki/shared/contracts/pages'
import { IconAlertCircle } from '@tabler/icons-react'
import { UI_TEXT } from '../../config/index.js'
import classes from './dashboard.module.css'
import { EmptyState } from './empty-state.js'
import { PageCard } from './page-card.js'

interface DashboardProps {
  pages: Page[]
  loading: boolean
  error: string | null
  onOpen: (id: string) => void
  onDuplicate: (id: string) => void
  onDelete: (id: string) => void
  onCreateRich: () => void
  onCreateHtml: () => void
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
    return (
      <Stack align="center" gap="sm" py="xl">
        <Loader size="sm" />
        <Text size="sm" c="dimmed">
          {UI_TEXT.loadingPages}
        </Text>
      </Stack>
    )
  }

  if (error) {
    return (
      <Alert
        icon={<IconAlertCircle size={16} />}
        color="red"
        variant="light"
        title={UI_TEXT.errorTitle}
      >
        {error}
      </Alert>
    )
  }

  if (pages.length === 0) {
    return <EmptyState onCreateRich={onCreateRich} onCreateHtml={onCreateHtml} />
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
        {pages.map((page) => (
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
