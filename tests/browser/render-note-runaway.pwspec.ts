import { type APIRequestContext, expect, test } from '@playwright/test'

async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: 'code' | 'render',
  content: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    data: { title, pageType, content }
  })
  expect(res.status(), 'seed page should be created').toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  return body.page.id
}

test.describe('Render Note runaway termination', () => {
  test('infinite loop is terminated and host stays responsive', async ({ page, request }) => {
    // R-B: the JSX Note stores its own source — no companion Code Note.
    const renderId = await seedPage(
      request,
      `Runaway render ${Date.now()}`,
      'render',
      JSON.stringify({ version: 1, source: 'while (true) {}', mode: 'script', enabled: true })
    )

    await page.goto(`/?page=${renderId}`)
    await expect(page.getByTestId('render-note-workspace')).toBeVisible()

    // The frame should reach an error state (ready timeout / runaway watchdog)
    // and be torn down, while the host page remains responsive.
    await expect(page.getByTestId('render-frame')).toHaveAttribute('data-render-status', 'error', {
      timeout: 20_000
    })
    await expect(page.getByTestId('render-frame-iframe')).toHaveCount(0)

    // Host responsiveness: we can still interact with the app shell.
    await expect(page.getByTestId('render-note-workspace')).toBeVisible()
    const title = await page.title()
    expect(title.length).toBeGreaterThan(0)
  })
})
