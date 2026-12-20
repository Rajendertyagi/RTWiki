import { useCallback, useEffect, useSyncExternalStore } from 'react'
import {
  fetchRestoreStatus,
  type RestoreOperation,
  type RestoreState,
  startRestore
} from '../services/backup-api.js'

/**
 * The one restore-operation hook (P2.1).
 *
 * The Rust journal is the authoritative persistent state; this module keeps
 * only an in-memory convenience copy for the current page load (browser
 * storage would be origin-specific anyway -- the server port can change). The
 * state lives at module level so the startup check in `App` and the Backup
 * panel share one poll instead of running two.
 *
 * A restore is never allowed to start twice: while the tracked operation has
 * no reconciled end (`unresolved`) the UI disables it and `start` refuses.
 * `outcome-unknown` counts as unresolved -- an unknown outcome is never
 * retried automatically.
 */
const POLL_INTERVAL_MS = 500

interface RestoreOperationStore {
  operation: RestoreOperation | null
  /** True while restore must stay disabled: no reconciled final state yet. */
  unresolved: boolean
  /** The last start/status problem, for the panel. */
  error: string | null
}

const INITIAL: RestoreOperationStore = { operation: null, unresolved: false, error: null }

let snapshot: RestoreOperationStore = INITIAL
const listeners = new Set<() => void>()
let pollTimer: ReturnType<typeof setTimeout> | null = null
let startupChecked = false
let startupCheckInFlight = false
/**
 * Bumped whenever the tracked operation changes identity (a restore starts,
 * or the startup check adopts one). A poll or startup result carrying an
 * older generation is stale and is dropped instead of overwriting the newer
 * operation.
 */
let generation = 0

/**
 * The operation is still moving towards an outcome (worth polling, and the
 * only state a "running" banner describes). Exported so the panel and the
 * poller share one definition of active.
 */
export function isRestoreActive(operation: RestoreOperation | null): boolean {
  return operation !== null && (operation.state === 'starting' || operation.state === 'running')
}

function isActive(operation: RestoreOperation): boolean {
  return isRestoreActive(operation)
}

/** Restore must stay disabled until a definite succeeded/failed state. */
function isUnresolved(operation: RestoreOperation): boolean {
  return operation.state !== 'succeeded' && operation.state !== 'failed'
}

function publish(next: RestoreOperationStore): void {
  snapshot = next
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

function getSnapshot(): RestoreOperationStore {
  return snapshot
}

function schedulePoll(): void {
  if (pollTimer !== null) return
  pollTimer = setTimeout(() => {
    pollTimer = null
    void poll()
  }, POLL_INTERVAL_MS)
}

/**
 * Makes `operation` the one tracked operation, invalidating older work.
 * `poll` starts the status poll; it stays false while the start POST is in
 * flight, because polling an operation the server has not accepted yet would
 * answer 404 and flip the UI to `outcome-unknown`.
 */
function adopt(operation: RestoreOperation, poll = true): void {
  generation += 1
  publish({
    operation,
    unresolved: isUnresolved(operation),
    error: operation.state === 'failed' ? 'restore-failed' : null
  })
  // An unresolved operation is polled even when its state is already
  // `outcome-unknown` (an ambiguous 202): the status endpoint is how it is
  // reconciled. A poll that comes back unreachable stops scheduling.
  if (poll && isUnresolved(operation)) schedulePoll()
}

async function poll(): Promise<void> {
  const polled = snapshot.operation
  // Polls any unresolved operation (including an ambiguous acceptance), but
  // never one whose outcome was already declared unknown by an unreachable
  // poll -- that one is not retried automatically.
  if (polled === null || !snapshot.unresolved) return
  const polledGeneration = generation
  const result = await fetchRestoreStatus(polled.operationId)
  // Stale: another operation was adopted while this request was in flight.
  if (generation !== polledGeneration || snapshot.operation?.operationId !== polled.operationId) {
    return
  }
  switch (result.kind) {
    case 'operation': {
      const next = result.operation
      publish({
        operation: next,
        unresolved: isUnresolved(next),
        error: next.state === 'failed' ? 'restore-failed' : null
      })
      if (isActive(next)) schedulePoll()
      return
    }
    // The server has no record of it: the outcome cannot be proven, so it is
    // not shown as success and restore stays disabled.
    case 'none':
    case 'unknown':
      publish({
        operation: { ...polled, state: 'outcome-unknown' },
        unresolved: true,
        error: null
      })
      return
    // Never retried automatically: the server may be shutting down, or its
    // answer was not a trustworthy operation record.
    case 'invalid':
    case 'unreachable':
      publish({
        operation: { ...polled, state: 'outcome-unknown' },
        unresolved: true,
        error: 'network'
      })
      return
  }
}

/** One startup check per page load, outside any conditionally mounted panel. */
async function checkOnStartup(): Promise<void> {
  if (startupChecked || startupCheckInFlight || snapshot.operation !== null) return
  startupCheckInFlight = true
  startupChecked = true
  const checkedGeneration = generation
  const result = await fetchRestoreStatus()
  startupCheckInFlight = false
  // A restore started while the check was in flight wins.
  if (generation !== checkedGeneration || snapshot.operation !== null) return
  if (result.kind === 'operation') adopt(result.operation)
}

export interface RestoreOperationController {
  operation: RestoreOperation | null
  unresolved: boolean
  error: string | null
  /**
   * Starts one restore. Resolves `null` when it was accepted (polling then
   * reports the outcome), or the refusal kind / `network` on failure.
   */
  start: (filename: string, token: string) => Promise<string | null>
}

/**
 * Test-only reset of the shared store: clears the snapshot, poll timer and
 * startup flags. Subscriptions are kept (a mounted test root keeps rendering);
 * they are removed on unmount. It bumps the generation instead of zeroing it,
 * so a promise still in flight from the previous test is dropped instead of
 * overwriting the fresh state. Exported for the hook tests; not application
 * API.
 */
export function __resetRestoreOperationForTests(): void {
  if (pollTimer !== null) {
    clearTimeout(pollTimer)
    pollTimer = null
  }
  generation += 1
  snapshot = INITIAL
  startupChecked = false
  startupCheckInFlight = false
}

export function useRestoreOperation(): RestoreOperationController {
  const state = useSyncExternalStore(subscribe, getSnapshot, getSnapshot)

  useEffect(() => {
    void checkOnStartup()
  }, [])

  const start = useCallback(async (filename: string, token: string): Promise<string | null> => {
    // Never a second restore while the previous outcome is unresolved.
    if (snapshot.unresolved) return 'restore-in-progress'
    const operationId = crypto.randomUUID()
    adopt(
      {
        operationId,
        stage: 'accepted',
        state: 'starting' satisfies RestoreState,
        candidateFilename: filename,
        preRestoreFilename: null
      },
      // No poll until the server accepted the operation.
      false
    )
    const result = await startRestore(filename, token, operationId)
    // A newer operation was adopted while this request was in flight.
    if (snapshot.operation?.operationId !== operationId) return 'superseded'
    if (result === null) {
      publish({
        operation: { ...snapshot.operation, state: 'outcome-unknown' },
        // The request may have reached the server: restore stays disabled.
        unresolved: true,
        error: 'network'
      })
      return 'network'
    }
    if (!result.ok) {
      publish({ operation: null, unresolved: false, error: result.reason.kind })
      return result.reason.kind
    }
    adopt({
      operationId: result.operationId,
      stage: result.stage,
      state: result.state,
      candidateFilename: filename,
      preRestoreFilename: null
    })
    return null
  }, [])

  return { operation: state.operation, unresolved: state.unresolved, error: state.error, start }
}
