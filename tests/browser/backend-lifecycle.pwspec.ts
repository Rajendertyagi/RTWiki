import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'

const RECOVERY_SHELL_HTML = readFileSync(
  join(process.cwd(), 'src-tauri', 'frontend-dist', 'index.html'),
  'utf8'
)

test('native mode disables build-update polling on focus', async ({ page }) => {
  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>
    w.isTauri = true
    w.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {}
    }
    w.__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: 'main' },
        currentWebview: { label: 'main' }
      },
      invoke: async (cmd: string) => {
        if (cmd === 'get_backend_lifecycle') {
          return {
            transitionId: 1,
            state: 'running',
            initiatingCause: null,
            effectiveAction: null,
            fatal: false,
            serverAvailable: true,
            resourcesSettled: false,
            at: '2026-12-28T12:00:00.000Z'
          }
        }
        return null
      },
      transformCallback: () => 0,
      unregisterCallback: () => {}
    }
  })

  await page.goto('/')
  await expect(page.getByRole('heading', { name: 'Pages' })).toBeVisible({ timeout: 20_000 })

  let indexFetches = 0
  await page.route('**/', async (route) => {
    indexFetches += 1
    const response = await route.fetch()
    const body = (await response.text()).replace(
      /\/assets\/index-[A-Za-z0-9_-]+\.js/,
      '/assets/index-NEWBUILD.js'
    )
    await route.fulfill({ response, body })
  })

  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await page.waitForTimeout(300)

  expect(indexFetches).toBe(0)
  await expect(page.getByTestId('build-update-banner')).toHaveCount(0)
})

test('bundled recovery shell consumes backend:lifecycle and uses a fresh deadline on live updates', async ({
  page
}) => {
  await page.route('http://tauri.localhost/index.html', async (route) => {
    await route.fulfill({
      status: 200,
      contentType: 'text/html; charset=utf-8',
      body: RECOVERY_SHELL_HTML
    })
  })

  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>
    let fakeNow = 1_000
    window.performance.now = () => fakeNow

    let currentLifecycle = {
      transitionId: 2,
      state: 'stopping',
      initiatingCause: 'user-stop',
      effectiveAction: 'stop-server',
      fatal: false,
      serverAvailable: false,
      resourcesSettled: false,
      message: 'Stopping local server for maintenance.',
      at: '2026-12-28T12:00:00.000Z'
    }

    const listeners: Record<string, Array<() => void>> = {}
    let quitClicks = 0

    w.__TEST_SHELL__ = {
      advanceClock: (ms: number) => {
        fakeNow += ms
      },
      setLifecycle: (next: typeof currentLifecycle) => {
        currentLifecycle = next
      },
      emitLifecycle: () => {
        for (const fn of listeners['backend:lifecycle'] || []) fn()
      },
      getQuitClicks: () => quitClicks
    }

    w.__TAURI__ = {
      core: {
        invoke: async (cmd: string) => {
          if (cmd === 'get_startup_recovery_status') return null
          if (cmd === 'get_restore_status') return { kind: 'none' }
          if (cmd === 'get_backend_lifecycle') return currentLifecycle
          if (cmd === 'quit_application') {
            quitClicks += 1
            return null
          }
          return null
        }
      },
      event: {
        listen: async (name: string, cb: () => void) => {
          listeners[name] = listeners[name] || []
          listeners[name].push(cb)
          return () => {}
        }
      }
    }
  })

  await page.goto('http://tauri.localhost/index.html')

  await expect(page.locator('#title')).toHaveText('Stopping RTWiki…')
  await expect(page.locator('#detail')).toContainText('Stopping local server for maintenance.')
  await expect(page.getByRole('button', { name: 'Reload' })).toHaveCount(0)

  // Advance clock past the initial 5000ms startup deadline to verify Safeguard #3
  // (each live reconciliation allocates a fresh bounded IPC deadline).
  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_SHELL__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_SHELL__
    api.advanceClock(15_000)
    api.setLifecycle({
      transitionId: 3,
      state: 'failed',
      initiatingCause: 'crash',
      effectiveAction: 'quit',
      fatal: true,
      serverAvailable: false,
      resourcesSettled: false,
      message: 'Shutdown coordinator exited unexpectedly',
      failureReason: 'coordinator panicked',
      at: '2026-12-28T12:00:15.000Z'
    })
    api.emitLifecycle()
  })

  await expect(page.locator('#title')).toHaveText('RTWiki stopped with an error')
  await expect(page.locator('#detail')).toContainText('coordinator panicked')
  await expect(page.locator('#guidance')).toContainText('Local resources may still be settling')

  // Clicking Quit RTWiki invokes quit_application.
  await page.getByRole('button', { name: 'Quit RTWiki' }).click()
  const quitClicks = await page.evaluate(() =>
    (
      window as unknown as { __TEST_SHELL__: { getQuitClicks: () => number } }
    ).__TEST_SHELL__.getQuitClicks()
  )
  expect(quitClicks).toBe(1)
})

test('recovery shell still reads backend lifecycle when restore IPC fails, avoids false stopped state, and reconciles fresh restore status', async ({
  page
}) => {
  await page.route('http://tauri.localhost/index.html', async (route) => {
    await route.fulfill({
      status: 200,
      contentType: 'text/html; charset=utf-8',
      body: RECOVERY_SHELL_HTML
    })
  })

  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>
    const listeners: Record<string, Array<() => void>> = {}
    let restoreMode: 'fail' | 'unavailable' | 'succeeded' = 'fail'
    let lifecycleMode: 'fail' | 'unsettled-failed' | 'stopped' = 'fail'
    let lifecycleReads = 0

    w.__TEST_SHELL__ = {
      setRestoreMode: (m: typeof restoreMode) => {
        restoreMode = m
      },
      setLifecycleMode: (m: typeof lifecycleMode) => {
        lifecycleMode = m
      },
      emitLifecycle: () => {
        for (const fn of listeners['backend:lifecycle'] || []) fn()
      },
      getLifecycleReads: () => lifecycleReads
    }

    w.__TAURI__ = {
      core: {
        invoke: async (cmd: string) => {
          if (cmd === 'get_startup_recovery_status') return null
          if (cmd === 'get_restore_status') {
            if (restoreMode === 'fail') throw new Error('restore IPC failed')
            if (restoreMode === 'unavailable') {
              return { kind: 'unavailable', detail: 'Restore journal temporarily busy.' }
            }
            return {
              kind: 'found',
              operation: {
                operationId: 'op-99',
                state: 'succeeded',
                stage: 'succeeded',
                workerState: 'closed',
                detail: 'Restore completed cleanly.'
              }
            }
          }
          if (cmd === 'get_backend_lifecycle') {
            lifecycleReads += 1
            if (lifecycleMode === 'fail') throw new Error('lifecycle IPC failed')
            if (lifecycleMode === 'unsettled-failed') {
              return {
                transitionId: 4,
                state: 'failed',
                initiatingCause: 'restore',
                effectiveAction: 'stop-server',
                fatal: false,
                serverAvailable: true,
                resourcesSettled: false,
                message: 'Unsettled lifecycle failure',
                failureReason: 'Unsettled lifecycle failure',
                at: '2026-12-28T12:00:05.000Z'
              }
            }
            return {
              transitionId: 2,
              state: 'stopped',
              initiatingCause: 'restore',
              effectiveAction: 'stop-server',
              fatal: false,
              serverAvailable: false,
              resourcesSettled: true,
              message: 'Backend stopped for restore.',
              at: '2026-12-28T12:00:02.000Z'
            }
          }
          return null
        }
      },
      event: {
        listen: async (name: string, cb: () => void) => {
          listeners[name] = listeners[name] || []
          listeners[name].push(cb)
          return () => {}
        }
      }
    }
  })

  await page.goto('http://tauri.localhost/index.html')

  // 1. Both restore and lifecycle IPC failed: must NOT falsely claim "RTWiki has stopped".
  await expect(page.locator('#title')).toHaveText('Unable to confirm RTWiki status')
  await expect(page.getByRole('button', { name: 'Retry status check' })).toBeVisible()
  const readsAfterFailure = await page.evaluate(() =>
    (
      window as unknown as { __TEST_SHELL__: { getLifecycleReads: () => number } }
    ).__TEST_SHELL__.getLifecycleReads()
  )
  expect(readsAfterFailure).toBeGreaterThanOrEqual(1)

  // 2. Restore IPC still fails, lifecycle succeeds with stopped: lifecycle read still executes and renders.
  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_SHELL__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_SHELL__
    api.setLifecycleMode('stopped')
  })
  await page.getByRole('button', { name: 'Retry status check' }).click()
  await expect(page.locator('#title')).toHaveText('RTWiki has stopped')

  // 3. Transient "unavailable" restore panel does NOT latch permanently: fresh reconcile updates to "Restore succeeded".
  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_SHELL__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_SHELL__
    api.setRestoreMode('unavailable')
    api.emitLifecycle()
  })
  await expect(page.locator('#title')).toHaveText('Restore status unavailable')

  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_SHELL__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_SHELL__
    api.setRestoreMode('succeeded')
    api.emitLifecycle()
  })
  await expect(page.locator('#title')).toHaveText('Restore succeeded')

  // 4. Unsettled non-fatal lifecycle failure takes priority over the restore panel (aligned with React overlay).
  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_SHELL__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_SHELL__
    api.setLifecycleMode('unsettled-failed')
    api.emitLifecycle()
  })
  await expect(page.locator('#title')).toHaveText('RTWiki stopped with an error')
  await expect(page.locator('#detail')).toContainText('Unsettled lifecycle failure')
})

test('recovery shell preserves startup metadata on fatal failure, validates states, and aligns non-fatal failed priority', async ({
  page
}) => {
  await page.route('http://tauri.localhost/**', async (route) => {
    await route.fulfill({
      status: 200,
      contentType: 'text/html; charset=utf-8',
      body: RECOVERY_SHELL_HTML
    })
  })

  await page.addInitScript(() => {
    let lifecycleMode = 'invalid-state'
    let startupPayload: Record<string, unknown> | null = {
      kind: 'corrupt_database',
      detail: 'Database integrity check failed.',
      dataDir: 'C:\\Users\\Test\\AppData\\Local\\RTWiki\\data',
      preservedFilename: 'rtwiki.corrupt.sqlite'
    }
    let restoreMode = 'succeeded'
    const listeners: Record<string, Array<() => void>> = {}
    const w = window as unknown as Record<string, unknown>
    w.__TEST_AUDIT__ = {
      setLifecycleMode: (mode: string) => {
        lifecycleMode = mode
      },
      setStartupPayload: (payload: Record<string, unknown> | null) => {
        startupPayload = payload
      },
      setRestoreMode: (mode: string) => {
        restoreMode = mode
      },
      emitLifecycle: () => {
        for (const cb of listeners['backend:lifecycle'] || []) cb()
      }
    }
    w.__TAURI__ = {
      core: {
        invoke: async (cmd: string) => {
          if (cmd === 'get_startup_recovery_status') return startupPayload
          if (cmd === 'get_restore_status') {
            if (restoreMode === 'succeeded') {
              return {
                kind: 'found',
                operation: {
                  operationId: 'op-42',
                  state: 'succeeded',
                  stage: 'done',
                  workerState: 'stopped'
                }
              }
            }
            return { kind: 'none' }
          }
          if (cmd === 'get_backend_lifecycle') {
            if (lifecycleMode === 'invalid-state') {
              return {
                transitionId: 1,
                state: 'unknown-bogus-state',
                fatal: false,
                serverAvailable: false,
                resourcesSettled: true
              }
            }
            if (lifecycleMode === 'fatal-startup') {
              return {
                transitionId: 2,
                state: 'failed',
                initiatingCause: 'startup',
                effectiveAction: 'quit',
                fatal: true,
                serverAvailable: false,
                resourcesSettled: true,
                failureReason: 'Startup failed fatally.',
                at: '2026-12-28T12:00:02.000Z'
              }
            }
            if (lifecycleMode === 'settled-nonfatal-failed') {
              return {
                transitionId: 3,
                state: 'failed',
                initiatingCause: 'restore',
                effectiveAction: null,
                fatal: false,
                serverAvailable: true,
                resourcesSettled: true,
                failureReason: 'Settled non-fatal restore error.',
                at: '2026-12-28T12:00:03.000Z'
              }
            }
          }
          return null
        }
      },
      event: {
        listen: async (name: string, cb: () => void) => {
          listeners[name] = listeners[name] || []
          listeners[name].push(cb)
          return () => {}
        }
      }
    }
  })

  await page.goto('http://tauri.localhost/index.html')

  // F6: arbitrary lifecycle state string is rejected, so startup recovery renders and retry is visible.
  await expect(page.locator('#title')).toHaveText('Database could not be opened')
  await expect(page.locator('#meta')).toContainText('rtwiki.corrupt.sqlite')

  // F2: fatal lifecycle failure takes priority while preserving Data folder, Preserved file, and Recovery reason.
  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_AUDIT__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_AUDIT__
    api.setLifecycleMode('fatal-startup')
    api.emitLifecycle()
  })
  await expect(page.locator('#title')).toHaveText('RTWiki stopped with an error')
  await expect(page.locator('#detail')).toContainText('Startup failed fatally.')
  await expect(page.locator('#detail')).toContainText('Database integrity check failed.')
  await expect(page.locator('#meta')).toContainText('C:\\Users\\Test\\AppData\\Local\\RTWiki\\data')
  await expect(page.locator('#meta')).toContainText('rtwiki.corrupt.sqlite')

  // F4: non-fatal, settled failed state takes priority over restore status (aligned with React overlay).
  await page.evaluate(() => {
    const api = (
      window as unknown as { __TEST_AUDIT__: Record<string, (...args: unknown[]) => void> }
    ).__TEST_AUDIT__
    api.setStartupPayload(null)
    api.setLifecycleMode('settled-nonfatal-failed')
    api.emitLifecycle()
  })
  await expect(page.locator('#title')).toHaveText('RTWiki stopped with an error')
  await expect(page.locator('#detail')).toContainText('Settled non-fatal restore error.')
})
