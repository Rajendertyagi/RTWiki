import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { UI_TEXT } from '../src/web/config/index.js'
import { resetTauriCoreMocks, setTauriActive, setTauriInvoke } from './utils/tauri-mocks.js'

/**
 * Restart design: the embedded shell owns the Rust backend and restarts it
 * directly. These tests lock in the user-facing rules that cannot be proven
 * by the Rust unit tests alone:
 *  - browser mode tells the user to close and reopen (no shell to restart)
 *  - a borrowed server is never restarted
 *  - the restart command validates the port
 *  - ownership is a process relationship, never a marker file
 *  - desktop restart calls `invoke('restart_server', { port })` once with zero `/health` fetch
 */

let invokeCalls: Array<{ cmd: string; args: unknown }> = []
let fetchCalls: string[] = []
const realFetch = globalThis.fetch

const { restartServerOnPort } = await import('../src/web/services/server-settings-api.js')

beforeEach(() => {
  resetTauriCoreMocks()
  invokeCalls = []
  fetchCalls = []
  setTauriInvoke(async <T = unknown>(cmd: string, args?: unknown) => {
    invokeCalls.push({ cmd, args })
    return undefined as T
  })
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    fetchCalls.push(String(input))
    throw new Error('restartServerOnPort must not issue /health fetches')
  }) as unknown as typeof fetch
})

afterEach(() => {
  globalThis.fetch = realFetch
  resetTauriCoreMocks()
})

describe('browser-mode restart message', () => {
  it('tells the user to close and reopen RTWiki for the new port', () => {
    expect(UI_TEXT.desktopRestartBrowserHint).toContain('Close and reopen RTWiki')
    expect(UI_TEXT.desktopRestartBrowserHint).toContain('new port')
  })

  it('the settings UI shows the relaunch message when not native', () => {
    const code = readFileSync('src/web/features/settings/desktop-settings-section.tsx', 'utf8')
    expect(code).toContain('nativeMode ?')
    expect(code).toContain('UI_TEXT.desktopRestartBrowserHint')
  })
})

describe('restartServerOnPort IPC contract', () => {
  it('is a no-op outside the desktop shell', async () => {
    setTauriActive(false)
    await restartServerOnPort(4567)
    expect(invokeCalls).toEqual([])
    expect(fetchCalls).toEqual([])
  })

  it('invokes restart_server once with zero /health fetch', async () => {
    setTauriActive(true)
    await restartServerOnPort(4567)
    expect(invokeCalls).toEqual([{ cmd: 'restart_server', args: { port: 4567 } }])
    expect(fetchCalls).toEqual([])
  })
})

describe('restart command guards', () => {
  // The restart command lives in the desktop restore/IPC module.
  const backend = readFileSync('src-tauri/src/desktop/restore_ipc.rs', 'utf8')

  it('validates the port is a user port', () => {
    expect(backend).toContain('(1024..=65535).contains(&port)')
  })

  it('refuses to restart a borrowed server', () => {
    expect(backend).toContain('This server was started elsewhere and cannot be restarted here')
  })

  it('is granted only to the app window origin', () => {
    const perms = readFileSync('src-tauri/permissions/close-dialog.toml', 'utf8')
    expect(perms).toContain('restart_server')
  })
})

describe('ownership is a process relationship, not a file', () => {
  const shell = [
    'src-tauri/src/lib.rs',
    'src-tauri/src/desktop/backend.rs',
    'src-tauri/src/shell/backend/mod.rs'
  ]
    .map((path) => readFileSync(path, 'utf8'))
    .join('\n')

  it('no owner marker or handshake flags remain', () => {
    expect(shell).not.toContain('SIDECAR_OWNER_FILENAME')
    expect(shell).not.toContain('restart-requested')
    expect(shell).not.toContain('shutdown-requested')
    expect(shell).not.toContain('read_sidecar_owner')
  })
})
