import { Alert, Button, Group, Stack, Text } from '@mantine/core'
import { useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import type { RestoreOperationController } from '../../hooks/use-restore-operation.js'
import { isRecoverableOpenFailed } from '../../hooks/use-restore-operation.js'
import { isNativeMode } from '../../services/native-bridge.js'

type RestoreBannerRestore = Pick<
  RestoreOperationController,
  | 'operation'
  | 'startupOutcome'
  | 'startupRecovery'
  | 'restoreReady'
  | 'statusUnavailable'
  | 'reconciling'
  | 'retryReadOnlyStatus'
>

interface RestoreStatusBannerProps {
  restore: RestoreBannerRestore
}

async function quitDesktop(): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core')
  await invoke('quit_application')
}

function formatInvokeError(err: unknown): string {
  if (typeof err === 'string' && err.trim().length > 0) {
    return err.trim()
  }
  if (err instanceof Error && err.message.trim().length > 0) {
    return err.message.trim()
  }
  if (
    err &&
    typeof err === 'object' &&
    typeof (err as { message?: unknown }).message === 'string' &&
    (err as { message: string }).message.trim().length > 0
  ) {
    return (err as { message: string }).message.trim()
  }
  return 'Could not quit RTWiki. Please close the window manually.'
}

const RENDERABLE_RESTORE_STATES = new Set([
  'starting',
  'running',
  'succeeded',
  'needs_recovery',
  'outcome-unknown',
  'failed'
])

/**
 * Exact visibility predicate matching {@link RestoreStatusBanner}'s render branches.
 * Reused by `BackendLifecycleOverlay` so the generic recovery overlay is never
 * suppressed when `RestoreStatusBanner` would return `null`.
 */
export function isRestoreStatusBannerVisible(restore: RestoreBannerRestore): boolean {
  if (restore.startupOutcome === 'checking') return true
  if (restore.startupRecovery) return true
  if (restore.startupOutcome === 'blocked') return true
  if (!restore.operation) return false
  return RENDERABLE_RESTORE_STATES.has(restore.operation.state)
}

export function RestoreStatusBanner({ restore }: RestoreStatusBannerProps): JSX.Element | null {
  const {
    operation,
    startupOutcome,
    startupRecovery,
    restoreReady,
    statusUnavailable,
    reconciling
  } = restore
  const onRetry = (): void => {
    void restore.retryReadOnlyStatus()
  }
  const [quitError, setQuitError] = useState<string | null>(null)
  const native = isNativeMode()
  const handleQuit = (): void => {
    setQuitError(null)
    void quitDesktop().catch((err: unknown) => {
      setQuitError(formatInvokeError(err))
    })
  }
  const quitButton = native ? (
    <Button size="xs" variant="light" color="red" onClick={handleQuit}>
      {UI_TEXT.quitRtwiki}
    </Button>
  ) : null
  const quitErrorText = quitError ? (
    <Text size="xs" c="red" data-testid="restore-quit-error">
      {quitError}
    </Text>
  ) : null
  const retryDisabled = reconciling

  if (startupOutcome === 'checking') {
    return (
      <Alert color="gray" data-testid="restore-startup-checking">
        <Group justify="space-between">
          <Text size="sm">{UI_TEXT.restoreChecking}</Text>
        </Group>
      </Alert>
    )
  }

  if (startupRecovery) {
    return (
      <Alert color="red" data-testid="restore-startup-recovery">
        <Stack gap="xs">
          <Text size="sm" fw={600}>
            {UI_TEXT.restoreRecoveryRequired}
          </Text>
          <Text size="sm">Kind: {startupRecovery.kind}</Text>
          <Text size="sm">{startupRecovery.detail}</Text>
          <Text size="sm">Data dir: {startupRecovery.dataDir}</Text>
          {startupRecovery.preservedFilename ? (
            <Text size="sm">Preserved: {startupRecovery.preservedFilename}</Text>
          ) : null}
          <Text size="xs" data-testid="restore-recovery-steps">
            Recovery steps: 1) Quit RTWiki completely. 2) Open the data directory above and preserve
            any backup copies. 3) Restore or inspect the database before relaunching; do not start
            another restore.
          </Text>
          <Group>{quitButton}</Group>
          {quitErrorText}
        </Stack>
      </Alert>
    )
  }

  if (startupOutcome === 'blocked') {
    return (
      <Alert color="red" data-testid="restore-startup-blocked">
        <Stack gap="xs">
          <Text size="sm">{UI_TEXT.restoreBlocked}</Text>
          {operation && !native ? (
            <Text size="xs" c="dimmed" data-testid="restore-stale-badge">
              Stale / last known: {operation.operationId} ({operation.state})
            </Text>
          ) : operation ? (
            <Text size="xs" c="dimmed">
              Last known: {operation.operationId} ({operation.state})
            </Text>
          ) : null}
          <Group>
            <Button
              size="xs"
              variant="light"
              disabled={retryDisabled}
              onClick={() => {
                if (!retryDisabled) void onRetry()
              }}
            >
              {UI_TEXT.retry}
            </Button>
          </Group>
        </Stack>
      </Alert>
    )
  }

  if (!operation) return null

  if (
    statusUnavailable &&
    (operation.state === 'starting' ||
      operation.state === 'running' ||
      operation.state === 'failed')
  ) {
    return (
      <Alert color="orange" data-testid="restore-status-unavailable">
        <Stack gap="xs">
          <Text size="sm">{UI_TEXT.restoreStatusUnavailable}</Text>
          <Text size="xs">
            Operation: {operation.operationId} · stage: {operation.stage} · state: {operation.state}
          </Text>
          <Group>
            <Button
              size="xs"
              variant="light"
              disabled={retryDisabled}
              onClick={() => {
                if (!retryDisabled) void onRetry()
              }}
            >
              {UI_TEXT.retry}
            </Button>
          </Group>
        </Stack>
      </Alert>
    )
  }

  if (operation.state === 'starting' || operation.state === 'running') {
    return (
      <Alert color="yellow" data-testid="backup-restore-running">
        <Text size="sm">{UI_TEXT.backupRestoreRunning.replace('{stage}', operation.stage)}</Text>
      </Alert>
    )
  }

  if (operation.state === 'succeeded') {
    return (
      <Alert color="green" data-testid="backup-restored">
        <Stack gap="xs">
          <Text size="sm">{UI_TEXT.backupRestoredReopen}</Text>
          <Group>{quitButton}</Group>
          {quitErrorText}
        </Stack>
      </Alert>
    )
  }

  if (operation.state === 'needs_recovery') {
    return (
      <Alert color="red" data-testid="backup-restore-needs-recovery">
        <Stack gap="xs">
          <Text size="sm">{UI_TEXT.backupRestoreNeedsRecovery}</Text>
          {operation.detail ? <Text size="sm">{operation.detail}</Text> : null}
          <Group>{quitButton}</Group>
          {quitErrorText}
        </Stack>
      </Alert>
    )
  }

  if (operation.state === 'outcome-unknown') {
    return (
      <Alert color="red" data-testid="backup-restore-outcome-unknown">
        <Stack gap="xs">
          <Text size="sm">{UI_TEXT.backupRestoreOutcomeUnknown}</Text>
          {!reconciling ? <Text size="sm">{UI_TEXT.restoreRelaunchGuidance}</Text> : null}
          {!reconciling ? (
            <Group>
              <Button
                size="xs"
                variant="light"
                disabled={retryDisabled}
                onClick={() => {
                  if (!retryDisabled) void onRetry()
                }}
              >
                {UI_TEXT.retry}
              </Button>
            </Group>
          ) : null}
        </Stack>
      </Alert>
    )
  }

  if (operation.state === 'failed') {
    const recoverable = isRecoverableOpenFailed(operation, restoreReady)
    const openWorker = operation.workerState === 'open' || operation.workerState === 'reopened'
    return (
      <Alert color="red" data-testid="backup-restore-failed">
        <Stack gap="xs">
          <Text size="sm">{UI_TEXT.backupRestoreFailed}</Text>
          {operation.detail ? <Text size="sm">{operation.detail}</Text> : null}
          <Group>
            {openWorker && !restoreReady ? (
              <Button
                size="xs"
                variant="light"
                disabled={retryDisabled}
                onClick={() => {
                  if (!retryDisabled) void onRetry()
                }}
              >
                {UI_TEXT.retry}
              </Button>
            ) : null}
            {!recoverable ? quitButton : null}
          </Group>
          {!recoverable ? quitErrorText : null}
        </Stack>
      </Alert>
    )
  }

  return null
}
