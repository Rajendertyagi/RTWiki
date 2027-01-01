import {
  ActionIcon,
  Alert,
  Badge,
  Button,
  Drawer,
  Group,
  Loader,
  Modal,
  Stack,
  Table,
  Text,
  Tooltip
} from '@mantine/core'
import type { RecoveryActor, RevisionCaptureKind } from '@rtwiki/shared/schemas/recovery'
import { IconEye, IconHistory, IconRotateClockwise } from '@tabler/icons-react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { PageTypeIcon } from '../../components/page-type-icon.js'
import { EmptyState } from '../../components/workspace-state.js'
import { UI_TEXT } from '../../config/index.js'
import { useAppQueryClient } from '../../services/query-client.js'
import { pageQueries, pageQueryKeys } from '../../services/query-options.js'
import { knownPageType, type PageRevision, restorePageRevision } from './page-history-api.js'
import classes from './page-history-panel.module.css'

interface PageHistoryPanelProps {
  pageId: string
  opened: boolean
  onClose: () => void
  /** Called after a successful restore so the workspace can refresh content. */
  onRestored?: () => void
}

/** Absolute timestamp with a safe fallback for a malformed stored value. */
function formatTimestamp(value: string): string {
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString()
}

/** Labels come from the dictionary, keyed by the shared capture-kind tuple. */
function captureKindLabel(kind: RevisionCaptureKind): string {
  switch (kind) {
    case 'before_update':
      return UI_TEXT.historyCaptureKindBeforeUpdate
    case 'before_soft_delete':
      return UI_TEXT.historyCaptureKindBeforeSoftDelete
    case 'before_restore':
      return UI_TEXT.historyCaptureKindBeforeRestore
    default:
      return kind
  }
}

/** Labels come from the dictionary, keyed by the shared actor tuple. */
function actorLabel(actor: RecoveryActor): string {
  switch (actor) {
    case 'local-client':
      return UI_TEXT.historyActorLocalClient
    case 'system':
      return UI_TEXT.historyActorSystem
    case 'ai':
      return UI_TEXT.historyActorAi
    default:
      return actor
  }
}

/**
 * Minimal revision history for the active page.
 *
 * The panel is owned by `EditorHeader` rather than the page workspace so the
 * trigger and the panel stay in one authorised change. The drawer portals out
 * of the header, so its placement in the DOM does not affect layout.
 */
export function PageHistoryPanel({
  pageId,
  opened,
  onClose,
  onRestored
}: PageHistoryPanelProps): JSX.Element {
  const queryClient = useAppQueryClient()
  const [success, setSuccess] = useState(false)
  const [previewRevision, setPreviewRevision] = useState<PageRevision | null>(null)
  const [confirmRevision, setConfirmRevision] = useState<PageRevision | null>(null)

  const revisionsQuery = useQuery(
    {
      ...pageQueries.revisions(pageId),
      enabled: opened
    },
    queryClient
  )

  const restoreMutation = useMutation(
    {
      mutationFn: async (revisionId: string) => {
        const result = await restorePageRevision(pageId, revisionId)
        if (!result.ok) {
          // A refused restore never reports success. The expired case gets its own
          // plain-language sentence; every other refusal stays a visible failure.
          if (result.status === 410 && result.code === 'recovery_data_expired') {
            throw new Error(UI_TEXT.historyRecoveryExpired)
          }
          if (result.status === 404) {
            throw new Error(UI_TEXT.historyRestoreUnavailable)
          }
          throw new Error(UI_TEXT.historyRestoreFailed)
        }
        return result
      },
      onSuccess: async () => {
        setPreviewRevision(null)
        setSuccess(true)
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: pageQueryKeys.tree() }),
          queryClient.invalidateQueries({ queryKey: pageQueryKeys.document(pageId), exact: true }),
          queryClient.invalidateQueries({ queryKey: pageQueryKeys.links() }),
          queryClient.invalidateQueries({
            queryKey: pageQueryKeys.pageHistory(pageId),
            exact: true
          })
        ])
        onRestored?.()
      },
      onSettled: () => {
        setConfirmRevision(null)
      }
    },
    queryClient
  )

  useEffect(() => {
    if (opened && pageId) {
      setSuccess(false)
      restoreMutation.reset()
    }
  }, [opened, pageId, restoreMutation.reset])

  const revisions = revisionsQuery.data ?? []
  const loading = revisionsQuery.isPending
  const restoring = restoreMutation.isPending
  const error =
    restoreMutation.error instanceof Error
      ? restoreMutation.error.message
      : revisionsQuery.isError
        ? UI_TEXT.historyLoadFailed
        : null

  const handleRestore = async (revision: PageRevision): Promise<void> => {
    setSuccess(false)
    try {
      await restoreMutation.mutateAsync(revision.id)
    } catch {
      // Error surfaced via restoreMutation.error
    }
  }

  return (
    <>
      <Drawer
        opened={opened}
        onClose={onClose}
        title={UI_TEXT.historyTitle}
        position="right"
        size="md"
        padding="md"
      >
        <Stack gap="md">
          {error ? (
            <Alert color="red">
              <Text size="sm">{error}</Text>
            </Alert>
          ) : null}

          {success ? (
            <Alert color="green" title={UI_TEXT.historyRestoreSuccess}>
              <Text size="sm">{UI_TEXT.historyRestoreRefreshed}</Text>
            </Alert>
          ) : null}

          {loading ? (
            <Loader size="sm" />
          ) : revisions.length === 0 ? (
            <EmptyState
              icon={<IconHistory size={40} />}
              title={UI_TEXT.historyEmpty}
              description={UI_TEXT.historyEmptySubtitle}
            />
          ) : (
            <Table highlightOnHover verticalSpacing="sm">
              <Table.Thead>
                <Table.Tr>
                  <Table.Th>{UI_TEXT.historyColumnCapturedAt}</Table.Th>
                  <Table.Th>{UI_TEXT.pageInfoType}</Table.Th>
                  <Table.Th>{UI_TEXT.historyColumnKind}</Table.Th>
                  <Table.Th>{UI_TEXT.historyColumnActor}</Table.Th>
                  <Table.Th>{UI_TEXT.historyColumnVersion}</Table.Th>
                  <Table.Th className={classes.actionsCell}>
                    {UI_TEXT.historyColumnActions}
                  </Table.Th>
                </Table.Tr>
              </Table.Thead>
              <Table.Tbody>
                {revisions.map((revision) => (
                  <Table.Tr key={revision.id}>
                    <Table.Td>
                      <Text size="xs">{formatTimestamp(revision.capturedAt)}</Text>
                    </Table.Td>
                    <Table.Td>
                      {(() => {
                        const pageType = knownPageType(revision.pageType)
                        if (pageType === null) return <Text size="xs">{revision.pageType}</Text>
                        return (
                          <Group gap={4} wrap="nowrap">
                            <PageTypeIcon pageType={pageType} size={14} />
                            <Text size="xs">{pageTypeLabel(pageType)}</Text>
                          </Group>
                        )
                      })()}
                    </Table.Td>
                    <Table.Td>
                      <Badge variant="subtle" size="sm">
                        {captureKindLabel(revision.captureKind)}
                      </Badge>
                    </Table.Td>
                    <Table.Td>
                      <Text size="xs" c="dimmed">
                        {actorLabel(revision.actor)}
                      </Text>
                    </Table.Td>
                    <Table.Td>
                      <Text size="xs">{revision.version}</Text>
                    </Table.Td>
                    <Table.Td className={classes.actionsCell}>
                      <Group gap="xs" justify="flex-end">
                        <Tooltip label={UI_TEXT.historyPreviewAction}>
                          <ActionIcon
                            className={classes.actionButton}
                            variant="light"
                            size="sm"
                            aria-label={UI_TEXT.historyPreviewAction}
                            onClick={() => setPreviewRevision(revision)}
                          >
                            <IconEye size={16} />
                          </ActionIcon>
                        </Tooltip>
                        <Tooltip label={UI_TEXT.historyRestoreAction}>
                          <ActionIcon
                            className={classes.actionButton}
                            variant="light"
                            color="orange"
                            size="sm"
                            aria-label={UI_TEXT.historyRestoreAction}
                            onClick={() => setConfirmRevision(revision)}
                          >
                            <IconRotateClockwise size={16} />
                          </ActionIcon>
                        </Tooltip>
                      </Group>
                    </Table.Td>
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          )}
        </Stack>
      </Drawer>

      <Modal
        opened={previewRevision !== null}
        onClose={() => setPreviewRevision(null)}
        title={UI_TEXT.historyPreviewTitle}
        centered
        size="lg"
      >
        {previewRevision ? (
          <Stack gap="sm">
            <Text fw={600}>{previewRevision.title || UI_TEXT.untitledPage}</Text>
            <Group gap="xs">
              {(() => {
                const pageType = knownPageType(previewRevision.pageType)
                if (pageType === null) return null
                return (
                  <Badge
                    variant="subtle"
                    size="sm"
                    leftSection={<PageTypeIcon pageType={pageType} size={12} />}
                  >
                    {pageTypeLabel(pageType)}
                  </Badge>
                )
              })()}
              <Badge variant="subtle" size="sm">
                {captureKindLabel(previewRevision.captureKind)}
              </Badge>
              <Badge variant="subtle" size="sm">
                {actorLabel(previewRevision.actor)}
              </Badge>
              <Text size="xs" c="dimmed">
                {UI_TEXT.historyColumnVersion} {previewRevision.version}
              </Text>
              <Text size="xs" c="dimmed">
                {formatTimestamp(previewRevision.capturedAt)}
              </Text>
            </Group>
            <Text size="sm" fw={500}>
              {UI_TEXT.historyPreviewContentLabel}
            </Text>
            {previewRevision.content ? (
              <Text
                className={classes.contentPreview}
                size="xs"
                ff="monospace"
                c="dimmed"
                lineClamp={8}
              >
                {previewRevision.content}
              </Text>
            ) : (
              <Text size="sm" c="dimmed">
                {UI_TEXT.historyPreviewNoContent}
              </Text>
            )}
            <Group justify="flex-end" gap="xs">
              <Button variant="default" onClick={() => setPreviewRevision(null)}>
                {UI_TEXT.cancelButton}
              </Button>
            </Group>
          </Stack>
        ) : null}
      </Modal>

      <Modal
        opened={confirmRevision !== null}
        onClose={() => setConfirmRevision(null)}
        title={UI_TEXT.historyRestoreConfirmTitle}
        centered
      >
        <Stack gap="md">
          <Text size="sm">{UI_TEXT.historyRestoreConfirmMessage}</Text>
          <Group justify="flex-end" gap="xs">
            <Button variant="default" onClick={() => setConfirmRevision(null)}>
              {UI_TEXT.cancelButton}
            </Button>
            <Button
              color="orange"
              loading={restoring}
              onClick={() => {
                if (confirmRevision) void handleRestore(confirmRevision)
              }}
            >
              {UI_TEXT.historyRestoreConfirmButton}
            </Button>
          </Group>
        </Stack>
      </Modal>
    </>
  )
}
