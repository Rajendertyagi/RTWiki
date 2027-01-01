import { Alert, Button, Group, Loader, Stack, Switch, Table, Text, TextInput } from '@mantine/core'
import {
  BACKUP_SLOTS,
  type BackupSlot,
  type BackupValidationReason
} from '@rtwiki/shared/constants'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { isRecoverableOpenFailed, useRestoreOperation } from '../../hooks/use-restore-operation.js'
import {
  type BackupFailure,
  type BackupOverview,
  type BackupPrePresetFile,
  type BackupSlotFile,
  inspectBackup,
  runBackup,
  saveBackupSettings
} from '../../services/backup-api.js'
import { useAppQueryClient } from '../../services/query-client.js'
import { backupQueries, backupQueryKeys } from '../../services/query-options.js'
import { formatDate, formatRelativeTime } from '../../util/format-date.js'
import { formatSize } from '../../util/format-size.js'
import { fetchShutdownToken } from '../shutdown/shutdown-client.js'
import { RestoreConfirmModal } from './restore-confirm-modal.js'

const PERIOD_LABEL: Record<BackupSlot, string> = {
  daily: UI_TEXT.backupPeriodDaily,
  weekly: UI_TEXT.backupPeriodWeekly,
  monthly: UI_TEXT.backupPeriodMonthly
}

/** Maps a server reason code to the sentence the user reads. */
function messageForReason(reason: BackupValidationReason | BackupFailure): string {
  switch (reason) {
    case 'not-a-file':
      return UI_TEXT.backupFailedNotAFile
    case 'not-a-database':
      return UI_TEXT.backupFailedNotADatabase
    case 'corrupt':
      return UI_TEXT.backupFailedCorrupt
    case 'foreign-key-violation':
      return UI_TEXT.backupFailedForeignKey
    case 'schema-too-new':
      return UI_TEXT.backupFailedSchemaTooNew
    case 'schema-missing-migration':
      return UI_TEXT.backupFailedSchemaMissing
    case 'mid-migration-attachments':
      return UI_TEXT.backupFailedMidMigration
    case 'insufficient-disk-space':
      return UI_TEXT.backupFailedDiskSpace
    case 'unavailable':
      return UI_TEXT.backupFailedUnavailable
    default:
      return UI_TEXT.backupFailedWrite
  }
}

/**
 * The Backup settings panel.
 *
 * A spinner rather than a progress bar, because `VACUUM INTO` reports no
 * progress: there is nothing to report. `Progress` is used nowhere else in the
 * app, so a bar would also be an unfamiliar element introduced for something the
 * mechanism cannot support.
 *
 * Kept as its own file and mounted conditionally, following how `DebugLogViewer`
 * is mounted, rather than inlined into the settings switch.
 */
export function BackupPanel(): JSX.Element {
  const queryClient = useAppQueryClient()
  const overviewQuery = useQuery(backupQueries.overview(), queryClient)
  const overview = overviewQuery.data ?? null

  const [running, setRunning] = useState<BackupSlot | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  /**
   * Unsaved interval input drafts per slot, kept strictly in local UI state
   * so typing never mutates the TanStack Query cache per keystroke.
   */
  const [intervalDrafts, setIntervalDrafts] = useState<Partial<Record<BackupSlot, string>>>({})
  type RestoreCandidate = Pick<
    BackupSlotFile | BackupPrePresetFile,
    'filename' | 'byteSize' | 'modifiedAt'
  >
  const [confirming, setConfirming] = useState<RestoreCandidate | null>(null)
  const [submittingRestore, setSubmittingRestore] = useState(false)
  const restore = useRestoreOperation()

  const saveSettingsMutation = useMutation(
    {
      mutationFn: async (slots: BackupOverview['settings']['slots']) => {
        const saved = await saveBackupSettings(slots)
        if (saved === null) {
          throw new Error(UI_TEXT.backupFailedWrite)
        }
        return saved
      },
      onSuccess: (saved) => {
        queryClient.setQueryData<BackupOverview>(backupQueryKeys.overview(), (prev) =>
          prev ? { ...prev, settings: { slots: saved.slots } } : prev
        )
      }
    },
    queryClient
  )

  const runBackupMutation = useMutation(
    {
      mutationFn: (slot: BackupSlot) => runBackup(slot),
      onSettled: async () => {
        await queryClient.invalidateQueries({ queryKey: backupQueryKeys.overview() })
      }
    },
    queryClient
  )

  async function handleToggle(slot: BackupSlot, enabled: boolean): Promise<void> {
    if (!overview) return
    const next = {
      ...overview.settings.slots,
      [slot]: { ...overview.settings.slots[slot], enabled }
    }
    setProblem(null)
    try {
      await saveSettingsMutation.mutateAsync(next)
    } catch {
      setProblem(UI_TEXT.backupFailedWrite)
    }
  }

  async function handleInterval(slot: BackupSlot, rawValue: string): Promise<void> {
    if (!overview) return
    const clearDraft = (): void => {
      setIntervalDrafts((prev) => {
        if (!(slot in prev)) return prev
        const nextDrafts = { ...prev }
        delete nextDrafts[slot]
        return nextDrafts
      })
    }
    // Applied on blur rather than per keystroke: an interval is a whole number
    // of hours, so there is nothing meaningful to save while it is half-typed.
    const hours = Number(rawValue)
    if (!Number.isInteger(hours)) {
      clearDraft()
      return
    }
    // Compared directly against the server-confirmed value in query cache
    // (unsaved keystrokes stay in `intervalDrafts`, never in `overview`).
    if (overview.settings.slots[slot].intervalHours === hours) {
      clearDraft()
      return
    }
    const next = {
      ...overview.settings.slots,
      [slot]: { ...overview.settings.slots[slot], intervalHours: hours }
    }
    setProblem(null)
    try {
      await saveSettingsMutation.mutateAsync(next)
      clearDraft()
    } catch {
      setProblem(UI_TEXT.backupFailedWrite)
    }
  }

  async function handleRunNow(slot: BackupSlot): Promise<void> {
    setRunning(slot)
    setProblem(null)
    try {
      const failure = await runBackupMutation.mutateAsync(slot)
      if (failure !== null) {
        setProblem(messageForReason(failure))
      }
    } finally {
      setRunning(null)
    }
  }

  /** The verdict is fetched before the dialog opens, not after it is confirmed. */
  async function handleRestore(file: RestoreCandidate): Promise<void> {
    setProblem(null)
    const verdict = await inspectBackup(file.filename)
    if (verdict === null) {
      setProblem(UI_TEXT.backupUnreadable)
      return
    }
    if ('kind' in verdict) {
      setProblem(
        verdict.kind === 'unavailable' ? UI_TEXT.backupFailedUnavailable : UI_TEXT.backupUnreadable
      )
      return
    }
    if (!verdict.ok) {
      setProblem(messageForReason(verdict.reason))
      return
    }
    setConfirming({ ...file, modifiedAt: verdict.candidate.modifiedAt })
  }

  /**
   * Starts a restore through the shared `useRestoreOperation` store.
   *
   * Status transitions and recovery banners are owned exclusively by
   * `RestoreStatusBanner` in `App.tsx`; this handler only surfaces immediate
   * pre-acceptance refusals that clear before polling begins.
   */
  async function handleConfirmRestore(): Promise<void> {
    if (confirming === null || submittingRestore) return
    const target = confirming
    setSubmittingRestore(true)
    setProblem(null)
    try {
      const token = await fetchShutdownToken()
      if (token === null) {
        setProblem(UI_TEXT.backupFailedUnavailable)
        return
      }
      const refusal = await restore.start(target.filename, token)
      setConfirming(null)
      if (refusal === null || refusal === 'duplicate-operation' || refusal === 'superseded') return
      if (refusal === 'restore-in-progress') {
        setProblem(UI_TEXT.backupRestoreAlreadyRunning)
      } else if (refusal === 'restore-not-ready') {
        setProblem(UI_TEXT.restoreBlocked)
      } else if (
        refusal === 'invalid-shutdown-token' ||
        refusal === 'restore-history-unavailable' ||
        refusal === 'admission-closed'
      ) {
        setProblem(UI_TEXT.backupFailedUnavailable)
      } else {
        setProblem(UI_TEXT.backupRestoreRefused)
      }
    } finally {
      setSubmittingRestore(false)
    }
  }

  if (overview === null) {
    return (
      <Text size="sm" c="dimmed" data-testid="backup-panel-loading">
        {UI_TEXT.backupUnreadable}
      </Text>
    )
  }

  const restoreDisabled =
    submittingRestore ||
    restore.reconciling ||
    restore.startupOutcome !== 'ready' ||
    restore.statusUnavailable ||
    !restore.restoreReady ||
    (restore.operation !== null &&
      !isRecoverableOpenFailed(restore.operation, restore.restoreReady))

  return (
    <Stack gap="md">
      <Text size="xs" c="dimmed">
        {UI_TEXT.backupIntro}
      </Text>

      {problem !== null && (
        <Alert color="red" data-testid="backup-panel-problem">
          {problem}
        </Alert>
      )}

      {BACKUP_SLOTS.map((slot) => {
        const config = overview.settings.slots[slot]
        const file = overview.backups.find((b) => b.slot === slot)
        return (
          <Stack key={slot} gap="xs">
            <Group justify="space-between" wrap="nowrap">
              <div>
                <Text size="sm" w={500}>
                  {PERIOD_LABEL[slot]}
                </Text>
                <Text size="xs" c="dimmed" data-testid={`backup-when-${slot}`}>
                  {file?.modifiedAt
                    ? UI_TEXT.backupLastTaken.replace('{when}', formatRelativeTime(file.modifiedAt))
                    : UI_TEXT.backupNeverTaken}
                </Text>
              </div>
              <Switch
                checked={config.enabled}
                onChange={(event) => {
                  void handleToggle(slot, event.currentTarget.checked)
                }}
                aria-label={PERIOD_LABEL[slot]}
                data-testid={`backup-enabled-${slot}`}
              />
            </Group>

            <Group gap="xs" align="flex-end">
              <TextInput
                size="xs"
                label={UI_TEXT.backupEveryHours.replace('{hours}', '').trim()}
                value={intervalDrafts[slot] ?? String(config.intervalHours)}
                onChange={(event) => {
                  const raw = event.currentTarget.value
                  setIntervalDrafts((prev) => ({ ...prev, [slot]: raw }))
                }}
                onBlur={(event) => {
                  void handleInterval(slot, event.currentTarget.value)
                }}
                disabled={!config.enabled}
                w={110}
                data-testid={`backup-interval-${slot}`}
              />
              <Button
                size="xs"
                variant="default"
                onClick={() => {
                  void handleRunNow(slot)
                }}
                disabled={running !== null}
                leftSection={running === slot ? <Loader size="xs" /> : undefined}
                data-testid={`backup-run-${slot}`}
              >
                {running === slot ? UI_TEXT.backupRunning : UI_TEXT.backupRunNow}
              </Button>
            </Group>
          </Stack>
        )
      })}

      <Table highlightOnHover verticalSpacing="sm" data-testid="backup-table">
        <Table.Thead>
          <Table.Tr>
            <Table.Th>{PERIOD_LABEL.daily}</Table.Th>
            <Table.Th>{UI_TEXT.backupRestore}</Table.Th>
            <Table.Th />
          </Table.Tr>
        </Table.Thead>
        <Table.Tbody>
          {BACKUP_SLOTS.map((slot) => {
            const file = overview.backups.find((b) => b.slot === slot)
            return (
              <Table.Tr key={slot}>
                <Table.Td>
                  <Text size="xs">{file?.modifiedAt ? formatDate(file.modifiedAt) : '—'}</Text>
                  <Text size="xs" c="dimmed">
                    {formatSize(file?.byteSize ?? null)}
                  </Text>
                </Table.Td>
                <Table.Td>
                  <Text size="xs" c="dimmed">
                    {file?.filename ?? UI_TEXT.backupNeverTaken}
                  </Text>
                </Table.Td>
                <Table.Td>
                  <Button
                    size="compact-xs"
                    variant="subtle"
                    color="red"
                    disabled={!file || restoreDisabled}
                    onClick={() => {
                      if (file) void handleRestore(file)
                    }}
                    data-testid={`backup-restore-${slot}`}
                  >
                    {UI_TEXT.backupRestore}
                  </Button>
                </Table.Td>
              </Table.Tr>
            )
          })}
        </Table.Tbody>
      </Table>

      {(overview.prePreset?.length ?? 0) > 0 && (
        <Stack gap="xs" data-testid="backup-pre-preset-section">
          <Text size="sm" fw={500}>
            Pre-preset timetable snapshots
          </Text>
          <Table highlightOnHover verticalSpacing="sm" data-testid="backup-pre-preset-table">
            <Table.Tbody>
              {(overview.prePreset ?? []).map((snapshot) => (
                <Table.Tr
                  key={snapshot.filename}
                  data-testid={`backup-pre-preset-row-${snapshot.filename}`}
                >
                  <Table.Td>
                    <Text size="xs">
                      {snapshot.modifiedAt ? formatDate(snapshot.modifiedAt) : '—'}
                    </Text>
                    <Text size="xs" c="dimmed">
                      {formatSize(snapshot.byteSize)}
                    </Text>
                  </Table.Td>
                  <Table.Td>
                    <Text size="xs" c="dimmed">
                      {snapshot.filename}
                    </Text>
                  </Table.Td>
                  <Table.Td>
                    <Button
                      size="compact-xs"
                      variant="subtle"
                      color="red"
                      disabled={restoreDisabled}
                      onClick={() => {
                        void handleRestore(snapshot)
                      }}
                      data-testid={`backup-pre-preset-restore-${snapshot.filename}`}
                    >
                      {UI_TEXT.backupRestore}
                    </Button>
                  </Table.Td>
                </Table.Tr>
              ))}
            </Table.Tbody>
          </Table>
        </Stack>
      )}
      <RestoreConfirmModal
        opened={confirming !== null}
        filename={confirming?.filename ?? ''}
        modifiedAt={confirming?.modifiedAt ?? null}
        byteSize={confirming?.byteSize ?? null}
        preRestorePath="data/rtwiki.pre-restore-<timestamp>.sqlite"
        busy={restoreDisabled || submittingRestore}
        onCancel={() => {
          if (!submittingRestore) setConfirming(null)
        }}
        onConfirm={() => {
          void handleConfirmRestore()
        }}
      />
    </Stack>
  )
}
