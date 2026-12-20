import { Alert, Button, Group, Loader, Stack, Switch, Table, Text, TextInput } from '@mantine/core'
import {
  BACKUP_SLOTS,
  type BackupSlot,
  type BackupValidationReason
} from '@rtwiki/shared/constants'
import { useCallback, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { isRestoreActive, useRestoreOperation } from '../../hooks/use-restore-operation.js'
import {
  type BackupFailure,
  type BackupOverview,
  type BackupSlotFile,
  fetchBackups,
  inspectBackup,
  runBackup,
  saveBackupSettings
} from '../../services/backup-api.js'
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
  const [overview, setOverview] = useState<BackupOverview | null>(null)
  const [running, setRunning] = useState<BackupSlot | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [confirming, setConfirming] = useState<BackupSlotFile | null>(null)
  const restore = useRestoreOperation()
  /** True once this panel knows the restore ended without a normal failure. */
  const reopened = restore.operation?.state === 'succeeded'
  /**
   * The last interval the server confirmed, per period.
   *
   * Kept apart from `overview` on purpose: `overview` is the live form state and
   * changes on every keystroke, so it cannot answer "has this been saved?".
   */
  const persistedIntervals = useRef<Partial<Record<BackupSlot, number>>>({})

  const reload = useCallback(async () => {
    const next = await fetchBackups()
    setOverview(next)
    if (next !== null) {
      for (const slot of BACKUP_SLOTS) {
        persistedIntervals.current[slot] = next.settings.slots[slot].intervalHours
      }
    }
  }, [])

  useEffect(() => {
    void reload()
  }, [reload])

  async function handleToggle(slot: BackupSlot, enabled: boolean): Promise<void> {
    if (!overview) return
    const next = {
      ...overview.settings.slots,
      [slot]: { ...overview.settings.slots[slot], enabled }
    }
    setProblem(null)
    const saved = await saveBackupSettings(next)
    if (saved === null) {
      setProblem(UI_TEXT.backupFailedWrite)
      return
    }
    setOverview({ ...overview, settings: { slots: saved.slots } })
  }

  async function handleInterval(slot: BackupSlot, hours: number): Promise<void> {
    if (!overview) return
    // Applied on blur rather than per keystroke: an interval is a whole number
    // of hours, so there is nothing meaningful to save while it is half-typed.
    if (!Number.isInteger(hours)) return
    // Compared against the last value the SERVER confirmed, never against
    // `overview`. The field's onChange writes every keystroke straight into
    // `overview`, so by the time blur fires that already holds what was typed --
    // and comparing it against itself meant this check always matched and the
    // value was silently never saved. A typed setting that does not persist is
    // the worst kind: it looks applied.
    if (persistedIntervals.current[slot] === hours) return
    const next = {
      ...overview.settings.slots,
      [slot]: { ...overview.settings.slots[slot], intervalHours: hours }
    }
    setProblem(null)
    const saved = await saveBackupSettings(next)
    if (saved === null) {
      setProblem(UI_TEXT.backupFailedWrite)
      return
    }
    persistedIntervals.current[slot] = hours
    setOverview({ ...overview, settings: { slots: saved.slots } })
  }

  async function handleRunNow(slot: BackupSlot): Promise<void> {
    setRunning(slot)
    setProblem(null)
    const failure = await runBackup(slot)
    setRunning(null)
    if (failure !== null) {
      setProblem(messageForReason(failure))
    }
    await reload()
  }

  /** The verdict is fetched before the dialog opens, not after it is confirmed. */
  async function handleRestore(file: BackupSlotFile): Promise<void> {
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
   * The one irreversible action in the app.
   *
   * The success message is shown from the response alone and deliberately not
   * re-fetched afterwards: the server has begun shutting down by the time it
   * replies, so anything that waited on a second request would be racing the
   * process it is talking to. There is no relaunch -- nothing in this codebase
   * respawns the server -- so the user is simply told to reopen RTWiki.
   */
  async function handleConfirmRestore(): Promise<void> {
    if (confirming === null) return
    setProblem(null)
    const token = await fetchShutdownToken()
    if (token === null) {
      setProblem(UI_TEXT.backupFailedUnavailable)
      return
    }
    const refusal = await restore.start(confirming.filename, token)
    setConfirming(null)
    if (refusal === null) return
    setProblem(
      refusal === 'restore-in-progress' || refusal === 'duplicate-operation'
        ? UI_TEXT.backupRestoreAlreadyRunning
        : UI_TEXT.backupRestoreRefused
    )
  }

  if (reopened) {
    return (
      <Stack gap="sm">
        <Alert color="green" data-testid="backup-restored">
          {UI_TEXT.backupRestoredReopen}
        </Alert>
      </Stack>
    )
  }

  if (overview === null) {
    return (
      <Text size="sm" c="dimmed" data-testid="backup-panel-loading">
        {UI_TEXT.backupUnreadable}
      </Text>
    )
  }

  // The operation a "running" banner may describe: `unresolved` alone also
  // covers `outcome-unknown`, which has its own banner.
  const activeRestore = isRestoreActive(restore.operation) ? restore.operation : null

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

      {/*
        Only an operation still starting or running is "running". `unresolved`
        also covers `outcome-unknown`, which has its own banner below: keying
        this one on `unresolved` alone showed both at once.
      */}
      {restore.unresolved && activeRestore !== null && (
        <Alert color="yellow" data-testid="backup-restore-running">
          {UI_TEXT.backupRestoreRunning.replace('{stage}', activeRestore.stage)}
        </Alert>
      )}

      {restore.operation?.state === 'outcome-unknown' && (
        <Alert color="red" data-testid="backup-restore-outcome-unknown">
          {UI_TEXT.backupRestoreOutcomeUnknown}
        </Alert>
      )}

      {restore.operation?.state === 'failed' && (
        <Alert color="red" data-testid="backup-restore-failed">
          {UI_TEXT.backupRestoreFailed}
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
                value={String(config.intervalHours)}
                onChange={(event) => {
                  const parsed = Number(event.currentTarget.value)
                  if (Number.isFinite(parsed)) {
                    setOverview({
                      ...overview,
                      settings: {
                        slots: {
                          ...overview.settings.slots,
                          [slot]: { ...config, intervalHours: parsed }
                        }
                      }
                    })
                  }
                }}
                onBlur={(event) => {
                  void handleInterval(slot, Number(event.currentTarget.value))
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
                    disabled={!file || restore.unresolved}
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

      <RestoreConfirmModal
        opened={confirming !== null}
        filename={confirming?.filename ?? ''}
        modifiedAt={confirming?.modifiedAt ?? null}
        byteSize={confirming?.byteSize ?? null}
        preRestorePath="data/rtwiki.pre-restore-<timestamp>.sqlite"
        busy={restore.unresolved}
        onCancel={() => setConfirming(null)}
        onConfirm={() => {
          void handleConfirmRestore()
        }}
      />
    </Stack>
  )
}
