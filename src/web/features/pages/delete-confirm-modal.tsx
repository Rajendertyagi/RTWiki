import { Button, Group, Modal, Stack, Text } from '@mantine/core'
import { LAYOUT, UI_TEXT } from '../../config/index.js'

interface DeleteConfirmModalProps {
  opened: boolean
  pageTitle: string
  /**
   * Number of pages being moved to Trash. Above 1 the modal renders the
   * counted bulk copy (title, body and button); at 1 or absent it keeps the
   * single-page copy exactly as before.
   */
  count?: number
  /** True while the delete request is in flight; disables both actions so a
   * second click cannot fire a duplicate (batch) delete. */
  confirming?: boolean
  onClose: () => void
  onConfirm: () => Promise<void>
}

export function DeleteConfirmModal({
  opened,
  pageTitle,
  count,
  confirming,
  onClose,
  onConfirm
}: DeleteConfirmModalProps): JSX.Element {
  const bulk = count !== undefined && count > 1
  const counted = (template: string): string => template.replace('{count}', String(count ?? 0))
  return (
    <Modal
      opened={opened}
      onClose={onClose}
      title={bulk ? counted(UI_TEXT.bulkDeleteTitle) : UI_TEXT.deleteTitle}
      centered
      zIndex={LAYOUT.confirmZIndex}
    >
      <Stack gap="md">
        <Text size="sm">
          {bulk ? counted(UI_TEXT.bulkDeleteConfirmation) : UI_TEXT.deleteConfirmation}
        </Text>
        {!bulk && pageTitle ? (
          <Text size="sm" fw={600}>
            {pageTitle}
          </Text>
        ) : null}
        <Group justify="flex-end" gap="sm">
          <Button variant="subtle" disabled={confirming} onClick={onClose}>
            {UI_TEXT.cancelButton}
          </Button>
          <Button color="red" disabled={confirming} loading={confirming} onClick={onConfirm}>
            {bulk ? counted(UI_TEXT.bulkDeleteButton) : UI_TEXT.deleteButton}
          </Button>
        </Group>
      </Stack>
    </Modal>
  )
}
