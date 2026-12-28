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
    w.__TAURI_INTERNALS__ = {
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
      transformCallback: () => 0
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
