import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * The authored-HTML bridge (ADR-035): an HTML note's own JavaScript can read
 * notes through the validated parent bridge, and only when scripting is
 * enabled. The frame stays opaque-origin throughout.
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

test.describe('authored-HTML bridge', () => {
  test('reads a note, lists pages and shows a message when JS is enabled', async ({
    page,
    request
  }) => {
    const targetTitle = uniqueTitle('Bridge Target')
    const targetId = await seedPage(request, targetTitle, 'rich', '[]')
    const title = uniqueTitle('Bridge Host')
    const html = [
      '<p id="out">waiting</p>',
      '<script>',
      '  (async function () {',
      '    try {',
      `      var note = await rtwiki.readNote('${targetId}')`,
      '      var pages = await rtwiki.listPages()',
      "      await rtwiki.showMessage('bridge notice')",
      "      document.getElementById('out').textContent = 'read:' + note.title + '|pages:' + (pages.length > 0 ? 'some' : 'none')",
      '    } catch (error) {',
      "      document.getElementById('out').textContent = 'error:' + error.message",
      '    }',
      '  })()',
      '</script>'
    ].join('\n')
    await seedPage(request, title, 'html', JSON.stringify({ version: 3, html, jsEnabled: true }))
    await openPage(page, title)

    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('#out')).toContainText(`read:${targetTitle}`, { timeout: 20_000 })
    await expect(frame.locator('#out')).toContainText('pages:some')
    await expect(page.getByTestId('preview-bridge-notice')).toContainText('bridge notice')
  })

  test('no bridge API exists when JS is disabled', async ({ page, request }) => {
    const title = uniqueTitle('Bridge Off')
    await seedPage(
      request,
      title,
      'html',
      JSON.stringify({ version: 3, html: '<p id="out">inert</p>', jsEnabled: false })
    )
    await openPage(page, title)

    const iframe = page.getByTestId('preview-iframe')
    await expect(iframe).toBeVisible()
    const srcdoc = (await iframe.getAttribute('srcdoc')) ?? ''
    // The bootstrap carries the bridge code, but inert mode must never call it.
    expect(srcdoc).not.toContain('installBridge();')
    expect(srcdoc).not.toContain('__BRIDGE_INSTALL__')
  })

  test('a request with the wrong channel gets no response', async ({ page, request }) => {
    const title = uniqueTitle('Bridge Spoof')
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

  test('bridge errors reach the page: missing note and invalid id', async ({ page, request }) => {
    const title = uniqueTitle('Bridge Errors')
    const html = [
      '<p id="missing">waiting</p>',
      '<p id="invalid">waiting</p>',
      '<script>',
      "  rtwiki.readNote('00000000-0000-4000-8000-000000000000').then(",
      "    function () { document.getElementById('missing').textContent = 'resolved' },",
      "    function (error) { document.getElementById('missing').textContent = 'error:' + error.message }",
      '  )',
      "  rtwiki.readNote('not-an-id').then(",
      "    function () { document.getElementById('invalid').textContent = 'resolved' },",
      "    function (error) { document.getElementById('invalid').textContent = 'error:' + error.message }",
      '  )',
      '</script>'
    ].join('\n')
    await seedPage(request, title, 'html', JSON.stringify({ version: 3, html, jsEnabled: true }))
    await openPage(page, title)

    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('#missing')).toHaveText('error:not_found', { timeout: 20_000 })
    await expect(frame.locator('#invalid')).toHaveText('error:invalid_id')
  })

  test('a burst over the rate limit is answered with rate_limited', async ({ page, request }) => {
    const title = uniqueTitle('Bridge Rate')
    const html = [
      '<p id="out">waiting</p>',
      '<script>',
      '  var calls = []',
      '  for (var i = 0; i < 30; i++) {',
      '    calls.push(rtwiki.showMessage("m" + i).then(function () { return "ok" }, function (error) { return error.message }))',
      '  }',
      '  Promise.all(calls).then(function (results) {',
      "    document.getElementById('out').textContent = 'limited:' + results.filter(function (r) { return r === 'rate_limited' }).length",
      '  })',
      '</script>'
    ].join('\n')
    await seedPage(request, title, 'html', JSON.stringify({ version: 3, html, jsEnabled: true }))
    await openPage(page, title)

    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('#out')).toContainText('limited:', { timeout: 20_000 })
    const text = (await frame.locator('#out').textContent()) ?? ''
    expect(Number(text.split(':')[1])).toBeGreaterThan(0)
  })
})
