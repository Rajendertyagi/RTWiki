/**
 * Monotonic lifecycle fence for database restoration.
 *
 * Guarantees two invariants across the entire frontend transport and cache layer:
 * 1. Reads and writes are blocked synchronously *before* a database restoration
 *    request is sent, preventing pre-restore traffic from racing with DB swap.
 * 2. Both query and mutation responses are fenced by a monotonic lifecycle
 *    generation counter, so any in-flight request started before restoration
 *    cannot populate TanStack Query caches, `observedVersions`, or controller
 *    state if it settles after restoration starts or completes.
 */

import { ApiError } from './api-error.js'

let lifecycleGeneration = 1
let restoreBlocked = false
let closeReadsSuppressed = false
export type RestoreReleaseReason = 'completed' | 'refused'

const resetListeners = new Set<() => void>()
const releaseListeners = new Set<(reason: RestoreReleaseReason) => void>()
const RESTORE_EXEMPT_PREFIXES = [
  '/api/backup/restore',
  '/health',
  '/api/client-errors',
  '/api/client-debug-events'
] as const

/** Returns true for endpoints that must remain callable while restoration is active. */
export function isRestoreExemptUrl(url: string): boolean {
  let pathname = url
  try {
    if (url.startsWith('http://') || url.startsWith('https://')) {
      pathname = new URL(url).pathname
    }
  } catch {
    pathname = url
  }
  return RESTORE_EXEMPT_PREFIXES.some(
    (prefix) =>
      pathname === prefix || pathname.startsWith(`${prefix}/`) || pathname.startsWith(`${prefix}?`)
  )
}

export function isRestoreBlocked(): boolean {
  return restoreBlocked
}

export function isCloseReadsSuppressed(): boolean {
  return closeReadsSuppressed
}

export function setCloseReadsSuppressed(suppressed: boolean): void {
  closeReadsSuppressed = suppressed
}

export function assertCloseReadsAllowed(): void {
  if (closeReadsSuppressed) {
    throw new DOMException('The operation was aborted.', 'AbortError')
  }
}

export function getLifecycleGeneration(): number {
  return lifecycleGeneration
}

export function onLifecycleReset(listener: () => void): () => void {
  resetListeners.add(listener)
  return () => {
    resetListeners.delete(listener)
  }
}

export function onRestoreFenceReleased(
  listener: (reason: RestoreReleaseReason) => void
): () => void {
  releaseListeners.add(listener)
  return () => {
    releaseListeners.delete(listener)
  }
}

function notifyResetListeners(): void {
  for (const listener of resetListeners) {
    try {
      listener()
    } catch {
      // A failing cache listener must never prevent other fences from resetting.
    }
  }
}

function notifyReleaseListeners(reason: RestoreReleaseReason): void {
  for (const listener of releaseListeners) {
    try {
      listener(reason)
    } catch {
      // A failing release listener must never block other subscribers from restarting.
    }
  }
}

/**
 * Engages the restore barrier synchronously before restoration starts, bumps
 * the lifecycle generation, and triggers query cancellation + cache/version reset.
 */
export function beginRestoreFence(): number {
  restoreBlocked = true
  lifecycleGeneration += 1
  notifyResetListeners()
  return lifecycleGeneration
}

/**
 * Releases the restore barrier after restoration reaches a terminal state,
 * bumps the lifecycle generation again, and clears any straggler cache state so
 * post-restore reads start completely fresh.
 */
export function completeRestoreFence(): number {
  restoreBlocked = false
  lifecycleGeneration += 1
  notifyResetListeners()
  notifyReleaseListeners('completed')
  return lifecycleGeneration
}

/**
 * Releases the restore barrier after a definite pre-start refusal (the backend
 * never began restoring or swapping the database). Still bumps generation so
 * nothing cancelled during the attempt can settle late, and notifies release
 * listeners so cancelled queries/tree loads can restart.
 */
export function releaseRestoreBlock(): number {
  restoreBlocked = false
  lifecycleGeneration += 1
  notifyReleaseListeners('refused')
  return lifecycleGeneration
}

export function assertRestoreFenceOpen(startGen?: number): void {
  if (startGen !== undefined && lifecycleGeneration !== startGen) {
    throw new ApiError({
      code: 'lifecycle_fenced',
      message: 'Request superseded by database restoration.',
      retryable: false
    })
  }
  if (restoreBlocked) {
    throw new ApiError({
      code: 'restore_in_progress',
      message: 'Database restoration is in progress.',
      retryable: false
    })
  }
}

export function isLifecycleFenceError(error: unknown): boolean {
  return (
    error instanceof ApiError &&
    (error.code === 'lifecycle_fenced' || error.code === 'restore_in_progress')
  )
}

/** @internal Test helper to reset restore fence state between test cases. */
export function __resetLifecycleFenceForTests(): void {
  restoreBlocked = false
  closeReadsSuppressed = false
  lifecycleGeneration = 1
}
