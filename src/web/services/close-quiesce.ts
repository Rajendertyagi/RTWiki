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

function nextAnimationFrame(): Promise<void> {
  if (typeof requestAnimationFrame === 'function') {
    return new Promise((resolve) => {
      requestAnimationFrame(() => resolve())
    })
  }
  return new Promise((resolve) => {
    setTimeout(resolve, 0)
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
  if (!isAnyCompositionActive()) {
    setContainersInert(true)
    blurActiveElement()
    return { ok: true }
  }

  // Do NOT set inert before compositionend so the browser commits IME text.
  const limitMs = Math.min(IME_SETTLE_MAX_MS, Math.max(0, budgetMs))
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
    timeoutTimer = setTimeout(() => finish(!isAnyCompositionActive()), limitMs)
    pollTimer = setInterval(check, 16)
    blurActiveElement()
    check()
  })

  if (!settled) return { ok: false, reason: 'ime-timeout' }
  await nextAnimationFrame()
  if (isAnyCompositionActive()) return { ok: false, reason: 'ime-timeout' }
  setContainersInert(true)
  return { ok: true }
}

/**
 * Synchronously toggles the close-quiesce editing lock without running IME
 * blur/settlement timers (used by state-driven locks; `engageCloseQuiescence`
 * owns IME settlement before applying `inert = true` during flush).
 */
export function setCloseQuiesceLocked(locked: boolean): void {
  closeQuiesced = locked
  if (!locked) {
    setContainersInert(false)
  } else if (!isAnyCompositionActive()) {
    setContainersInert(true)
  }
}

export function releaseCloseQuiescence(): void {
  setCloseQuiesceLocked(false)
}

export function resetCloseQuiesceForTests(): void {
  closeQuiesced = false
  domCompositionDepth = 0
  containers.clear()
  compositionProbes.clear()
  compositionEndWaiters.clear()
}

function captureRevisions(surfaces: readonly FlushableSurface[]): Map<string, number> {
  const revisions = new Map<string, number>()
  for (let i = 0; i < surfaces.length; i += 1) {
    const snap = surfaces[i]?.getSettlementSnapshot?.()
    if (snap?.kind === 'autosave' && snap.handle) {
      revisions.set(`${i}:${snap.pageId}`, snap.handle.getCurrentRevision())
    }
  }
  return revisions
}

function didAnyRevisionAdvance(
  before: ReadonlyMap<string, number>,
  surfaces: readonly FlushableSurface[]
): boolean {
  for (let i = 0; i < surfaces.length; i += 1) {
    const snap = surfaces[i]?.getSettlementSnapshot?.()
    if (snap?.kind === 'autosave' && snap.handle) {
      const prev = before.get(`${i}:${snap.pageId}`)
      if (prev !== undefined && snap.handle.getCurrentRevision() > prev) {
        return true
      }
    }
  }
  return false
}

async function flushAndWaitIdle(
  surfaces: readonly FlushableSurface[]
): Promise<{ ok: true } | { ok: false; reason: 'flush-failed' | 'cancelled' }> {
  let anyFailed = false
  let anyCancelled = false
  for (const surface of surfaces) {
    const res = await surface.flush()
    if (res === 'cancelled') anyCancelled = true
    else if (res === false) anyFailed = true
  }
  for (const surface of surfaces) {
    const snap = surface.getSettlementSnapshot?.()
    if (snap?.kind === 'autosave' && snap.handle) {
      await snap.handle.waitForIdle()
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
  const startedAt = Date.now()
  const quiesce = await engageCloseQuiescence(budgetMs)
  if (!quiesce.ok) return { ok: false, reason: quiesce.reason }

  const remainingMs = Math.max(0, budgetMs - (Date.now() - startedAt))
  const attachResult = await waitForPendingAttachmentMutations(remainingMs)
  if (!attachResult.settled) {
    return { ok: false, reason: attachResult.reason }
  }

  const beforeRevisions = captureRevisions(surfaces)
  const firstPass = await flushAndWaitIdle(surfaces)
  if (!firstPass.ok) return firstPass

  if (didAnyRevisionAdvance(beforeRevisions, surfaces) || !areSurfacesSettled(surfaces)) {
    const secondRevisions = captureRevisions(surfaces)
    const secondPass = await flushAndWaitIdle(surfaces)
    if (!secondPass.ok) return secondPass
    if (didAnyRevisionAdvance(secondRevisions, surfaces) || !areSurfacesSettled(surfaces)) {
      return { ok: false, reason: 'unsettled' }
    }
  }

  return { ok: true }
}
