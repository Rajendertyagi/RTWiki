import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * The authored-HTML bridge (ADR-035) was retired by the own-code trust
 * model (ADR-048): in-app authored pages now run unsandboxed at app origin
 * with their own scripts executing naturally, so there is no `window.rtwiki`
 * bridge API, no parent-side bridge handler, and no bridge notice surface
 * in either preview mode. The inert document builder still carries the
 * dormant installer text, but nothing installs it (`bridge` is never
 * passed). These tests pin that absence: if a bridge is ever re-enabled,
 * they fail rather than silently passing.
 *
 * Script execution in authored mode and inertness with `jsEnabled: false`
 * are covered in depth by `html-preview-authored.pwspec.ts`; File Note
 * inert previews are covered by `html-preview.pwspec.ts`.
 */

let seq = 0
function uniqueTitle(base: string): string {
  seq += 1
  return `${base} ${Date.now()}-${seq}`
}

async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: 'rich' | 'html',
  content: string
): Promise<string> {
  const res = await request.post('/api/pages', { data: { title, pageType, content } })
  expect(res.status()).toBe(201)
  return ((await res.json()) as { page: { id: string } }).page.id
}

async function openPage(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await page.evaluate(() => sessionStorage.clear())
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
}

test.describe('authored-HTML bridge retired (ADR-048)', () => {
  test('no bridge API exists when JS is enabled; the authored script runs unsandboxed', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Bridge Gone Enabled')
    const html = [
      '<p id="out">waiting</p>',
      '<script>',
      "  document.getElementById('out').textContent = 'ran:' + typeof window.rtwiki",
      '</script>'
    ].join('\n')
    await seedPage(request, title, 'html', JSON.stringify({ version: 3, html, jsEnabled: true }))
    await openPage(page, title)

    const iframe = page.getByTestId('preview-iframe')
    await expect(iframe).toBeVisible()
    // ADR-048: authored pages preview unsandboxed — no sandbox attribute.
    expect(await iframe.getAttribute('sandbox')).toBeNull()

    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('#out')).toContainText('ran:undefined', { timeout: 20_000 })
    await expect(page.getByTestId('preview-bridge-notice')).toHaveCount(0)
  })

  test('no bridge API exists when JS is disabled (inert preview)', async ({ page, request }) => {
    const title = uniqueTitle('Bridge Gone Off')
    await seedPage(
      request,
      title,
      'html',
      JSON.stringify({ version: 3, html: '<p id="out">inert</p>', jsEnabled: false })
    )
    await openPage(page, title)

    const iframe = page.getByTestId('preview-iframe')
    await expect(iframe).toBeVisible()
    await expect(iframe).toHaveAttribute('sandbox', 'allow-scripts')
    const srcdoc = (await iframe.getAttribute('srcdoc')) ?? ''
    // The inert bootstrap carries the dormant installer text, but inert mode
    // must never call it, and no bridge global may exist in the frame.
    expect(srcdoc).not.toContain('installBridge();')
    expect(srcdoc).not.toContain('__BRIDGE_INSTALL__')
    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    const bridgeType = await frame
      .locator('#out')
      .evaluate(() => typeof (window as unknown as Record<string, unknown>).rtwiki)
    expect(bridgeType).toBe('undefined')
  })

  test('a forged bridge request gets no response (no parent bridge handler)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Bridge Gone Spoof')
    const html = [
      '<script>',
      "  window.addEventListener('message', function (event) {",
      "    if (event.data && event.data.type === 'rtwiki-bridge-response') document.documentElement.setAttribute('data-spoof-response', 'yes')",
      '  })',
      "  parent.postMessage({ v: 1, channel: 'ffffffffffffffffffffffffffffffff', type: 'rtwiki-bridge-request', requestId: '0123456789abcdef', op: 'listPages', args: {} }, '*')",
      "  setTimeout(function () { if (!document.documentElement.hasAttribute('data-spoof-response')) document.documentElement.setAttribute('data-spoof', 'none') }, 1500)",
      '</script>'
    ].join('\n')
    await seedPage(request, title, 'html', JSON.stringify({ version: 3, html, jsEnabled: true }))
    await openPage(page, title)

    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('html[data-spoof="none"]')).toBeAttached({ timeout: 15_000 })
  })
})
