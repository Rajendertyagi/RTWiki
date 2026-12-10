import { expect, test } from '@playwright/test'

/**
 * A tab that stays open across a rebuild keeps running its old JavaScript.
 * The app must notice the served build changed and offer a reload instead of
 * silently continuing on stale code.
 */
test('a changed build shows the update banner', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByRole('heading', { name: 'Pages' })).toBeVisible({ timeout: 20_000 })

  // Simulate a rebuild: the next index fetch references a different entry asset.
  await page.route('**/', async (route) => {
    const response = await route.fetch()
    const body = (await response.text()).replace(
      /\/assets\/index-[A-Za-z0-9_-]+\.js/,
      '/assets/index-NEWBUILD.js'
    )
    await route.fulfill({ response, body })
  })

  // The check runs when the tab regains focus.
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))

  const banner = page.getByTestId('build-update-banner')
  await expect(banner).toBeVisible({ timeout: 10_000 })
  await expect(banner).toContainText('RTWiki was updated')
  await expect(banner.getByRole('button', { name: 'Reload' })).toBeVisible()
})
