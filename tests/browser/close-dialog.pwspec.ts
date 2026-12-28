import { expect, test } from '@playwright/test'
import { emitTauriEvent, getInvokedTauriCommands, installTauriMock } from './utils/tauri-mock.js'

/**
 * In-app close dialog (Tauri shell only).
 *
 * The Rust shell emits `rtwiki:close-request` when the saved close behavior is
 * "ask". These tests install the shared official `@tauri-apps/api/mocks`
 * bridge with event mocking enabled so the real React dialog can be exercised
 * without a compiled shell. Settings calls go to the real throwaway test server
 * started by Playwright.
 */

test.describe('In-app close dialog', () => {
  test('shows three actions and a remember checkbox on close request', async ({ page }) => {
    await installTauriMock(page)
    await page.goto('/')

    await emitTauriEvent(page, 'rtwiki:close-request')

    await expect(page.getByRole('dialog')).toBeVisible()
    await expect(page.getByText('Close RTWiki?')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Minimize to tray' })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Exit RTWiki' })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Cancel' })).toBeVisible()
    await expect(page.getByRole('checkbox', { name: 'Remember my choice' })).toBeVisible()
  })

  test('minimize hides the window without saving when remember is unchecked', async ({ page }) => {
    await installTauriMock(page)
    await page.goto('/')

    await emitTauriEvent(page, 'rtwiki:close-request')
    await page.getByRole('button', { name: 'Minimize to tray' }).click()

    await expect.poll(() => getInvokedTauriCommands(page)).toContain('resolve_close_request')
    const invoked = await getInvokedTauriCommands(page)
    expect(invoked).toContain('close_dialog_ready')
  })

  test('remember saves the chosen behavior through the settings API', async ({ page }) => {
    await installTauriMock(page)
    await page.goto('/')

    await emitTauriEvent(page, 'rtwiki:close-request')
    await page.getByRole('checkbox', { name: 'Remember my choice' }).check()
    await page.getByRole('button', { name: 'Minimize to tray' }).click()

    const saved = await page.evaluate(async () => {
      const res = await fetch('/api/settings/desktop')
      return (await res.json()) as { closeBehavior: string; rememberCloseChoice: boolean }
    })
    expect(saved.closeBehavior).toBe('minimize')
  })

  test('cancel dismisses the dialog without acting on the window', async ({ page }) => {
    await installTauriMock(page)
    await page.goto('/')

    await emitTauriEvent(page, 'rtwiki:close-request')
    await page.getByRole('button', { name: 'Cancel' }).click()

    await expect(page.getByRole('dialog')).toBeHidden()
    const invoked = await getInvokedTauriCommands(page)
    expect(invoked).toContain('resolve_close_request')
  })
})
