import { Button, Group, Modal, Stack, Text } from '@mantine/core'
import type { BackendLifecycleSnapshot } from '@rtwiki/shared/schemas/backend-lifecycle.js'
import { useEffect, useRef, useState } from 'react'
import {
  BACKEND_LIFECYCLE_IPC_TIMEOUT_MS,
  useBackendLifecycle
} from '../hooks/use-backend-lifecycle.js'
import { withTimeout } from '../services/backup-api.js'
export interface BackendLifecycleOverlayVisibilityOptions {
  hasRestoreBanner: boolean
  hasStopScreen: boolean
  dismissedTransitionId: number | null
}

/**
 * Only non-fatal, settled coordinator failures where the HTTP server is still
 * confirmed available may be dismissed. Fatal or unsettled failures are never
 * dismissible merely because the server still responds.
 */
export function canDismissBackendLifecycleOverlay(snapshot: BackendLifecycleSnapshot): boolean {
  return (
    snapshot.state === 'failed' &&
    !snapshot.fatal &&
    snapshot.resourcesSettled &&
    snapshot.serverAvailable
  )
}

/**
 * Failure-priority predicate aligned with the bundled recovery shell:
 * fatal snapshots and failed lifecycle states always take priority over
 * restore banners and Stop Server screens.
 */
export function isHighPriorityLifecycleFailure(snapshot: BackendLifecycleSnapshot): boolean {
  return snapshot.fatal || snapshot.state === 'failed'
}

/**
 * Pure visibility policy for the React backend lifecycle overlay.
 *
 * - Never shown for `starting` or `running`.
 * - Never suppressed for fatal or failed lifecycle states.
 * - Suppressed during non-fatal restore lifecycle transitions only when
 *   `RestoreStatusBanner` is actually visible (`hasRestoreBanner === true`).
 * - Suppressed on the dedicated Stop Server success screen only when the
 *   backend cleanly stopped via `user-stop` + `stop-server` with settled
 *   resources and non-fatal status.
 */
export function shouldShowBackendLifecycleOverlay(
  snapshot: BackendLifecycleSnapshot | null,
  options: BackendLifecycleOverlayVisibilityOptions
): boolean {
  if (!snapshot) return false
  if (snapshot.state === 'starting' || snapshot.state === 'running') return false
  if (
    snapshot.initiatingCause === 'restore' &&
    options.hasRestoreBanner &&
    !isHighPriorityLifecycleFailure(snapshot)
  ) {
    return false
  }
  if (
    options.hasStopScreen &&
    snapshot.state === 'stopped' &&
    snapshot.effectiveAction === 'stop-server' &&
    snapshot.initiatingCause === 'user-stop' &&
    !snapshot.fatal &&
    snapshot.resourcesSettled
  ) {
    return false
  }
  if (
    options.dismissedTransitionId === snapshot.transitionId &&
    canDismissBackendLifecycleOverlay(snapshot)
  ) {
    return false
  }
  return true
}

function overlayCopy(snapshot: BackendLifecycleSnapshot): {
  title: string
  detail: string
  guidance: string | null
} {
  if (snapshot.state === 'stopping') {
    if (snapshot.effectiveAction === 'restart') {
      return {
        title: 'Restarting RTWiki…',
        detail: snapshot.message || 'Waiting for the local RTWiki server to finish shutting down.',
        guidance: null
      }
    }
    return {
      title: 'Stopping RTWiki…',
      detail: snapshot.message || 'Saving and closing the local RTWiki server.',
      guidance: null
    }
  }

  if (snapshot.state === 'stopped') {
    if (snapshot.effectiveAction === 'restart') {
      return {
        title: 'Restarting RTWiki…',
        detail: snapshot.message || 'The local server stopped and RTWiki is restarting.',
        guidance: 'If RTWiki does not reopen shortly, quit and launch it again.'
      }
    }
    if (snapshot.fatal) {
      return {
        title: 'RTWiki stopped with an error',
        detail:
          snapshot.failureReason ||
          snapshot.message ||
          'The local RTWiki server exited with an error.',
        guidance: 'Quit RTWiki before opening it again.'
      }
    }
    return {
      title: 'RTWiki has stopped',
      detail: snapshot.message || 'The local RTWiki server is no longer running.',
      guidance: 'Quit RTWiki before opening it again.'
    }
  }

  const baseDetail =
    snapshot.failureReason ||
    snapshot.message ||
    'The local RTWiki server encountered an unexpected error.'
  if (!snapshot.resourcesSettled) {
    return {
      title: 'RTWiki could not shut down cleanly',
      detail: baseDetail,
      guidance:
        'Local resources may still be settling. Quit RTWiki before attempting to reopen your workspace.'
    }
  }
  if (canDismissBackendLifecycleOverlay(snapshot)) {
    return {
      title: 'Action could not complete',
      detail: baseDetail,
      guidance: 'The local server is still available. You can dismiss this notice or quit RTWiki.'
    }
  }
  return {
    title: 'RTWiki stopped with an error',
    detail: baseDetail,
    guidance: 'Quit RTWiki before opening it again.'
  }
}

async function quitDesktop(): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core')
  await invoke('quit_application')
}

export interface BackendLifecycleOverlayProps {
  hasRestoreBanner: boolean
  hasStopScreen: boolean
  /** Optional snapshot override for tests. */
  snapshotOverride?: BackendLifecycleSnapshot | null
  /** Optional quit handler override for tests. */
  onQuitOverride?: () => Promise<void>
  /** Optional quit IPC timeout override for tests. */
  quitTimeoutMs?: number
}

export function BackendLifecycleOverlay({
  hasRestoreBanner,
  hasStopScreen,
  snapshotOverride,
  onQuitOverride,
  quitTimeoutMs = BACKEND_LIFECYCLE_IPC_TIMEOUT_MS
}: BackendLifecycleOverlayProps): JSX.Element | null {
  const liveSnapshot = useBackendLifecycle()
  const snapshot = snapshotOverride !== undefined ? snapshotOverride : liveSnapshot
  const [dismissedTransitionId, setDismissedTransitionId] = useState<number | null>(null)
  const [quittingTransitionId, setQuittingTransitionId] = useState<number | null>(null)
  const [quitError, setQuitError] = useState<string | null>(null)
  const quitResetTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const mountedRef = useRef(true)
  const quitting =
    quittingTransitionId !== null &&
    (snapshot?.state !== 'failed' || snapshot.transitionId === quittingTransitionId)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (quitResetTimerRef.current !== null) {
        clearTimeout(quitResetTimerRef.current)
        quitResetTimerRef.current = null
      }
    }
  }, [])

  const visible = shouldShowBackendLifecycleOverlay(snapshot, {
    hasRestoreBanner,
    hasStopScreen,
    dismissedTransitionId
  })
  if (!visible || !snapshot) return null

  const dismissible = canDismissBackendLifecycleOverlay(snapshot)
  const copy = overlayCopy(snapshot)

  const handleDismiss = (): void => {
    if (!dismissible) return
    setDismissedTransitionId(snapshot.transitionId)
  }

  const handleQuit = (): void => {
    if (quitResetTimerRef.current !== null) {
      clearTimeout(quitResetTimerRef.current)
      quitResetTimerRef.current = null
    }
    setQuittingTransitionId(snapshot.transitionId)
    setQuitError(null)
    const run = onQuitOverride ?? quitDesktop
    // Bounded IPC: a never-resolving invoke must not leave Quit disabled.
    // Timeout never authorizes forced termination; it only restores UI control.
    void withTimeout(run(), quitTimeoutMs)
      .then(() => {
        if (!mountedRef.current) return
        // Fire-and-forget IPC: re-enable Quit if the app stays open without a new transition.
        quitResetTimerRef.current = setTimeout(() => {
          quitResetTimerRef.current = null
          if (mountedRef.current) setQuittingTransitionId(null)
        }, 1_000)
      })
      .catch(() => {
        if (!mountedRef.current) return
        setQuittingTransitionId(null)
        setQuitError('Could not quit RTWiki. Please close the window manually.')
      })
  }

  return (
    <Modal
      opened
      onClose={handleDismiss}
      title={copy.title}
      centered
      withCloseButton={dismissible}
      closeOnClickOutside={dismissible}
      closeOnEscape={dismissible}
      zIndex={1000}
      data-testid="backend-lifecycle-overlay"
    >
      <Stack gap="sm">
        <Text size="sm" data-testid="backend-lifecycle-detail">
          {copy.detail}
        </Text>
        {copy.guidance ? (
          <Text size="xs" c="dimmed">
            {copy.guidance}
          </Text>
        ) : null}
        {quitError ? (
          <Text size="xs" c="red">
            {quitError}
          </Text>
        ) : null}
        {snapshot.state !== 'stopping' ? (
          <Group justify="flex-end" gap="xs" mt="xs">
            {dismissible ? (
              <Button
                variant="default"
                onClick={handleDismiss}
                disabled={quitting}
                data-testid="backend-lifecycle-dismiss"
              >
                Dismiss
              </Button>
            ) : null}
            <Button
              color="red"
              loading={quitting}
              onClick={handleQuit}
              data-testid="backend-lifecycle-quit"
            >
              Quit RTWiki
            </Button>
          </Group>
        ) : null}
      </Stack>
    </Modal>
  )
}
