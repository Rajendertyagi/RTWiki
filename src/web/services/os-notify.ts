/**
 * Unified OS-notification emit for the Study Scheduler (ADR-011).
 *
 * Prefers the desktop shell's native toast when running inside Tauri and
 * falls back to the Web Notifications API only when native notifications are
 * unsupported (browser mode). Native `denied` / `failed` outcomes are reported
 * once via a dedupe latch that resets after a successful native notification
 * (including after permission recovery), and this helper never throws into the
 * scheduler tick.
 */

import { showBrowserNotification } from './browser-notify.js'
import { type NativeFailureReason, sendNativeNotification } from './native-bridge.js'

let reportedNativeFailure: NativeFailureReason | null = null

/** Resets the one-shot native notification failure latch (for tests). */
export function resetOsNotifyLatchForTests(): void {
  reportedNativeFailure = null
}

function reportNativeFailureOnce(reason: 'denied' | 'failed', message: string): void {
  if (reportedNativeFailure === reason) return
  reportedNativeFailure = reason
  console.warn(`[os-notify] Native notification ${reason}: ${message}`)
}

/** Emits an OS-level notification. Returns true when one was requested/shown. */
export async function showOsNotification(
  title: string,
  body?: string,
  shouldDispatch?: () => boolean
): Promise<boolean> {
  try {
    if (shouldDispatch && !shouldDispatch()) return false
    const result = await sendNativeNotification(title, body, shouldDispatch)
    if (result.ok) {
      reportedNativeFailure = null
      return true
    }
    if (shouldDispatch && !shouldDispatch()) return false
    if (result.reason === 'unsupported') {
      return showBrowserNotification(title, body)
    }
    reportNativeFailureOnce(result.reason, result.message)
    return false
  } catch {
    return false
  }
}
