import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import type { Page } from '@playwright/test'

/**
 * Shared Playwright helper that installs Tauri's official `@tauri-apps/api/mocks`
 * runtime (`mockWindows` + `mockIPC` with `shouldMockEvents: true`) before the
 * app boots, plus the `window.isTauri = true` flag that Tauri's native bootstrap
 * injects so `@tauri-apps/api/core`'s `isTauri()` guard returns `true`.
 */

export interface TauriMockOptions {
  /** Label for the mocked main window (defaults to `'main'`). */
  windowLabel?: string
  /** Result of `get_close_behavior` (`'reject'` simulates an unreadable desktop.json). */
  closeBehavior?: 'minimize' | 'quit' | 'ask' | 'reject'
}

interface InjectedTauriMocks {
  mockIPC: (
    cb: (cmd: string, payload?: Record<string, unknown>) => unknown,
    options?: { shouldMockEvents?: boolean }
  ) => void
  mockWindows: (current: string, ...additionalWindows: string[]) => void
  clearMocks: () => void
}

interface TauriMockWindow {
  isTauri?: boolean
  __rtwikiTauriMocks?: InjectedTauriMocks
  __rtwikiInvoked?: string[]
  __TAURI_INTERNALS__?: {
    invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>
  }
}

const require = createRequire(import.meta.url)
const tauriMocksCjs = readFileSync(require.resolve('@tauri-apps/api/mocks'), 'utf8')
const tauriMocksInitScript = `;(function (exports) {\n${tauriMocksCjs}\n})((window.__rtwikiTauriMocks = {}));`

/**
 * Installs the official Tauri IPC + window mocks on `page` before any page
 * scripts execute.
 */
export async function installTauriMock(page: Page, options: TauriMockOptions = {}): Promise<void> {
  const config = {
    windowLabel: options.windowLabel ?? 'main',
    closeBehavior: options.closeBehavior ?? 'minimize'
  }

  await page.addInitScript({ content: tauriMocksInitScript })
  await page.addInitScript((cfg) => {
    const win = window as unknown as TauriMockWindow
    const mocks = win.__rtwikiTauriMocks
    if (!mocks) {
      throw new Error('Official @tauri-apps/api/mocks runtime failed to initialize')
    }

    const invoked: string[] = []
    win.__rtwikiInvoked = invoked

    mocks.mockWindows(cfg.windowLabel)
    mocks.mockIPC(
      (cmd) => {
        invoked.push(cmd)
        if (cmd === 'plugin:window|is_maximized') return false
        if (cmd === 'get_close_behavior') {
          if (cfg.closeBehavior === 'reject') {
            throw new Error('desktop.json unreadable')
          }
          return cfg.closeBehavior
        }
        return undefined
      },
      { shouldMockEvents: true }
    )

    // Tauri's native webview bootstrap sets `window.isTauri = true`; the mock
    // package sets `__TAURI_INTERNALS__` and `__TAURI_EVENT_PLUGIN_INTERNALS__`
    // without toggling `isTauri`, so set it explicitly to mirror native mode.
    win.isTauri = true
  }, config)
}

/** Returns the list of non-event IPC commands invoked on `page`. */
export async function getInvokedTauriCommands(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as TauriMockWindow).__rtwikiInvoked ?? [])
}

/** Emits a Tauri event through the official `mockIPC` event pipeline. */
export async function emitTauriEvent(
  page: Page,
  event: string,
  payload: unknown = null
): Promise<void> {
  await page.evaluate(
    async ({ name, data }) => {
      const internals = (window as unknown as TauriMockWindow).__TAURI_INTERNALS__
      if (!internals) {
        throw new Error('Tauri mock is not installed on this page')
      }
      await internals.invoke('plugin:event|emit', { event: name, payload: data })
    },
    { name: event, data: payload }
  )
}
