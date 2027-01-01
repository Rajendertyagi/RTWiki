/**
 * In-app close confirmation and flush-recovery dialog (desktop shell only).
 *
 * Driven by `CloseRequestController` (`useCloseRequest`):
 * - For `ask` mode, renders immediately with Minimize / Exit / Cancel + optional
 *   "Remember my choice" checkbox (only for pure window-close requests).
 * - For concrete actions (`minimize`, `quit`, `stop-server`), runs flush headlessly
 *   and defers visible "Saving changes…" chrome by ~150 ms so fast flushes stay
 *   seamless; surfaces immediately on any flush, IME, attachment, or IPC error
 *   with Retry / Cancel / Quit without saving recovery controls.
 */

import { Button, Checkbox, Group, Loader, Modal, Stack, Text } from '@mantine/core'
import { useQuery } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import type { CloseRequestController } from '../hooks/use-close-request.js'
import { useAppQueryClient } from '../services/query-client.js'
import { settingsQueries } from '../services/query-options.js'

export interface CloseDialogProps {
  readonly controller: CloseRequestController
}

export function CloseDialog({ controller }: CloseDialogProps): React.ReactElement | null {
  const [remember, setRemember] = useState(false)
  const {
    snapshot,
    busy,
    forceQuitting,
    error,
    errorKind,
    showHeadlessSaving,
    pendingLostReplyReconcile,
    reconcileExhausted,
    resolveChoice,
    cancel,
    retry,
    forceQuit
  } = controller

  const pending = snapshot?.pending ?? null
  const shutdownActive =
    snapshot !== null && (snapshot.shutdownAction !== null || snapshot.shutdownFatal)
  const isAsk = pending?.effectiveAction === 'ask'
  const showForError = error !== null || reconcileExhausted
  const opened =
    !shutdownActive && (isAsk || showHeadlessSaving || showForError || pendingLostReplyReconcile)

  const canRemember =
    isAsk &&
    pending !== null &&
    pending.sources.length === 1 &&
    pending.sources[0] === 'window-close'

  const queryClient = useAppQueryClient()
  const activeRequestId = pending?.requestId ?? null
  const desktopQuery = useQuery(
    {
      ...settingsQueries.desktop(),
      enabled: opened && isAsk && activeRequestId !== null
    },
    queryClient
  )

  useEffect(() => {
    if (!opened || !isAsk || activeRequestId === null) return
    if (desktopQuery.isSuccess) {
      setRemember(desktopQuery.data.rememberCloseChoice)
    } else if (desktopQuery.isError) {
      setRemember(false)
    }
  }, [
    opened,
    isAsk,
    activeRequestId,
    desktopQuery.isSuccess,
    desktopQuery.isError,
    desktopQuery.data
  ])

  if (!opened) return null

  const actionsDisabled = busy || forceQuitting || snapshot?.resolving === true
  const canDismiss = !actionsDisabled && !pendingLostReplyReconcile

  const handleCancel = (): void => {
    if (!canDismiss) return
    void cancel()
  }

  const title =
    errorKind === 'flush'
      ? 'Could not save changes'
      : pendingLostReplyReconcile
        ? 'Checking close status'
        : showHeadlessSaving && !isAsk
          ? 'Saving changes…'
          : UI_TEXT.closeDialogTitle

  return (
    <Modal
      opened={opened}
      onClose={handleCancel}
      title={title}
      centered
      withCloseButton={canDismiss}
      closeOnClickOutside={canDismiss}
      closeOnEscape={canDismiss}
      data-testid="close-dialog"
    >
      <Stack gap="md">
        {showHeadlessSaving && !isAsk && !error ? (
          <Group gap="sm">
            <Loader size="xs" />
            <Text size="sm">Saving your changes before closing…</Text>
          </Group>
        ) : null}

        {isAsk && !pendingLostReplyReconcile ? (
          <>
            <Text size="sm">{UI_TEXT.closeDialogMessage}</Text>
            {canRemember ? (
              <Checkbox
                checked={remember}
                onChange={(event) => setRemember(event.currentTarget.checked)}
                label={UI_TEXT.closeDialogRemember}
                disabled={actionsDisabled}
              />
            ) : null}
          </>
        ) : null}

        {pendingLostReplyReconcile && !reconcileExhausted && !error ? (
          <Group gap="sm">
            <Loader size="xs" />
            <Text size="sm">Confirming close status with the desktop shell…</Text>
          </Group>
        ) : null}

        {error ? (
          <Text size="xs" c="red" data-testid="close-dialog-error">
            {error}
          </Text>
        ) : null}

        <Group justify="flex-end" gap="xs">
          {pendingLostReplyReconcile ? (
            <>
              {reconcileExhausted ? (
                <Button variant="light" onClick={() => void retry()} disabled={actionsDisabled}>
                  Retry
                </Button>
              ) : null}
              <Button color="red" loading={forceQuitting} onClick={() => void forceQuit()}>
                Quit without saving
              </Button>
            </>
          ) : errorKind === 'flush' ? (
            <>
              <Button variant="default" onClick={handleCancel} disabled={!canDismiss}>
                {UI_TEXT.closeDialogCancel}
              </Button>
              <Button
                variant="light"
                loading={busy}
                disabled={actionsDisabled}
                onClick={() => void retry()}
              >
                Retry flush
              </Button>
              <Button color="red" loading={forceQuitting} onClick={() => void forceQuit()}>
                Quit without saving
              </Button>
            </>
          ) : isAsk ? (
            <>
              <Button variant="default" onClick={handleCancel} disabled={actionsDisabled}>
                {UI_TEXT.closeDialogCancel}
              </Button>
              <Button
                variant="light"
                loading={busy}
                disabled={actionsDisabled}
                onClick={() => void resolveChoice('minimize', canRemember ? remember : undefined)}
              >
                {UI_TEXT.closeDialogMinimize}
              </Button>
              <Button
                color="red"
                loading={busy}
                disabled={actionsDisabled}
                onClick={() => void resolveChoice('quit', canRemember ? remember : undefined)}
              >
                {UI_TEXT.closeDialogExit}
              </Button>
            </>
          ) : error ? (
            <>
              {canDismiss ? (
                <Button variant="default" onClick={handleCancel} disabled={actionsDisabled}>
                  {UI_TEXT.closeDialogCancel}
                </Button>
              ) : null}
              <Button
                variant="light"
                loading={busy}
                disabled={actionsDisabled}
                onClick={() => void retry()}
              >
                Retry
              </Button>
              <Button color="red" loading={forceQuitting} onClick={() => void forceQuit()}>
                Quit without saving
              </Button>
            </>
          ) : null}
        </Group>
      </Stack>
    </Modal>
  )
}
