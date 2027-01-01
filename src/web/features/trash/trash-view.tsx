import {
  ActionIcon,
  Badge,
  Button,
  Card,
  Checkbox,
  Container,
  Group,
  Modal,
  Stack,
  Table,
  Tabs,
  Text,
  Title,
  Tooltip
} from '@mantine/core'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import {
  IconArrowBackUp,
  IconCode,
  IconFileText,
  IconHierarchy,
  IconPaperclip,
  IconTrash,
  IconTrashX
} from '@tabler/icons-react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { EmptyState } from '../../components/workspace-state.js'
import { UI_TEXT } from '../../config/index.js'
import { requestJson } from '../../services/http.js'
import { batchRestorePages, restorePage } from '../../services/pages-api.js'
import { useAppQueryClient } from '../../services/query-client.js'
import {
  attachmentQueries,
  attachmentQueryKeys,
  pageQueries,
  pageQueryKeys
} from '../../services/query-options.js'
import { PAGE_TYPE_REGISTRY, type PageTypeIconKey } from '../pages/page-type-registry.js'
import classes from './trash-view.module.css'

/**
 * This surface's icon choices, keyed by the registry's semantic icon key.
 * The tree uses different glyphs for the same types; keeping the component map
 * local preserves that while the type → icon-class decision stays in one place.
 */
const TRASH_TYPE_ICONS: Record<PageTypeIconKey, typeof IconFileText> = {
  document: IconFileText,
  html: IconCode,
  markdown: IconFileText,
  diagram: IconHierarchy,
  code: IconCode,
  file: IconFileText,
  render: IconCode
}

interface TrashViewProps {
  /**
   * Called once after a restore (single-row or batch, success or partial
   * failure) so the App refreshes the sidebar page tree exactly once per
   * batch instead of once per restored page. The App's handler ignores the
   * ids and refreshes the whole tree; on a partial failure the exact
   * committed subset is unknown (the chunked client throws away earlier
   * chunks' restored ids), so the attempted ids are passed as the refresh
   * trigger and the whole-tree refresh reconciles reality.
   */
  onRestorePages?: (pageIds: string[]) => void
}

type TrashTab = 'pages' | 'attachments'

const EMPTY_PAGES: PageSummary[] = []

export function TrashView({ onRestorePages }: TrashViewProps): JSX.Element {
  const queryClient = useAppQueryClient()
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null)
  // Bulk-restore selection (pages tab): ids ticked for one counted restore.
  // Pruned whenever the trash list is refetched, so a page restored or
  // permanently deleted elsewhere can never linger as a phantom selection.
  const [selectedPageIds, setSelectedPageIds] = useState<ReadonlySet<string>>(new Set())
  const [confirmRestoreSelected, setConfirmRestoreSelected] = useState(false)
  // The header badge reports the collection the reader is actually looking at,
  // so the tab has to be controlled rather than left to Mantine's internal state.
  const [activeTab, setActiveTab] = useState<TrashTab>('pages')
  const [confirmPurgeId, setConfirmPurgeId] = useState<string | null>(null)
  const [pageActionError, setPageActionError] = useState<string | null>(null)
  const [attachmentActionError, setAttachmentActionError] = useState<string | null>(null)

  const trashedPagesQuery = useQuery(pageQueries.trash(), queryClient)
  const trashedAttachmentsQuery = useQuery(attachmentQueries.trash(), queryClient)

  const trashedPages = trashedPagesQuery.data?.pages ?? EMPTY_PAGES
  const loading = trashedPagesQuery.isPending
  const error =
    pageActionError ??
    (trashedPagesQuery.isError
      ? trashedPagesQuery.error instanceof Error
        ? trashedPagesQuery.error.message
        : String(trashedPagesQuery.error)
      : null)

  const trashedAttachments = trashedAttachmentsQuery.data ?? []
  const attachmentsLoading = trashedAttachmentsQuery.isPending
  const attachmentsError =
    attachmentActionError ?? (trashedAttachmentsQuery.isError ? UI_TEXT.attachmentLoadFailed : null)

  useEffect(() => {
    const pages = trashedPagesQuery.data?.pages
    if (!pages) return
    setSelectedPageIds((prev) => {
      const present = new Set(pages.map((page) => page.id))
      const pruned = new Set([...prev].filter((id) => present.has(id)))
      return pruned.size === prev.size ? prev : pruned
    })
  }, [trashedPagesQuery.data])

  const removeFromSelection = (id: string): void => {
    setSelectedPageIds((prev) => {
      if (!prev.has(id)) return prev
      const next = new Set(prev)
      next.delete(id)
      return next
    })
  }

  const invalidateAfterPageTrashChange = async (): Promise<void> => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: pageQueryKeys.trash() }),
      queryClient.invalidateQueries({ queryKey: pageQueryKeys.tree() }),
      queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() }),
      queryClient.invalidateQueries({ queryKey: pageQueryKeys.links() })
    ])
  }

  const restorePageMutation = useMutation(
    {
      mutationFn: (id: string) => restorePage(id),
      onSuccess: async (_data, id) => {
        setPageActionError(null)
        removeFromSelection(id)
        await invalidateAfterPageTrashChange()
        onRestorePages?.([id])
      },
      onError: (err: unknown) => {
        setPageActionError(err instanceof Error ? err.message : String(err))
      }
    },
    queryClient
  )

  const batchRestoreMutation = useMutation(
    {
      mutationFn: (ids: string[]) => batchRestorePages(ids),
      onSuccess: async (restoredIds) => {
        setConfirmRestoreSelected(false)
        setSelectedPageIds(new Set())
        setPageActionError(null)
        await invalidateAfterPageTrashChange()
        onRestorePages?.(restoredIds)
      },
      onError: async (_err, ids) => {
        setConfirmRestoreSelected(false)
        await invalidateAfterPageTrashChange()
        onRestorePages?.(ids)
        setPageActionError(UI_TEXT.trashRestoreFailed)
      }
    },
    queryClient
  )

  const permanentDeletePageMutation = useMutation(
    {
      mutationFn: async (id: string) => {
        // The query parameter is the deliberate speed bump for every irreversible
        // delete, exactly as the attachment purge below does. The server refuses
        // the call with 400 confirmation_required without it.
        const url = `/api/pages/${encodeURIComponent(id)}/permanent?confirm=permanent`
        await requestJson<void>(url, {
          method: 'DELETE',
          fallbackError: 'Failed to permanently delete page'
        })
      },
      onSuccess: async (_data, id) => {
        setPageActionError(null)
        removeFromSelection(id)
        setConfirmDeleteId(null)
        await invalidateAfterPageTrashChange()
      },
      onError: (err: unknown) => {
        setPageActionError(err instanceof Error ? err.message : String(err))
      }
    },
    queryClient
  )

  const restoreAttachmentMutation = useMutation(
    {
      mutationFn: async (id: string) => {
        const url = `/api/attachments/${encodeURIComponent(id)}/restore`
        await requestJson<void>(url, { method: 'POST' })
      },
      onSuccess: async () => {
        setAttachmentActionError(null)
        await queryClient.invalidateQueries({ queryKey: attachmentQueryKeys.trash() })
      },
      onError: () => {
        setAttachmentActionError(UI_TEXT.attachmentRestoreFailed)
      }
    },
    queryClient
  )

  const purgeAttachmentMutation = useMutation(
    {
      mutationFn: async (id: string) => {
        // The query parameter is the deliberate speed bump for every irreversible
        // delete. It is sent only after the confirmation modal was accepted.
        const url = `/api/attachments/${encodeURIComponent(id)}/permanent?confirm=permanent`
        await requestJson<void>(url, { method: 'DELETE' })
      },
      onSuccess: async () => {
        setConfirmPurgeId(null)
        setAttachmentActionError(null)
        await queryClient.invalidateQueries({ queryKey: attachmentQueryKeys.trash() })
      },
      onError: () => {
        setAttachmentActionError(UI_TEXT.attachmentPurgeFailed)
      }
    },
    queryClient
  )

  const restoring = batchRestoreMutation.isPending

  const handleRestore = (id: string): void => restorePageMutation.mutate(id)

  const togglePageSelection = (id: string, selected: boolean): void => {
    setSelectedPageIds((prev) => {
      const next = new Set(prev)
      if (selected) next.add(id)
      else next.delete(id)
      return next
    })
  }

  const toggleAllPageSelection = (selected: boolean): void => {
    setSelectedPageIds(selected ? new Set(trashedPages.map((page) => page.id)) : new Set())
  }

  const handleRestoreSelected = (): void => {
    if (restoring || selectedPageIds.size === 0) return
    setPageActionError(null)
    batchRestoreMutation.mutate([...selectedPageIds])
  }

  const handlePermanentDelete = (id: string): void => permanentDeletePageMutation.mutate(id)

  const handleRestoreAttachment = (id: string): void => {
    setAttachmentActionError(null)
    restoreAttachmentMutation.mutate(id)
  }

  const handlePurgeAttachment = (id: string): void => {
    setAttachmentActionError(null)
    purgeAttachmentMutation.mutate(id)
  }

  const renderTypeIcon = (type: PageSummary['pageType']): JSX.Element => {
    const Icon = TRASH_TYPE_ICONS[PAGE_TYPE_REGISTRY[type].iconKey]
    return <Icon size={16} />
  }

  const allPagesSelected =
    trashedPages.length > 0 && trashedPages.every((page) => selectedPageIds.has(page.id))
  const somePagesSelected = trashedPages.some((page) => selectedPageIds.has(page.id))
  const countedRestore = (template: string): string =>
    template.replace('{count}', String(selectedPageIds.size))

  const activeCount = activeTab === 'pages' ? trashedPages.length : trashedAttachments.length
  const countNoun =
    activeTab === 'pages'
      ? activeCount === 1
        ? UI_TEXT.trashCountPage
        : UI_TEXT.trashCountPages
      : activeCount === 1
        ? UI_TEXT.trashCountAttachment
        : UI_TEXT.trashCountAttachments

  return (
    <Container size="lg" py="md">
      <Stack gap="md">
        <Group justify="space-between" align="center">
          <Group gap="xs">
            <IconTrash size={24} color="var(--mantine-color-gray-6)" />
            <Title order={2}>{UI_TEXT.trashTitle}</Title>
          </Group>
          <Badge variant="light" color="gray" data-testid="trash-count-badge">
            {activeCount} {countNoun}
          </Badge>
        </Group>

        <Tabs
          value={activeTab}
          onChange={(value) => {
            if (value === 'pages' || value === 'attachments') setActiveTab(value)
          }}
          variant="outline"
        >
          <Tabs.List>
            <Tabs.Tab value="pages" leftSection={<IconFileText size={16} />}>
              {UI_TEXT.trashTabPages}
            </Tabs.Tab>
            <Tabs.Tab value="attachments" leftSection={<IconPaperclip size={16} />}>
              {UI_TEXT.trashTabAttachments}
            </Tabs.Tab>
          </Tabs.List>

          <Tabs.Panel value="pages" pt="md">
            {error ? (
              <Text c="red" size="sm">
                {error}
              </Text>
            ) : null}

            {loading ? (
              <Text size="sm" c="dimmed">
                {UI_TEXT.loadingPages}
              </Text>
            ) : trashedPages.length === 0 ? (
              <EmptyState
                icon={<IconTrash size={48} />}
                title={UI_TEXT.trashEmpty}
                description={UI_TEXT.trashEmptySubtitle}
                testId="trash-empty"
              />
            ) : (
              <Stack gap="sm">
                <Group justify="flex-end">
                  <Button
                    size="xs"
                    variant="light"
                    disabled={selectedPageIds.size === 0}
                    data-testid="trash-restore-selected"
                    onClick={() => setConfirmRestoreSelected(true)}
                  >
                    {countedRestore(UI_TEXT.trashRestoreSelected)}
                  </Button>
                </Group>
                <Card withBorder padding={0} radius="md">
                  <Table highlightOnHover verticalSpacing="sm">
                    <Table.Thead>
                      <Table.Tr>
                        <Table.Th>
                          <Checkbox
                            aria-label={UI_TEXT.trashSelectAllPages}
                            checked={allPagesSelected}
                            indeterminate={somePagesSelected && !allPagesSelected}
                            onChange={(event) =>
                              toggleAllPageSelection(event.currentTarget.checked)
                            }
                          />
                        </Table.Th>
                        <Table.Th>{UI_TEXT.trashColumnTitle}</Table.Th>
                        <Table.Th>{UI_TEXT.trashColumnType}</Table.Th>
                        <Table.Th>{UI_TEXT.trashColumnDeletedAt}</Table.Th>
                        <Table.Th className={classes.actionsCell}>
                          {UI_TEXT.trashColumnActions}
                        </Table.Th>
                      </Table.Tr>
                    </Table.Thead>
                    <Table.Tbody>
                      {trashedPages.map((page) => (
                        <Table.Tr key={page.id}>
                          <Table.Td>
                            <Checkbox
                              aria-label={UI_TEXT.trashSelectPage.replace(
                                '{title}',
                                page.title || UI_TEXT.untitledPage
                              )}
                              checked={selectedPageIds.has(page.id)}
                              onChange={(event) =>
                                togglePageSelection(page.id, event.currentTarget.checked)
                              }
                            />
                          </Table.Td>
                          <Table.Td>
                            <Group gap="xs">
                              {renderTypeIcon(page.pageType)}
                              <Text fw={500} size="sm">
                                {page.title || UI_TEXT.untitledPage}
                              </Text>
                            </Group>
                          </Table.Td>
                          <Table.Td>
                            <Badge variant="subtle" size="sm" tt="capitalize">
                              {page.pageType}
                            </Badge>
                          </Table.Td>
                          <Table.Td>
                            <Text size="xs" c="dimmed">
                              {page.deletedAt ? new Date(page.deletedAt).toLocaleString() : '-'}
                            </Text>
                          </Table.Td>
                          <Table.Td className={classes.actionsCell}>
                            <Group gap="xs" justify="flex-end">
                              <Tooltip label={UI_TEXT.restoreAction}>
                                <ActionIcon
                                  className={classes.actionButton}
                                  variant="light"
                                  size="sm"
                                  aria-label={UI_TEXT.restoreAction}
                                  onClick={() => void handleRestore(page.id)}
                                >
                                  <IconArrowBackUp size={16} />
                                </ActionIcon>
                              </Tooltip>
                              <Tooltip label={UI_TEXT.permanentDeleteAction}>
                                <ActionIcon
                                  className={classes.actionButton}
                                  variant="light"
                                  color="red"
                                  size="sm"
                                  aria-label={UI_TEXT.permanentDeleteAction}
                                  onClick={() => setConfirmDeleteId(page.id)}
                                >
                                  <IconTrashX size={16} />
                                </ActionIcon>
                              </Tooltip>
                            </Group>
                          </Table.Td>
                        </Table.Tr>
                      ))}
                    </Table.Tbody>
                  </Table>
                </Card>
              </Stack>
            )}
          </Tabs.Panel>

          <Tabs.Panel value="attachments" pt="md">
            {attachmentsError ? (
              <Text c="red" size="sm">
                {attachmentsError}
              </Text>
            ) : null}

            {attachmentsLoading ? (
              <Text size="sm" c="dimmed">
                {UI_TEXT.loadingAttachments}
              </Text>
            ) : trashedAttachments.length === 0 ? (
              <EmptyState
                icon={<IconPaperclip size={48} />}
                title={UI_TEXT.trashAttachmentsEmpty}
                description={UI_TEXT.trashAttachmentsEmptySubtitle}
                testId="trash-empty"
              />
            ) : (
              <Card withBorder padding={0} radius="md">
                <Table highlightOnHover verticalSpacing="sm">
                  <Table.Thead>
                    <Table.Tr>
                      <Table.Th>{UI_TEXT.trashColumnName}</Table.Th>
                      <Table.Th>{UI_TEXT.trashColumnType}</Table.Th>
                      <Table.Th>{UI_TEXT.trashColumnDeletedAt}</Table.Th>
                      <Table.Th className={classes.actionsCell}>
                        {UI_TEXT.trashColumnActions}
                      </Table.Th>
                    </Table.Tr>
                  </Table.Thead>
                  <Table.Tbody>
                    {trashedAttachments.map((attachment) => (
                      <Table.Tr key={attachment.id}>
                        <Table.Td>
                          <Group gap="xs">
                            <IconPaperclip size={16} />
                            <Stack gap={0}>
                              <Text fw={500} size="sm">
                                {attachment.originalName}
                              </Text>
                              <Text size="xs" c="dimmed">
                                {attachment.mimeType}
                              </Text>
                            </Stack>
                          </Group>
                        </Table.Td>
                        <Table.Td>
                          <Badge variant="subtle" size="sm" tt="capitalize">
                            {attachment.kind}
                          </Badge>
                        </Table.Td>
                        <Table.Td>
                          <Text size="xs" c="dimmed">
                            {attachment.deletedAt
                              ? new Date(attachment.deletedAt).toLocaleString()
                              : '-'}
                          </Text>
                        </Table.Td>
                        <Table.Td className={classes.actionsCell}>
                          <Group gap="xs" justify="flex-end">
                            <Tooltip label={UI_TEXT.attachmentRestoreLabel}>
                              <ActionIcon
                                className={classes.actionButton}
                                variant="light"
                                size="sm"
                                aria-label={UI_TEXT.attachmentRestoreLabel}
                                onClick={() => void handleRestoreAttachment(attachment.id)}
                              >
                                <IconArrowBackUp size={16} />
                              </ActionIcon>
                            </Tooltip>
                            <Tooltip label={UI_TEXT.attachmentPurgeLabel}>
                              <ActionIcon
                                className={classes.actionButton}
                                variant="light"
                                color="red"
                                size="sm"
                                aria-label={UI_TEXT.attachmentPurgeLabel}
                                onClick={() => setConfirmPurgeId(attachment.id)}
                              >
                                <IconTrashX size={16} />
                              </ActionIcon>
                            </Tooltip>
                          </Group>
                        </Table.Td>
                      </Table.Tr>
                    ))}
                  </Table.Tbody>
                </Table>
              </Card>
            )}
          </Tabs.Panel>
        </Tabs>
      </Stack>

      <Modal
        opened={confirmDeleteId !== null}
        onClose={() => setConfirmDeleteId(null)}
        title={UI_TEXT.permanentDeleteAction}
        centered
      >
        <Stack gap="md">
          <Text size="sm">{UI_TEXT.permanentDeleteConfirmation}</Text>
          <Group justify="flex-end" gap="xs">
            <Button variant="default" onClick={() => setConfirmDeleteId(null)}>
              {UI_TEXT.cancelButton}
            </Button>
            <Button
              color="red"
              onClick={() => {
                if (confirmDeleteId) void handlePermanentDelete(confirmDeleteId)
              }}
            >
              {UI_TEXT.permanentDeleteAction}
            </Button>
          </Group>
        </Stack>
      </Modal>

      <Modal
        opened={confirmRestoreSelected}
        onClose={() => {
          if (!restoring) setConfirmRestoreSelected(false)
        }}
        title={countedRestore(UI_TEXT.trashRestoreConfirmTitle)}
        centered
      >
        <Stack gap="md">
          <Text size="sm">{countedRestore(UI_TEXT.trashRestoreConfirmMessage)}</Text>
          <Group justify="flex-end" gap="xs">
            <Button
              variant="default"
              disabled={restoring}
              onClick={() => setConfirmRestoreSelected(false)}
            >
              {UI_TEXT.cancelButton}
            </Button>
            <Button
              disabled={restoring}
              loading={restoring}
              onClick={() => {
                void handleRestoreSelected()
              }}
            >
              {countedRestore(UI_TEXT.trashRestoreConfirmButton)}
            </Button>
          </Group>
        </Stack>
      </Modal>

      <Modal
        opened={confirmPurgeId !== null}
        onClose={() => setConfirmPurgeId(null)}
        title={UI_TEXT.attachmentPurgeTitle}
        centered
      >
        <Stack gap="md">
          <Text size="sm">{UI_TEXT.attachmentPurgeConfirmation}</Text>
          <Group justify="flex-end" gap="xs">
            <Button variant="default" onClick={() => setConfirmPurgeId(null)}>
              {UI_TEXT.cancelButton}
            </Button>
            <Button
              color="red"
              onClick={() => {
                if (confirmPurgeId) void handlePurgeAttachment(confirmPurgeId)
              }}
            >
              {UI_TEXT.attachmentPurgeLabel}
            </Button>
          </Group>
        </Stack>
      </Modal>
    </Container>
  )
}
