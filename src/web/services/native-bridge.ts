/**
 * Guarded bridge to the Tauri desktop shell (ADR-011).
 *
 * Uses Tauri's official `isTauri()` guard instead of probing internal globals.
 * When running outside the desktop shell (browser mode) or when a plugin call
 * rejects or is denied, every function returns a typed discriminated union
 * instead of throwing or silently collapsing errors to `false`.
 *
 * Tauri plugin modules are loaded with lazy dynamic imports so the browser
 * bundle path never evaluates them; they are only fetched when native mode is
 * detected at runtime.
 */

import { isTauri } from '@tauri-apps/api/core'

export type NativeFailureReason = 'unsupported' | 'denied' | 'failed'

export type NativeResult<T = Record<never, never>> =
  | ({ ok: true } & T)
  | { ok: false; reason: NativeFailureReason; message: string }

export interface AutostartState {
  /** False in browser mode or when the autostart plugin is unavailable. */
  available: boolean
  enabled: boolean
  reason?: NativeFailureReason
  message?: string
}

function errorMessage(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.trim().length > 0) return error.message
  if (typeof error === 'string' && error.trim().length > 0) return error
  return fallback
}

/** True when the page runs inside the Tauri desktop shell. */
export function isNativeMode(): boolean {
  return isTauri()
}

/** Reads launch-at-login registration. Never throws. */
export async function getAutostartState(): Promise<AutostartState> {
  if (!isNativeMode()) {
    return {
      available: false,
      enabled: false,
      reason: 'unsupported',
      message: 'Launch at login is available only in the desktop app.'
    }
  }
  try {
    const { isEnabled } = await import('@tauri-apps/plugin-autostart')
    return { available: true, enabled: await isEnabled() }
  } catch (error) {
    return {
      available: false,
      enabled: false,
      reason: 'failed',
      message: errorMessage(error, 'Could not read launch-at-login setting.')
    }
  }
}

/**
 * Enables or disables launch-at-login. Returns a typed failure reason so
 * callers can leave the UI unchanged and show the real cause inline.
 */
export async function setAutostartEnabled(
  enabled: boolean
): Promise<NativeResult<{ enabled: boolean }>> {
  if (!isNativeMode()) {
    return {
      ok: false,
      reason: 'unsupported',
      message: 'Launch at login is available only in the desktop app.'
    }
  }
  try {
    const autostart = await import('@tauri-apps/plugin-autostart')
    if (enabled) {
      await autostart.enable()
    } else {
      await autostart.disable()
    }
    return { ok: true, enabled }
  } catch (error) {
    return {
      ok: false,
      reason: 'failed',
      message: errorMessage(error, 'Could not update launch-at-login setting.')
    }
  }
}

let inFlightPermission: Promise<boolean> | null = null

async function ensureNativePermission(
  notify: typeof import('@tauri-apps/plugin-notification'),
  shouldDispatch?: () => boolean
): Promise<boolean> {
  if (inFlightPermission) return inFlightPermission
  const check = (async () => {
    const alreadyGranted = await notify.isPermissionGranted()
    if (alreadyGranted) return true
    if (shouldDispatch && !shouldDispatch()) return false
    return (await notify.requestPermission()) === 'granted'
  })()
  inFlightPermission = check
  try {
    return await check
  } finally {
    if (inFlightPermission === check) {
      inFlightPermission = null
    }
  }
}

/**
 * Requests a native OS toast through the shell. `sendNotification` returns
 * `void`, so success reports `status: 'requested'` rather than delivery.
 * Timeout bounding is owned by the caller's single deadline passed via
 * `shouldDispatch`.
 */
export async function sendNativeNotification(
  title: string,
  body?: string,
  shouldDispatch?: () => boolean
): Promise<NativeResult<{ status: 'requested' }>> {
  if (!isNativeMode()) {
    return {
      ok: false,
      reason: 'unsupported',
      message: 'Native notifications are available only in the desktop app.'
    }
  }
  if (shouldDispatch && !shouldDispatch()) {
    return {
      ok: false,
      reason: 'failed',
      message: 'Notification request was cancelled.'
    }
  }
  try {
    const notify = await import('@tauri-apps/plugin-notification')
    if (shouldDispatch && !shouldDispatch()) {
      return {
        ok: false,
        reason: 'failed',
        message: 'Notification request was cancelled.'
      }
    }
    const granted = await ensureNativePermission(notify, shouldDispatch)
    if (shouldDispatch && !shouldDispatch()) {
      return {
        ok: false,
        reason: 'failed',
        message: 'Notification request was cancelled.'
      }
    }
    if (!granted) {
      return {
        ok: false,
        reason: 'denied',
        message: 'Native notification permission was denied.'
      }
    }
    notify.sendNotification({ title, body })
    return { ok: true, status: 'requested' }
  } catch (error) {
    return {
      ok: false,
      reason: 'failed',
      message: errorMessage(error, 'Native notification request failed.')
    }
  }
}
