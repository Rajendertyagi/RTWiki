import { expect, test } from '@playwright/test'
import {
  getInvokedTauriCalls,
  getInvokedTauriCommands,
  installTauriMock,
  triggerMockCloseRequest
} from './utils/tauri-mock.js'

/**
 * In-app close dialog (Tauri shell only, P2-6 authoritative close-request protocol).
 */

test.describe('In-app close dialog', () => {
  test('shows three actions and a remember checkbox on close request', async ({ page }) => {
    await installTauriMock(page, { closeBehavior: 'ask' })
    await page.goto('/')
    await expect.poll(() => getInvokedTauriCommands(page)).toContain('get_close_request_state')

    await triggerMockCloseRequest(page, { source: 'window-close', effectiveAction: 'ask' })

    await expect(page.getByRole('dialog')).toBeVisible()
    await expect(page.getByText('Close RTWiki?')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Minimize to tray' })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Exit RTWiki' })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Cancel' })).toBeVisible()
    await expect(page.getByRole('checkbox', { name: 'Remember my choice' })).toBeVisible()
  })

  test('minimize resolves via resolve_close_request without rememberChoice when unchecked', async ({
    page
  }) => {
    await installTauriMock(page, { closeBehavior: 'ask' })
    await page.goto('/')
    await expect.poll(() => getInvokedTauriCommands(page)).toContain('get_close_request_state')

    await triggerMockCloseRequest(page, { source: 'window-close', effectiveAction: 'ask' })
    await page.getByRole('button', { name: 'Minimize to tray' }).click()

    await expect.poll(() => getInvokedTauriCommands(page)).toContain('resolve_close_request')
    const calls = await getInvokedTauriCalls(page)
    const resolveCall = calls.find((c) => c.cmd === 'resolve_close_request')
    expect(resolveCall?.args).toMatchObject({ action: 'minimize', rememberChoice: false })
    await expect(page.getByRole('dialog')).toBeHidden()
  })

  test('remember passes rememberChoice: true to resolve_close_request', async ({ page }) => {
    await installTauriMock(page, { closeBehavior: 'ask' })
    await page.goto('/')
    await expect.poll(() => getInvokedTauriCommands(page)).toContain('get_close_request_state')

    await triggerMockCloseRequest(page, { source: 'window-close', effectiveAction: 'ask' })
    await page.getByRole('checkbox', { name: 'Remember my choice' }).check()
    await page.getByRole('button', { name: 'Minimize to tray' }).click()

    await expect.poll(() => getInvokedTauriCommands(page)).toContain('resolve_close_request')
    const calls = await getInvokedTauriCalls(page)
    const resolveCall = calls.find((c) => c.cmd === 'resolve_close_request')
    expect(resolveCall?.args).toMatchObject({ action: 'minimize', rememberChoice: true })
  })

  test('cancel dismisses the dialog via resolve_close_request(cancel)', async ({ page }) => {
    await installTauriMock(page, { closeBehavior: 'ask' })
    await page.goto('/')
    await expect.poll(() => getInvokedTauriCommands(page)).toContain('get_close_request_state')

    await triggerMockCloseRequest(page, { source: 'window-close', effectiveAction: 'ask' })
    await page.getByRole('button', { name: 'Cancel' }).click()

    await expect(page.getByRole('dialog')).toBeHidden()
    const calls = await getInvokedTauriCalls(page)
    const cancelCall = calls.find((c) => c.cmd === 'resolve_close_request')
    expect(cancelCall?.args).toMatchObject({ action: 'cancel' })
  })
})
