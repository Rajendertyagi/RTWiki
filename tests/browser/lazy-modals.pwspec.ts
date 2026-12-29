import { expect, test } from '@playwright/test'

/**
 * Verifies lazy-loaded utility modals (`ShortcutHelpModal` and `StopConfirmModal`)
 * load on first open, close cleanly, restore focus, and reopen cleanly.
 */
test.describe('Lazy-loaded utility modals', () => {
  test('ShortcutHelpModal opens lazily, closes cleanly, and reopens', async ({ page }) => {
    await page.goto('/')
    const trigger = page.getByTestId('shortcuts-toggle')
    await expect(trigger).toBeVisible()

    await trigger.click()
    const dialog = page.getByRole('dialog', { name: 'Keyboard shortcuts' })
    await expect(dialog).toBeVisible()

    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
    await expect(trigger).toBeFocused()

    await trigger.click()
    await expect(dialog).toBeVisible()
  })

  test('StopConfirmModal opens lazily, cancels without stopping, and reopens', async ({ page }) => {
    await page.goto('/')
    const trigger = page.getByRole('button', { name: 'Stop RTWiki' })
    await expect(trigger).toBeVisible()

    await trigger.click()
    const dialog = page.getByRole('dialog', { name: 'Stop RTWiki' })
    await expect(dialog).toBeVisible()
    await expect(
      dialog.getByText('This will shut down the RTWiki server. Any unsaved changes may be lost.')
    ).toBeVisible()

    await dialog.getByRole('button', { name: 'Cancel' }).click()
    await expect(dialog).toBeHidden()
    await expect(trigger).toBeFocused()

    await trigger.click()
    await expect(dialog).toBeVisible()
  })
})
