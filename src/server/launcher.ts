/**
 * Opens the local wiki in the OS default browser.
 *
 * Design guarantees (see task requirements):
 * - Only loopback URLs are ever opened (never a remote/hostile URL).
 * - Browsers are launched with argument arrays (no shell, no string interpolation).
 * - The opener is dependency-injected so it can be stubbed in tests and never
 *   fired inside tests or CI (callers pass `openBrowser: false` there).
 */

import { isLoopbackHostname } from './utils/request-host.js'

export type Launcher = (url: string) => Promise<void> | void

function isLoopback(url: string): boolean {
  // Parse, don't prefix-match: `http://127.0.0.1:80@evil.example/` starts
  // with a loopback prefix but its host is `evil.example` (the loopback
  // text is userinfo). The parsed hostname is the authority, judged by
  // the one shared loopback definition in `request-host.ts`.
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return false
  }
  if (parsed.protocol !== 'http:') return false
  return isLoopbackHostname(parsed.hostname)
}

function defaultOpen(url: string): void {
  // Argument arrays only; the OS shell is never invoked.
  if (process.platform === 'win32') {
    void Bun.spawn(['rundll32', 'url.dll,FileProtocolHandler', url])
  } else if (process.platform === 'darwin') {
    void Bun.spawn(['open', url])
  } else {
    void Bun.spawn(['xdg-open', url])
  }
}

export async function launchBrowser(url: string, open: Launcher = defaultOpen): Promise<void> {
  if (!isLoopback(url)) {
    throw new Error(`Refusing to open non-loopback URL: ${url}`)
  }
  try {
    await open(url)
  } catch (err) {
    // Re-throw with context so callers can log the browser-open failure.
    throw new Error(`Browser-open failure: ${err instanceof Error ? err.message : String(err)}`)
  }
}
