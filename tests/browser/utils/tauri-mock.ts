import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import type { Page } from '@playwright/test'

/**
 * Shared Playwright helper that installs Tauri's official `@tauri-apps/api/mocks`
 * runtime (`mockWindows` + `mockIPC` with `shouldMockEvents: true`) before the
 * app boots, plus `window.isTauri = true` and a stateful P2-6 close-request mock.
 */

export interface TauriMockOptions {
  /** Label for the mocked main window (defaults to `'main'`). */
  windowLabel?: string
  /** Initial close behavior used when mocking `begin_close_request` / close events. */
  closeBehavior?: 'minimize' | 'quit' | 'ask'
}

export interface InvokedTauriCall {
  cmd: string
  args: unknown
}

interface TauriMockWindow {
  isTauri?: boolean
  __rtwikiInvoked?: string[]
  __rtwikiInvokedCalls?: InvokedTauriCall[]
  __rtwikiTriggerCloseRequest?: (opts?: {
    source?: 'window-close' | 'tray-quit' | 'stop-server'
    effectiveAction?: 'ask' | 'minimize' | 'quit' | 'stop-server'
  }) => void
  __TAURI_INTERNALS__?: {
    invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>
  }
}

const require = createRequire(import.meta.url)
const tauriMocksCjs = readFileSync(require.resolve('@tauri-apps/api/mocks'), 'utf8')

/**
 * Installs the official Tauri IPC + window mocks on `page` in a single
 * `page.addInitScript()` call before any page scripts execute.
 */
export async function installTauriMock(page: Page, options: TauriMockOptions = {}): Promise<void> {
  const config = {
    windowLabel: options.windowLabel ?? 'main',
    closeBehavior: options.closeBehavior ?? 'ask'
  }

  const content = `;(function (cfg) {
  const mocks = {};
  (function (exports) {
${tauriMocksCjs}
  })(mocks);

  const invoked = [];
  const invokedCalls = [];
  window.__rtwikiInvoked = invoked;
  window.__rtwikiInvokedCalls = invokedCalls;

  let snapshotVersion = 1;
  let nextRequestId = 1;
  let closeState = {
    snapshotVersion,
    pending: null,
    resolving: false,
    lastRequestId: 0,
    lastResolution: null,
    shutdownAction: null,
    shutdownSequence: 0,
    shutdownFatal: false
  };
  const lifecycleState = {
    transitionId: 1,
    state: 'running',
    initiatingCause: null,
    effectiveAction: null,
    fatal: false,
    serverAvailable: true,
    resourcesSettled: false,
    message: null,
    failureReason: null,
    at: new Date().toISOString()
  };

  function cloneState() {
    return JSON.parse(JSON.stringify(closeState));
  }

  function persistRememberedBehavior(action) {
    if (action !== 'minimize' && action !== 'quit') return;
    try {
      void fetch('/api/settings/desktop', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ closeBehavior: action, rememberCloseChoice: true })
      });
    } catch {}
  }

  window.__rtwikiTriggerCloseRequest = function (opts) {
    const source = (opts && opts.source) || 'window-close';
    const effectiveAction = (opts && opts.effectiveAction) || cfg.closeBehavior || 'ask';
    snapshotVersion += 1;
    const reqId = nextRequestId++;
    closeState = {
      ...closeState,
      snapshotVersion,
      lastRequestId: reqId,
      pending: {
        requestId: reqId,
        revision: 1,
        sources: [source],
        effectiveAction
      }
    };
  };

  mocks.mockWindows(cfg.windowLabel);
  mocks.mockIPC(
    function (cmd, args) {
      invoked.push(cmd);
      invokedCalls.push({ cmd, args: args ?? null });
      if (cmd === 'plugin:window|is_maximized') return false;
      if (cmd === 'get_close_request_state') return cloneState();
      if (cmd === 'get_backend_lifecycle') return lifecycleState;
      if (cmd === 'begin_close_request') {
        const source = (args && args.source) || 'stop-server';
        const effectiveAction = source === 'stop-server' ? 'stop-server' : (cfg.closeBehavior || 'ask');
        snapshotVersion += 1;
        const reqId = nextRequestId++;
        closeState = {
          ...closeState,
          snapshotVersion,
          lastRequestId: reqId,
          pending: {
            requestId: reqId,
            revision: 1,
            sources: [source],
            effectiveAction
          }
        };
        return cloneState();
      }
      if (cmd === 'resolve_close_request') {
        const p = closeState.pending;
        const reqId = args && args.requestId;
        const rev = args && args.revision;
        const action = args && args.action;
        const remember = args && args.rememberChoice;
        if (!p || p.requestId !== reqId || p.revision !== rev) {
          return { status: 'stale', snapshot: cloneState() };
        }
        if (remember === true && (action === 'minimize' || action === 'quit')) {
          persistRememberedBehavior(action);
        }
        snapshotVersion += 1;
        closeState = {
          ...closeState,
          snapshotVersion,
          pending: null,
          resolving: false,
          lastResolution: {
            requestId: p.requestId,
            revision: p.revision,
            action,
            status: action === 'cancel' ? 'cancelled' : 'accepted'
          }
        };
        return { status: 'accepted', snapshot: cloneState() };
      }
      if (cmd === 'quit_application') {
        snapshotVersion += 1;
        closeState = {
          ...closeState,
          snapshotVersion,
          pending: null,
          shutdownAction: 'quit',
          shutdownSequence: closeState.shutdownSequence + 1
        };
        return undefined;
      }
      return undefined;
    },
    { shouldMockEvents: true }
  );

  window.isTauri = true;
})(${JSON.stringify(config)});`

  await page.addInitScript({ content })
}

/** Returns the list of non-event IPC commands invoked on `page`. */
export async function getInvokedTauriCommands(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as TauriMockWindow).__rtwikiInvoked ?? [])
}

/** Returns recorded IPC calls with arguments. */
export async function getInvokedTauriCalls(page: Page): Promise<InvokedTauriCall[]> {
  return page.evaluate(() => (window as unknown as TauriMockWindow).__rtwikiInvokedCalls ?? [])
}

/** Stages a pending close request in the mock Rust manager and emits `rtwiki:close-request`. */
export async function triggerMockCloseRequest(
  page: Page,
  opts?: {
    source?: 'window-close' | 'tray-quit' | 'stop-server'
    effectiveAction?: 'ask' | 'minimize' | 'quit' | 'stop-server'
  }
): Promise<void> {
  await page.evaluate((o) => {
    const w = window as unknown as TauriMockWindow
    w.__rtwikiTriggerCloseRequest?.(o)
  }, opts)
  await emitTauriEvent(page, 'rtwiki:close-request')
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
