import { expect, test } from '@playwright/test'

/**
 * Verifies utility modals (`ShortcutHelpModal` and `StopConfirmModal`)
 * open cleanly, close cleanly, restore focus natively via Mantine, and reopen cleanly.
 */
test.describe('Utility modals focus and reopen lifecycle', () => {
  test('ShortcutHelpModal opens, closes cleanly with focus return, and reopens', async ({
    page
  }) => {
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

  test('StopConfirmModal opens, cancels without stopping with focus return, and reopens', async ({
    page
  }) => {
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
