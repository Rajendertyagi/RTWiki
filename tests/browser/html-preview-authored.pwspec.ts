import { type APIRequestContext, expect, type Frame, type Page, test } from '@playwright/test'

/**
 * Real-Chromium proof for authored preview execution (Phase 2).
 *
 * With `jsEnabled: true` the authored document's own `<script>` and inline
 * `onclick=` must run inside the sandboxed preview frame — and nowhere else:
 * parent DOM, storage, and network stay blocked. With `jsEnabled: false`
 * both stay inert. No test-injected script bypasses the preview policies;
 * every probe is authored content.
 */

const PREVIEW_FRAME = '[data-testid="preview-iframe"]'

const AUTHORED_HTML = [
  '<!DOCTYPE html>',
  '<html><head><title>authored probe</title></head><body>',
  '<button id="btn" onclick="document.getElementById(\'out\').textContent = \'clicked\'">Go</button>',
  '<p id="out">waiting</p>',
  '<script>',
  "document.documentElement.setAttribute('data-script-ran', 'yes');",
  "document.getElementById('btn').addEventListener('click', function () { document.getElementById('listener').textContent = 'listener-ran'; });",
  'var storageBefore = null;',
  "try { storageBefore = localStorage.getItem('rt-probe'); } catch (e) {}",
  'try {',
  "  localStorage.setItem('rt-probe', 'kept');",
  "  sessionStorage.setItem('rt-session', 'kept');",
  "  document.documentElement.setAttribute('data-storage', 'allowed:' + localStorage.getItem('rt-probe') + ':' + sessionStorage.getItem('rt-session') + ':' + (storageBefore === null ? 'empty' : 'kept'));",
  "} catch (e) { document.documentElement.setAttribute('data-storage', 'blocked:' + e.name); }",
  "try { void parent.document; document.documentElement.setAttribute('data-parent', 'allowed'); }",
  "catch (e) { document.documentElement.setAttribute('data-parent', 'blocked'); }",
  "fetch('/api/pages').then(function () { document.documentElement.setAttribute('data-fetch', 'allowed'); }, function () { document.documentElement.setAttribute('data-fetch', 'blocked'); });",
  'window.__pwnedFrame = true;',
  '</script>',
  '<p id="listener">waiting-listener</p>',
  '</body></html>'
].join('\n')

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedHtmlPage(
  request: APIRequestContext,
  title: string,
  jsEnabled: boolean
): Promise<void> {
  const content = JSON.stringify({ version: 3, html: AUTHORED_HTML, jsEnabled })
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'html', content }
  })
  expect(res.status(), 'seed page should be created').toBe(201)
}

async function openSeeded(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
  await expect(page.locator(PREVIEW_FRAME)).toBeVisible()
}

async function previewFrame(page: Page): Promise<Frame> {
  const deadline = Date.now() + 15_000
  while (Date.now() < deadline) {
    const frames = page.frames()
    const frame =
      frames.find((f) => f.url().includes('/api/html-preview/')) ??
      frames.find((f) => f.url() === 'about:srcdoc')
    if (frame) return frame
    await page.waitForTimeout(100)
  }
  throw new Error('preview frame not found')
}

async function frameAttr(page: Page, name: string): Promise<string | null> {
  return (await previewFrame(page)).evaluate(
    (attr) => document.documentElement.getAttribute(attr),
    name
  )
}

test.describe('authored HTML preview execution (real Chromium)', () => {
  test('jsEnabled true: authored script and onclick execute only inside the frame', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Authored Enabled')
    await seedHtmlPage(request, title, true)
    await openSeeded(page, title)

    const frame = await previewFrame(page)
    await expect(frame.locator('#out')).toBeVisible()
    await expect.poll(() => frameAttr(page, 'data-script-ran'), { timeout: 15_000 }).toBe('yes')
    expect(await frameAttr(page, 'data-storage')).toBe('allowed:kept:kept:empty')
    expect(await frameAttr(page, 'data-parent')).toBe('blocked')
    await expect.poll(() => frameAttr(page, 'data-fetch'), { timeout: 15_000 }).toBe('blocked')

    await frame.locator('#btn').click()
    await expect(frame.locator('#out')).toHaveText('clicked')
    await expect(frame.locator('#listener')).toHaveText('listener-ran')

    // Nothing leaked into the host page.
    const leaked = await page.evaluate(
      () => (window as unknown as { __pwnedFrame?: unknown }).__pwnedFrame
    )
    expect(leaked).toBeUndefined()
  })

  test('in-memory storage stays inside the frame and resets on reload', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Authored Storage')
    await seedHtmlPage(request, title, true)
    await openSeeded(page, title)

    await expect
      .poll(() => frameAttr(page, 'data-storage'), { timeout: 15_000 })
      .toBe('allowed:kept:kept:empty')
    // The compatibility layer is frame-local: the host's real storage is untouched.
    const hostStored = await page.evaluate(() => window.localStorage.getItem('rt-probe'))
    expect(hostStored).toBeNull()

    await page.reload()
    await expect(page.getByTestId('html-editor-workspace')).toBeVisible({ timeout: 20_000 })
    // A fresh preview document starts with empty storage, proving nothing persisted.
    await expect
      .poll(() => frameAttr(page, 'data-storage'), { timeout: 20_000 })
      .toBe('allowed:kept:kept:empty')
  })

  test('jsEnabled false: authored script and onclick stay inert', async ({ page, request }) => {
    const title = uniqueTitle('Authored Inert')
    await seedHtmlPage(request, title, false)
    await openSeeded(page, title)

    const frame = await previewFrame(page)
    await expect(frame.locator('#btn')).toBeVisible()
    await frame.locator('#btn').click()
    await expect(frame.locator('#out')).toHaveText('waiting')
    await expect(frame.locator('#listener')).toHaveText('waiting-listener')
    expect(await frameAttr(page, 'data-script-ran')).toBeNull()
  })

  test('turning the JavaScript switch on starts execution', async ({ page, request }) => {
    const title = uniqueTitle('Authored Toggle')
    await seedHtmlPage(request, title, false)
    await openSeeded(page, title)

    let frame = await previewFrame(page)
    await expect(frame.locator('#btn')).toBeVisible()
    expect(await frameAttr(page, 'data-script-ran')).toBeNull()

    await page.getByTestId('js-enabled-toggle').locator('..').click()
    await expect
      .poll(
        async () => {
          try {
            frame = await previewFrame(page)
            return await frameAttr(page, 'data-script-ran')
          } catch {
            return null
          }
        },
        { timeout: 15_000 }
      )
      .toBe('yes')
    await frame.locator('#btn').click()
    await expect(frame.locator('#out')).toHaveText('clicked')
  })

  test('turning the JavaScript switch off returns to the inert preview', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Authored Toggle Off')
    await seedHtmlPage(request, title, true)
    await openSeeded(page, title)

    let frame = await previewFrame(page)
    await expect.poll(() => frameAttr(page, 'data-script-ran'), { timeout: 15_000 }).toBe('yes')

    await page.getByTestId('js-enabled-toggle').locator('..').click()
    await expect
      .poll(
        async () => {
          try {
            frame = await previewFrame(page)
            return await frameAttr(page, 'data-script-ran')
          } catch {
            return null
          }
        },
        { timeout: 15_000 }
      )
      .toBeNull()
    await expect(frame.locator('#out')).toHaveText('waiting')
    await frame.locator('#btn').click()
    await expect(frame.locator('#out')).toHaveText('waiting')
    await expect(frame.locator('#listener')).toHaveText('waiting-listener')

    // And back on again: a fresh authored session must load and execute.
    await page.getByTestId('js-enabled-toggle').locator('..').click()
    await expect
      .poll(
        async () => {
          try {
            frame = await previewFrame(page)
            return await frameAttr(page, 'data-script-ran')
          } catch {
            return null
          }
        },
        { timeout: 15_000 }
      )
      .toBe('yes')
    await frame.locator('#btn').click()
    await expect(frame.locator('#out')).toHaveText('clicked')
  })

  test('diagram blocks hydrate in authored preview while user script runs; no external network', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Diagram Hydrate Authored')
    const html = [
      '<!DOCTYPE html><html><head><title>diagram authored</title></head><body>',
      '<pre class="plantuml">@startuml\nAlice -> Bob: Hello\n@enduml</pre>',
      '<p id="out">waiting</p>',
      '<script>document.documentElement.setAttribute("data-script-ran", "yes");</script>',
      '</body></html>'
    ].join('\n')
    const content = JSON.stringify({ version: 3, html, jsEnabled: true })
    const res = await request.post('/api/pages', {
      data: { title, pageType: 'html', content }
    })
    expect(res.status(), 'seed page should be created').toBe(201)

    const external: string[] = []
    page.on('request', (req) => {
      const url = req.url()
      if (!url.startsWith('http://127.0.0.1') && !url.startsWith('http://localhost')) {
        external.push(url)
      }
    })

    await openSeeded(page, title)
    const frame = await previewFrame(page)
    const plantuml = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(plantuml.locator('svg')).toBeVisible({ timeout: 15_000 })
    await expect(plantuml).toContainText('Alice')
    await expect.poll(() => frameAttr(page, 'data-script-ran')).toBe('yes')
    expect(external).toEqual([])
  })
})
