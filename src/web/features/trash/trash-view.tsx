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
import type { Page } from '@rtwiki/shared/contracts/pages'
import {
  IconArrowBackUp,
  IconCode,
  IconFileText,
  IconHierarchy,
  IconPaperclip,
  IconTrash,
  IconTrashX
} from '@tabler/icons-react'
import { useCallback, useEffect, useState } from 'react'
import { EmptyState } from '../../components/workspace-state.js'
import { UI_TEXT } from '../../config/index.js'
import { batchRestorePages } from '../../services/pages-api.js'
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

/**
 * The trash list as returned by `GET /api/attachments/trash`.
 *
 * Kept local to this feature because the attachment trash endpoints are not yet
 * represented by a shared contract. The fields are exactly those the list needs
 * to render; `deletedAt` is nullable because a row can be restored between the
 * list read and the render.
 */
interface TrashedAttachment {
  id: string
  originalName: string
  mimeType: string
  kind: string
  byteSize: number
  deletedAt: string | null
}

type TrashTab = 'pages' | 'attachments'

export function TrashView({ onRestorePages }: TrashViewProps): JSX.Element {
  const [trashedPages, setTrashedPages] = useState<Page[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null)
  // Bulk-restore selection (pages tab): ids ticked for one counted restore.
  // Pruned whenever the trash list is refetched, so a page restored or
  // permanently deleted elsewhere can never linger as a phantom selection.
  const [selectedPageIds, setSelectedPageIds] = useState<ReadonlySet<string>>(new Set())
  const [confirmRestoreSelected, setConfirmRestoreSelected] = useState(false)
  // True while a batch restore is in flight: disables (and shows loading on)
  // the confirmation modal's actions so a double-click cannot fire a
  // duplicate batch, mirroring DeleteConfirmModal's `confirming` pattern.
  const [restoring, setRestoring] = useState(false)
  // The header badge reports the collection the reader is actually looking at,
  // so the tab has to be controlled rather than left to Mantine's internal state.
  const [activeTab, setActiveTab] = useState<TrashTab>('pages')

  const [trashedAttachments, setTrashedAttachments] = useState<TrashedAttachment[]>([])
  const [attachmentsLoading, setAttachmentsLoading] = useState(true)
  const [attachmentsError, setAttachmentsError] = useState<string | null>(null)
  const [confirmPurgeId, setConfirmPurgeId] = useState<string | null>(null)

  // Stable identity so the effect below can depend on it. It closes over nothing
  // but the state setters, which are themselves stable, so an empty dependency
  // list is accurate rather than merely convenient.
  const fetchTrash = useCallback(async (): Promise<void> => {
    setLoading(true)
    setError(null)
    try {
      const res = await fetch('/api/pages/trash')
      if (!res.ok) {
        throw new Error('Failed to fetch trashed pages')
      }
      const data = (await res.json()) as { pages: Page[] }
      setTrashedPages(data.pages)
      setSelectedPageIds((prev) => {
        const present = new Set(data.pages.map((page) => page.id))
        const pruned = new Set([...prev].filter((id) => present.has(id)))
        return pruned.size === prev.size ? prev : pruned
      })
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setLoading(false)
    }
  }, [])

  const fetchTrashedAttachments = useCallback(async (): Promise<void> => {
    setAttachmentsLoading(true)
    setAttachmentsError(null)
    try {
      const res = await fetch('/api/attachments/trash')
      if (!res.ok) throw new Error(UI_TEXT.attachmentLoadFailed)
      const data = (await res.json()) as { attachments: TrashedAttachment[] }
      setTrashedAttachments(data.attachments)
    } catch {
      // A transport failure and a refused response both leave the list empty;
      // one clear sentence is more useful than a raw network error string.
      setAttachmentsError(UI_TEXT.attachmentLoadFailed)
    } finally {
      setAttachmentsLoading(false)
    }
  }, [])

  useEffect(() => {
    void fetchTrash()
  }, [fetchTrash])

  useEffect(() => {
    void fetchTrashedAttachments()
  }, [fetchTrashedAttachments])

  const handleRestore = async (id: string): Promise<void> => {
    try {
      const res = await fetch(`/api/pages/${id}/restore`, { method: 'POST' })
      if (!res.ok) throw new Error('Failed to restore page')
      setTrashedPages((prev) => prev.filter((p) => p.id !== id))
      setSelectedPageIds((prev) => {
        if (!prev.has(id)) return prev
        const next = new Set(prev)
        next.delete(id)
        return next
      })
      onRestorePages?.([id])
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }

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

  /**
   * Bulk restore of the ticked pages through the chunked batch-restore API.
   * On success the selection clears and both lists refresh: the trash list
   * from the server (the batch may have skipped ids) and the page tree via
   * a single `onRestorePages` call carrying every restored id, exactly as
   * the single-row restore does — one tree refresh per batch, not one per
   * page. On failure a later chunk may have failed after earlier chunks
   * committed, so the trash list is refetched AND the page tree refreshed
   * to reconcile before the error is shown.
   */
  const handleRestoreSelected = async (): Promise<void> => {
    if (restoring) return
    const ids = [...selectedPageIds]
    if (ids.length === 0) return
    setRestoring(true)
    setError(null)
    try {
      const restoredIds = await batchRestorePages(ids)
      setConfirmRestoreSelected(false)
      setSelectedPageIds(new Set())
      await fetchTrash()
      onRestorePages?.(restoredIds)
    } catch {
      setConfirmRestoreSelected(false)
      await fetchTrash()
      onRestorePages?.(ids)
      setError(UI_TEXT.trashRestoreFailed)
    } finally {
      setRestoring(false)
    }
  }

  const handlePermanentDelete = async (id: string): Promise<void> => {
    try {
      // The query parameter is the deliberate speed bump for every irreversible
      // delete, exactly as the attachment purge below does. The server refuses
      // the call with 400 confirmation_required without it.
      const res = await fetch(`/api/pages/${id}/permanent?confirm=permanent`, {
        method: 'DELETE'
      })
      if (!res.ok) throw new Error('Failed to permanently delete page')
      setTrashedPages((prev) => prev.filter((p) => p.id !== id))
      setSelectedPageIds((prev) => {
        if (!prev.has(id)) return prev
        const next = new Set(prev)
        next.delete(id)
        return next
      })
      setConfirmDeleteId(null)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  const handleRestoreAttachment = async (id: string): Promise<void> => {
    setAttachmentsError(null)
    try {
      const res = await fetch(`/api/attachments/${id}/restore`, { method: 'POST' })
      if (!res.ok) throw new Error(UI_TEXT.attachmentRestoreFailed)
      await fetchTrashedAttachments()
    } catch {
      setAttachmentsError(UI_TEXT.attachmentRestoreFailed)
    }
  }

  const handlePurgeAttachment = async (id: string): Promise<void> => {
    setAttachmentsError(null)
    try {
      // The query parameter is the deliberate speed bump for every irreversible
      // delete. It is sent only after the confirmation modal was accepted.
      const res = await fetch(`/api/attachments/${id}/permanent?confirm=permanent`, {
        method: 'DELETE'
      })
      if (!res.ok) throw new Error(UI_TEXT.attachmentPurgeFailed)
      setConfirmPurgeId(null)
      await fetchTrashedAttachments()
    } catch {
      setAttachmentsError(UI_TEXT.attachmentPurgeFailed)
    }
  }

  const renderTypeIcon = (type: Page['pageType']): JSX.Element => {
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
