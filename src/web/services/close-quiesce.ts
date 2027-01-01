/**
 * Single close-quiesce controller, verified IME composition settlement,
 * and revision-safe dual-surface flush verification (`P2-6` Part 6).
 */

import type { AutosaveConflictHandle } from '../features/pages/use-workspace-conflict.js'
import {
  hasPendingAttachmentMutations,
  hasPendingMarkdownUploadWidgets,
  waitForPendingAttachmentMutations
} from '../features/rich-editor/blocks/attachment-upload.js'
import { setCloseReadsSuppressed } from './lifecycle-fence.js'
import { setQueryClientCloseQuiesced } from './query-client.js'

export interface AutosaveSurfaceSettlement {
  readonly kind: 'autosave'
  readonly pageId: string
  readonly handle: AutosaveConflictHandle | null
}

export interface FileNoteSurfaceSettlement {
  readonly kind: 'file'
  readonly pageId: string
  readonly dirty: boolean
  readonly saving: boolean
  readonly converting: boolean
  readonly hasPendingRetry: boolean
}

export type SurfaceSettlementSnapshot = AutosaveSurfaceSettlement | FileNoteSurfaceSettlement

export interface FlushableSurface {
  readonly flush: () => Promise<boolean | 'cancelled'>
  readonly getSettlementSnapshot?: () => SurfaceSettlementSnapshot | null
}

export type QuiesceEngageResult = { ok: true } | { ok: false; reason: 'ime-timeout' }

export type DualFlushResult =
  | { ok: true }
  | {
      ok: false
      reason:
        | 'ime-timeout'
        | 'attachment-commit-timeout'
        | 'attachment-upload-timeout'
        | 'flush-timeout'
        | 'flush-failed'
        | 'cancelled'
        | 'unsettled'
    }

const IME_SETTLE_MAX_MS = 500

let closeQuiesced = false
const containers = new Map<string, HTMLElement>()
const compositionProbes = new Map<string, () => boolean>()
let domCompositionDepth = 0
let domListenersInstalled = false
const compositionEndWaiters = new Set<() => void>()

function handleDomCompositionStart(): void {
  domCompositionDepth += 1
}

function handleDomCompositionEnd(): void {
  domCompositionDepth = Math.max(0, domCompositionDepth - 1)
  for (const waiter of Array.from(compositionEndWaiters)) waiter()
}

function ensureDomCompositionListeners(): void {
  if (domListenersInstalled || typeof document === 'undefined') return
  domListenersInstalled = true
  document.addEventListener('compositionstart', handleDomCompositionStart, true)
  document.addEventListener('compositionend', handleDomCompositionEnd, true)
}

export function isCloseQuiesced(): boolean {
  return closeQuiesced
}

export function registerQuiesceContainer(id: string, element: HTMLElement | null): void {
  if (element === null) {
    containers.delete(id)
    return
  }
  containers.set(id, element)
  if (closeQuiesced && !isAnyCompositionActive()) {
    element.inert = true
  }
}

export function registerCompositionProbe(id: string, isComposing: () => boolean): () => void {
  ensureDomCompositionListeners()
  compositionProbes.set(id, isComposing)
  return () => {
    compositionProbes.delete(id)
  }
}

export function isAnyCompositionActive(): boolean {
  ensureDomCompositionListeners()
  if (domCompositionDepth > 0) return true
  for (const probe of compositionProbes.values()) {
    try {
      if (probe()) return true
    } catch {
      // Ignore torn-down view probe errors.
    }
  }
  return false
}

function setContainersInert(inert: boolean): void {
  for (const element of containers.values()) {
    element.inert = inert
  }
}

function blurActiveElement(): void {
  if (typeof document === 'undefined') return
  const active = document.activeElement as HTMLElement | null
  if (active && typeof active.blur === 'function') {
    active.blur()
  }
}

function nextAnimationFrameWithDeadline(deadlineMs: number): Promise<boolean> {
  const remaining = deadlineMs - Date.now()
  if (remaining <= 0) return Promise.resolve(false)
  return new Promise((resolve) => {
    let done = false
    let rafId: number | null = null
    let fallbackTimer: ReturnType<typeof setTimeout> | null = null
    const timeoutTimer = setTimeout(() => {
      if (done) return
      done = true
      if (rafId !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(rafId)
      }
      if (fallbackTimer !== null) clearTimeout(fallbackTimer)
      resolve(false)
    }, remaining)
    const finish = (): void => {
      if (done) return
      done = true
      clearTimeout(timeoutTimer)
      resolve(true)
    }
    if (typeof requestAnimationFrame === 'function') {
      rafId = requestAnimationFrame(finish)
    } else {
      fallbackTimer = setTimeout(finish, 0)
    }
  })
}

/**
 * Engages close quiescence: synchronously blocks navigation/sync/new uploads,
 * settles any active IME composition before applying `inert = true`, and blurs
 * the active element so pending IME text commits into the editor first.
 */
export async function engageCloseQuiescence(budgetMs: number): Promise<QuiesceEngageResult> {
  ensureDomCompositionListeners()
  closeQuiesced = true
  setQueryClientCloseQuiesced(true)
  if (!isAnyCompositionActive()) {
    setContainersInert(true)
    blurActiveElement()
    return { ok: true }
  }

  // Do NOT set inert before compositionend so the browser commits IME text.
  const limitMs = Math.min(IME_SETTLE_MAX_MS, Math.max(0, budgetMs))
  const deadline = Date.now() + limitMs
  const settled = await new Promise<boolean>((resolve) => {
    let done = false
    let pollTimer: ReturnType<typeof setInterval> | null = null
    let timeoutTimer: ReturnType<typeof setTimeout> | null = null

    const finish = (ok: boolean): void => {
      if (done) return
      done = true
      compositionEndWaiters.delete(check)
      if (pollTimer !== null) clearInterval(pollTimer)
      if (timeoutTimer !== null) clearTimeout(timeoutTimer)
      resolve(ok)
    }

    const check = (): void => {
      if (!isAnyCompositionActive()) finish(true)
    }

    compositionEndWaiters.add(check)
    timeoutTimer = setTimeout(
      () => finish(!isAnyCompositionActive()),
      Math.max(0, deadline - Date.now())
    )
    pollTimer = setInterval(check, 16)
    blurActiveElement()
    check()
  })

  if (!settled) return { ok: false, reason: 'ime-timeout' }
  const frameSettled = await nextAnimationFrameWithDeadline(deadline)
  if (!frameSettled || isAnyCompositionActive()) return { ok: false, reason: 'ime-timeout' }
  setContainersInert(true)
  return { ok: true }
}

/**
 * Synchronously toggles the close-quiesce editing lock without running IME
 * blur/settlement timers (used by state-driven locks; `engageCloseQuiescence`
 * owns IME settlement before applying `inert = true` during flush).
 */
export function setCloseQuiesceLocked(locked: boolean): void {
  const wasQuiesced = closeQuiesced
  closeQuiesced = locked
  if (!locked) {
    if (wasQuiesced) {
      setQueryClientCloseQuiesced(false)
    }
    setContainersInert(false)
  } else {
    if (!wasQuiesced) {
      setQueryClientCloseQuiesced(true)
    }
    if (!isAnyCompositionActive()) {
      setContainersInert(true)
    }
  }
}

export function releaseCloseQuiescence(): void {
  setCloseQuiesceLocked(false)
}

export function resetCloseQuiesceForTests(): void {
  closeQuiesced = false
  setCloseReadsSuppressed(false)
  domCompositionDepth = 0
  containers.clear()
  compositionProbes.clear()
  compositionEndWaiters.clear()
}

interface CapturedSurfaceState {
  readonly kind: 'autosave' | 'file'
  readonly pageId: string
  readonly handle: AutosaveConflictHandle | null
  readonly revision: number | null
}

function captureSurfaceStates(
  surfaces: readonly FlushableSurface[]
): Array<CapturedSurfaceState | null> {
  return surfaces.map((surface) => {
    const snap = surface.getSettlementSnapshot?.()
    if (!snap) return null
    if (snap.kind === 'autosave') {
      return {
        kind: 'autosave',
        pageId: snap.pageId,
        handle: snap.handle,
        revision: snap.handle ? snap.handle.getCurrentRevision() : null
      }
    }
    return {
      kind: 'file',
      pageId: snap.pageId,
      handle: null,
      revision: null
    }
  })
}

function didAnySurfaceChange(
  before: readonly (CapturedSurfaceState | null)[],
  surfaces: readonly FlushableSurface[]
): boolean {
  for (let i = 0; i < surfaces.length; i += 1) {
    const prev = before[i] ?? null
    const snap = surfaces[i]?.getSettlementSnapshot?.() ?? null
    if (prev === null && snap === null) continue
    if (prev === null || snap === null) return true
    if (prev.kind !== snap.kind || prev.pageId !== snap.pageId) return true
    if (snap.kind === 'autosave') {
      if (prev.handle !== snap.handle) return true
      if (
        snap.handle &&
        prev.revision !== null &&
        snap.handle.getCurrentRevision() > prev.revision
      ) {
        return true
      }
    }
  }
  return false
}

function awaitWithDeadline<T>(
  promise: Promise<T>,
  deadlineMs: number
): Promise<{ timedOut: false; value: T } | { timedOut: true }> {
  const remaining = deadlineMs - Date.now()
  if (remaining <= 0) {
    void promise.catch(() => {})
    return Promise.resolve({ timedOut: true })
  }
  return new Promise((resolve, reject) => {
    let done = false
    const timer = setTimeout(() => {
      if (done) return
      done = true
      resolve({ timedOut: true })
    }, remaining)
    promise.then(
      (value) => {
        if (done) return
        done = true
        clearTimeout(timer)
        resolve({ timedOut: false, value })
      },
      (err) => {
        if (done) return
        done = true
        clearTimeout(timer)
        reject(err)
      }
    )
  })
}

async function flushAndWaitIdle(
  surfaces: readonly FlushableSurface[],
  deadlineMs: number
): Promise<{ ok: true } | { ok: false; reason: 'flush-failed' | 'cancelled' | 'flush-timeout' }> {
  let anyFailed = false
  let anyCancelled = false
  for (const surface of surfaces) {
    if (deadlineMs - Date.now() <= 0) return { ok: false, reason: 'flush-timeout' }
    let res: { timedOut: true } | { timedOut: false; value: boolean | 'cancelled' }
    try {
      res = await awaitWithDeadline(surface.flush(), deadlineMs)
    } catch {
      anyFailed = true
      continue
    }
    if (res.timedOut) return { ok: false, reason: 'flush-timeout' }
    if (res.value === 'cancelled') anyCancelled = true
    else if (res.value === false) anyFailed = true
  }
  for (const surface of surfaces) {
    const snap = surface.getSettlementSnapshot?.()
    if (snap?.kind === 'autosave' && snap.handle) {
      if (deadlineMs - Date.now() <= 0) return { ok: false, reason: 'flush-timeout' }
      let idle: { timedOut: true } | { timedOut: false; value: unknown }
      try {
        idle = await awaitWithDeadline(snap.handle.waitForIdle(), deadlineMs)
      } catch {
        anyFailed = true
        continue
      }
      if (idle.timedOut) return { ok: false, reason: 'flush-timeout' }
    }
  }
  if (anyFailed) return { ok: false, reason: 'flush-failed' }
  if (anyCancelled) return { ok: false, reason: 'cancelled' }
  return { ok: true }
}

function areSurfacesSettled(surfaces: readonly FlushableSurface[]): boolean {
  if (isAnyCompositionActive()) return false
  if (hasPendingAttachmentMutations()) return false
  if (hasPendingMarkdownUploadWidgets()) return false
  for (const surface of surfaces) {
    const snap = surface.getSettlementSnapshot?.()
    if (!snap) continue
    if (snap.kind === 'autosave' && snap.handle) {
      if (snap.handle.getPendingSnapshot() !== null) return false
    } else if (snap.kind === 'file') {
      if (snap.dirty || snap.saving || snap.converting || snap.hasPendingRetry) return false
    }
  }
  return true
}

/**
 * Runs the full Part 6 settlement sequence:
 * 1. Engage close quiescence (IME settlement -> `inert = true`).
 * 2. Wait for admitted attachment mutations (without evicting unsettled BlockNote tokens).
 * 3. Unconditionally flush all active surfaces (QuickEdit + main) and await `waitForIdle()`.
 * 4. Verify settlement; re-drain once if any revision advanced during flush.
 */
export async function runDualSurfaceFlushAndVerify(
  surfaces: readonly FlushableSurface[],
  budgetMs = 15_000
): Promise<DualFlushResult> {
  const deadline = Date.now() + Math.max(0, budgetMs)
  const remainingMs = (): number => Math.max(0, deadline - Date.now())

  const quiesce = await engageCloseQuiescence(remainingMs())
  if (!quiesce.ok) return { ok: false, reason: quiesce.reason }

  const attachResult = await waitForPendingAttachmentMutations(remainingMs())
  if (!attachResult.settled) {
    return { ok: false, reason: attachResult.reason }
  }

  const beforeStates = captureSurfaceStates(surfaces)
  const firstPass = await flushAndWaitIdle(surfaces, deadline)
  if (!firstPass.ok) return firstPass

  if (didAnySurfaceChange(beforeStates, surfaces) || !areSurfacesSettled(surfaces)) {
    if (hasPendingAttachmentMutations() || hasPendingMarkdownUploadWidgets()) {
      const attachPass2 = await waitForPendingAttachmentMutations(remainingMs())
      if (!attachPass2.settled) return { ok: false, reason: attachPass2.reason }
    }
    const secondStates = captureSurfaceStates(surfaces)
    const secondPass = await flushAndWaitIdle(surfaces, deadline)
    if (!secondPass.ok) return secondPass
    if (didAnySurfaceChange(secondStates, surfaces) || !areSurfacesSettled(surfaces)) {
      return { ok: false, reason: 'unsettled' }
    }
  }

  return { ok: true }
}

export function buildDualCloseSurfaces(
  quickEditRef: { readonly current: FlushableSurface | null },
  mainFlushRef: { readonly current: (() => Promise<boolean | 'cancelled'>) | null },
  mainSettlementRef: { readonly current: (() => SurfaceSettlementSnapshot | null) | null }
): FlushableSurface[] {
  return [
    {
      flush: () => quickEditRef.current?.flush() ?? Promise.resolve(true),
      getSettlementSnapshot: () => quickEditRef.current?.getSettlementSnapshot?.() ?? null
    },
    {
      flush: () => (mainFlushRef.current ? mainFlushRef.current() : Promise.resolve(true)),
      getSettlementSnapshot: () => mainSettlementRef.current?.() ?? null
    }
  ]
}
