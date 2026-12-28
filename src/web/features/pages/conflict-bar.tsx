import { Alert, Button, Group, Stack, Text } from '@mantine/core'
import { IconAlertTriangle } from '@tabler/icons-react'
import type { ConflictChoice, ConflictRecord } from '../../services/pages-conflict.js'

export interface ConflictBarProps {
  readonly record: ConflictRecord
  readonly resolving: boolean
  readonly error?: string | null
  readonly onResolve: (choice: ConflictChoice) => void
}

/**
 * Shared conflict resolution bar rendered inside `PageWorkspace` (covering all
 * six text workspaces, File Note, and QuickEditDialog). Explicit user actions
 * only — never triggers automatic retries.
 */
export function ConflictBar({
  record,
  resolving,
  error,
  onResolve
}: ConflictBarProps): JSX.Element | null {
  if (record.dismissed) {
    return (
      <Alert
        color="orange"
        variant="light"
        icon={<IconAlertTriangle size={16} />}
        py="xs"
        data-testid="page-conflict-dismissed-bar"
      >
        <Group justify="space-between" gap="xs" wrap="nowrap">
          <Text size="xs" fw={500}>
            {record.serverMissing
              ? 'Page deleted elsewhere — autosave is paused.'
              : 'Unresolved conflict — autosave is paused.'}
          </Text>
          <Button
            size="compact-xs"
            variant="light"
            color="orange"
            disabled={resolving}
            onClick={() => onResolve('reopen')}
            data-testid="conflict-reopen"
          >
            Resolve conflict
          </Button>
        </Group>
      </Alert>
    )
  }

  return (
    <Alert
      color="orange"
      variant="light"
      icon={<IconAlertTriangle size={16} />}
      data-testid="page-conflict-bar"
    >
      <Stack gap="xs">
        <Text size="sm" fw={500}>
          {record.serverMissing
            ? 'This page was deleted elsewhere. Your unsaved edits are still here.'
            : record.message || 'This page was changed elsewhere, so your changes were not saved.'}
        </Text>
        {error ? (
          <Text size="xs" c="red" data-testid="page-conflict-error">
            {error}
          </Text>
        ) : null}
        <Group gap="xs" wrap="wrap">
          {!record.serverMissing && (
            <>
              <Button
                size="compact-xs"
                color="orange"
                loading={resolving}
                disabled={resolving}
                onClick={() => onResolve('overwrite')}
                data-testid="conflict-overwrite"
              >
                Overwrite server with mine
              </Button>
              <Button
                size="compact-xs"
                variant="default"
                disabled={resolving}
                onClick={() => onResolve('reload')}
                data-testid="conflict-reload"
              >
                Reload server
              </Button>
            </>
          )}
          <Button
            size="compact-xs"
            variant="light"
            disabled={resolving}
            onClick={() => onResolve('duplicate')}
            data-testid="conflict-duplicate"
          >
            Save mine as duplicate
          </Button>
          <Button
            size="compact-xs"
            variant="subtle"
            color="gray"
            disabled={resolving}
            onClick={() => onResolve('dismiss')}
            data-testid="conflict-dismiss"
          >
            Dismiss
          </Button>
        </Group>
      </Stack>
    </Alert>
  )
}
