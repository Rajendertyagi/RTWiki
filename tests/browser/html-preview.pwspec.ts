import { type APIRequestContext, expect, type Frame, type Page, test } from '@playwright/test'

/**
 * Real-Chromium security suite for sandboxed HTML previews.
 *
 * String/unit tests cannot prove CSP or sandbox enforcement, so every
 * security property below is exercised in a real browser against the real
 * built application. Probes run as authored document scripts (enabled mode)
 * or are stripped/ignored (inert mode), recording outcomes and
 * `securitypolicyviolation` events into the frame's own DOM — no
 * test-injected script bypasses page policies.
 */

const PREVIEW_FRAME = '[data-testid="preview-iframe"]'
const PREVIEW_ROOT = '[data-testid="html-preview"]'
const RUNTIME_ISSUE_TEXT = 'The preview reported a problem'

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

interface SeedOptions {
  html?: string
  css?: string
  javascript?: string
  /** Defaults to true: the security probes exercise the executing-JS path. */
  jsEnabled?: boolean
}

async function seedHtmlPage(
  request: APIRequestContext,
  title: string,
  options: SeedOptions = {}
): Promise<void> {
  // One complete document: css/javascript options become inline elements of
  // the single authored HTML document, exactly as a user would write them.
  const documentHtml = `${options.css ? `<style>${options.css}</style>` : ''}${
    options.html ?? '<p id="seed-body">seed body</p>'
  }${options.javascript ? `<script>${options.javascript}</script>` : ''}`
  const content = JSON.stringify({
    version: 3,
    html: documentHtml,
    jsEnabled: options.jsEnabled ?? true
  })
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'html', content }
  })
  expect(res.status(), 'seed page should be created').toBe(201)
}

async function readStoredContent(
  request: APIRequestContext,
  title: string
): Promise<string | undefined> {
  const res = await request.get('/api/pages')
  const list = (await res.json()) as { pages: Array<{ title: string; content: string }> }
  return list.pages.find((p) => p.title === title)?.content
}

/**
 * Message recorder installed on the application window BEFORE the preview
 * opens, so the bootstrap's very first message is never missed.
 */
type AppWindow = Window & {
  __msgs?: string[]
  __violations?: string[]
}

async function installMessageRecorder(page: Page): Promise<void> {
  await page.evaluate(() => {
    const messages: string[] = []
    ;(window as AppWindow).__msgs = messages
    window.addEventListener('message', (event) => {
      const data = event.data as { type?: unknown; operation?: unknown; channel?: unknown } | null
      if (data && typeof data === 'object') {
        messages.push(
          `${String(data.type)}|${String(data.operation ?? '')}|${String(data.channel ?? '')}`
        )
      }
    })
  })
}

async function readMessages(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as AppWindow).__msgs ?? [])
}

/** Navigates home, records messages, then opens the seeded page. */
async function openWithRecorder(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await installMessageRecorder(page)
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
  await expect(page.locator(PREVIEW_FRAME)).toBeVisible()
}

async function openPlain(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
  await expect(page.locator(PREVIEW_FRAME)).toBeVisible()
}

/** Waits until the preview's bootstrap posted its ready message. */
async function awaitPreviewReady(page: Page): Promise<void> {
  await expect(page.locator(PREVIEW_ROOT)).toHaveAttribute('data-preview-status', 'ready')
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

async function readViolations(page: Page): Promise<string[]> {
  return (await previewFrame(page)).evaluate(() => (window as AppWindow).__violations ?? [])
}

async function waitForViolation(
  page: Page,
  directivePrefix: string,
  description: string
): Promise<string> {
  let matched = ''
  await expect
    .poll(
      async () => {
        const violations = await readViolations(page)
        matched =
          violations.find((v) => v.startsWith(`${directivePrefix}|`)) ??
          violations.find((v) => v.startsWith(directivePrefix)) ??
          ''
        return matched
      },
      { timeout: 10_000, message: `expected a ${description} CSP violation` }
    )
    .not.toBe('')
  return matched
}

/**
 * Probe program executed by the nonce'd JavaScript pane. Every risky action
 * is wrapped so nothing escapes as an uncaught exception; outcomes land in
 * frame-DOM attributes and the violations array.
 */
const PROBE_JS = [
  'window.__violations = [];',
  "document.addEventListener('securitypolicyviolation', function (e) {",
  "  window.__violations.push((e.violatedDirective || '?') + '|' + (e.blockedURL || ''));",
  '});',
  'function mark(key, value) { document.documentElement.setAttribute("data-" + key, value); }',
  'mark("js", "ran");',
  'try {',
  '  eval("window.__evaled = true");',
  '  mark("eval", window.__evaled ? "ran" : "blocked");',
  '} catch (e) { mark("eval", "blocked:" + e.name); }',
  'var extScript = document.createElement("script");',
  'extScript.src = "https://external-probe.invalid/x.js";',
  'document.head.appendChild(extScript);',
  'var extHttp = document.createElement("script");',
  'extHttp.src = "http://external-probe.invalid/x.js";',
  'document.head.appendChild(extHttp);',
  'fetch("https://external-probe.invalid/data").then(',
  '  function () { mark("fetchHttps", "resolved"); },',
  '  function () { mark("fetchHttps", "rejected"); }',
  ');',
  'fetch("http://external-probe.invalid/data").then(',
  '  function () { mark("fetchHttp", "resolved"); },',
  '  function () { mark("fetchHttp", "rejected"); }',
  ');',
  'try {',
  '  var ws = new WebSocket("wss://external-probe.invalid/ws");',
  '  ws.onopen = function () { mark("ws", "allowed"); };',
  '  ws.onerror = function () { mark("ws", "blocked"); };',
  '  ws.onclose = function () { if (!document.documentElement.hasAttribute("data-ws")) mark("ws", "blocked"); };',
  '} catch (e) { mark("ws", "blocked:" + e.name); }',
  'var nested = document.createElement("iframe");',
  'nested.src = "https://external-probe.invalid/frame";',
  'document.body.appendChild(nested);',
  'var unnonced = document.createElement("script");',
  'unnonced.textContent = \'mark("unnonced", "ran")\';',
  'document.body.appendChild(unnonced);',
  'setTimeout(function () {',
  '  if (!document.documentElement.hasAttribute("data-unnonced")) mark("unnonced", "blocked");',
  '}, 300);'
].join('\n')

test.describe('HTML preview security (real Chromium)', () => {
  let pageErrors: Error[] = []

  test.beforeEach(({ page }) => {
    pageErrors = []
    page.on('pageerror', (err) => pageErrors.push(err))
  })

  test.afterEach(() => {
    // The main application must never throw; sandbox-internal failures are
    // contained by design and surface through the reporter instead.
    expect(pageErrors, 'no uncaught exceptions in the application').toEqual([])
  })

  // --- Nonce infrastructure ---

  test('parent CSP header and served HTML carry the same per-response nonce', async ({
    request
  }) => {
    const res = await request.get('/')
    expect(res.status()).toBe(200)
    const csp = res.headers()['content-security-policy'] ?? ''
    const headerNonce = /script-src[^;]*'nonce-([A-Za-z0-9+/=]+)'/.exec(csp)?.[1] ?? null
    expect(headerNonce).not.toBeNull()

    const html = await res.text()
    const metaNonce =
      /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(html)?.[1] ?? null
    expect(metaNonce).toBe(headerNonce)
  })

  test('separate HTML responses receive different nonces', async ({ request }) => {
    const first = await request.get('/')
    const second = await request.get('/')
    const nonceA = /'nonce-([A-Za-z0-9+/=]+)'/.exec(
      first.headers()['content-security-policy'] ?? ''
    )?.[1]
    const nonceB = /'nonce-([A-Za-z0-9+/=]+)'/.exec(
      second.headers()['content-security-policy'] ?? ''
    )?.[1]
    expect(nonceA).toBeTruthy()
    expect(nonceB).toBeTruthy()
    expect(nonceA).not.toBe(nonceB)
  })

  test('SPA fallback responses also pair header and meta nonce', async ({ request }) => {
    const res = await request.get('/pages/some/route')
    expect(res.status()).toBe(200)
    const csp = res.headers()['content-security-policy'] ?? ''
    const headerNonce = /'nonce-([A-Za-z0-9+/=]+)'/.exec(csp)?.[1] ?? null
    const html = await res.text()
    const metaNonce =
      /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(html)?.[1] ?? null
    expect(metaNonce).toBe(headerNonce)
  })

  test('application CSP never introduces unsafe-inline scripts, unsafe-eval or blob:', async ({
    request
  }) => {
    const res = await request.get('/')
    const csp = res.headers()['content-security-policy'] ?? ''
    expect(csp).toContain("default-src 'self'")
    expect(csp).toMatch(/script-src[^;]*'nonce-/)
    expect(csp).not.toMatch(/script-src[^;]*'unsafe-inline'/)
    expect(csp).not.toContain("'unsafe-eval'")
    // `blob:` is allowed only in img-src (office-engine embedded images,
    // ADR-038 decision 2); script/worker blob: stays forbidden.
    expect(csp).not.toMatch(/script-src[^;]*blob:/)
    expect(csp).not.toMatch(/worker-src[^;]*blob:/)
    expect(csp).toContain("frame-ancestors 'none'")
  })

  // --- Execution and normalization ---

  test('authored document script executes inside the sandbox', async ({ page, request }) => {
    const title = uniqueTitle('JS Exec')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-js="ran"]')).toBeAttached()
  })

  test('HTML-pane scripts are stripped from the preview and never execute', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Html Script')
    const smuggledScript = '<script>window.__htmlPaneRan = true;</script>'
    await seedHtmlPage(request, title, {
      html: `<p>before</p>${smuggledScript}<p id="after-marker">after</p>`,
      jsEnabled: false
    })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('#after-marker')).toBeVisible()
    // Normalization removes every user script; the only script element left
    // in the frame is the nonce'd bootstrap. A surviving smuggled script
    // would carry no nonce attribute.
    await expect(frame.locator('script:not([nonce])')).toHaveCount(0)

    // Stored source remains exactly what was authored.
    const stored = await readStoredContent(request, title)
    expect(stored).toContain(smuggledScript)
  })

  test('inline event handlers never execute', async ({ page, request }) => {
    const title = uniqueTitle('Inline Handler')
    await seedHtmlPage(request, title, {
      html: `<button onclick="document.documentElement.setAttribute('data-handler','ran')">go</button>`,
      javascript: PROBE_JS,
      jsEnabled: false
    })
    await openPlain(page, title)
    await awaitPreviewReady(page)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await frame.locator('button').click()
    await expect(frame.locator('html[data-handler="ran"]')).toHaveCount(0)
  })

  // --- Platform enforcement probes ---

  test('eval is blocked despite being attempted from the executing authored script', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Eval Blocked')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-eval^="blocked"]')).toBeAttached()
  })

  test('dynamically injected inline script executes in authored mode (authorized inline)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Dynamic Inline')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-unnonced="ran"]')).toBeAttached({ timeout: 10_000 })
  })

  test('HTTPS external script and fetch are permitted by the preview policy', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Https Allowed')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    // Give both attempts time to run and any violation to be recorded.
    await page.waitForTimeout(2000)
    const violations = await readViolations(page)
    expect(
      violations.some((v) => v.includes('https://external-probe.invalid/x.js')),
      'HTTPS script must not be CSP-blocked'
    ).toBe(false)
    expect(
      violations.some(
        (v) => v.startsWith('connect-src') && v.includes('https://external-probe.invalid/data')
      ),
      'HTTPS fetch must not be CSP-blocked'
    ).toBe(false)
  })

  test('HTTP external script is blocked by the preview policy', async ({ page, request }) => {
    const title = uniqueTitle('External Script')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    await waitForViolation(page, 'script-src', 'HTTP external script')
  })

  test('HTTP fetch is blocked by the preview policy', async ({ page, request }) => {
    const title = uniqueTitle('Fetch Blocked')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-fetchHttp="rejected"]')).toBeAttached()
    await waitForViolation(page, 'connect-src', 'HTTP fetch')
  })

  test('WebSocket connections are blocked', async ({ page, request }) => {
    const title = uniqueTitle('Ws Blocked')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-ws^="blocked"]')).toBeAttached()
    await waitForViolation(page, 'connect-src', 'websocket')
  })

  test('nested frames are blocked', async ({ page, request }) => {
    const title = uniqueTitle('Nested Frame')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    await waitForViolation(page, 'frame-src', 'nested frame')
  })

  // --- Navigation and messaging ---

  test('form submission is blocked by the sandbox', async ({ page, request }) => {
    const title = uniqueTitle('Form Block')
    await seedHtmlPage(request, title, {
      html: '<form action="https://external-probe.invalid/submit"><input name="q"><button type="submit">send</button></form>'
    })
    await openPlain(page, title)
    const urlBefore = page.url()

    const frame = page.frameLocator(PREVIEW_FRAME)
    await frame.locator('button[type="submit"]').click()

    // The sandboxed-forms flag blocks submission before any navigation can
    // start: the frame keeps its content and the application URL is
    // untouched. (The submit event never fires in this mode, so there is no
    // channel message to observe — blocking itself is the proven property.)
    await expect(frame.locator('form')).toBeVisible()
    expect(page.url()).toBe(urlBefore)
  })

  test('anchor navigation is blocked and top-level navigation never occurs', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Anchor Block')
    await seedHtmlPage(request, title, {
      html: '<a href="https://external-probe.invalid/page" target="_top">leave</a><p id="stay-marker">stay here</p>'
    })
    await openWithRecorder(page, title)
    await awaitPreviewReady(page)

    const urlBefore = page.url()
    const frame = page.frameLocator(PREVIEW_FRAME)
    await frame.locator('a').click()

    await expect(frame.locator('#stay-marker')).toBeVisible()
    expect(page.url()).toBe(urlBefore)
    const msgs = await readMessages(page)
    expect(msgs.some((m) => m.startsWith('rtwiki-preview-error|anchor-navigation|'))).toBe(true)
  })

  test('sandbox attribute is exactly allow-scripts with srcdoc delivery (inert)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Sandbox Attr')
    await seedHtmlPage(request, title, { jsEnabled: false })
    await openPlain(page, title)

    const iframe = page.locator(PREVIEW_FRAME)
    await expect(iframe).toHaveAttribute('sandbox', 'allow-scripts')
    const srcdoc = await iframe.getAttribute('srcdoc')
    expect(srcdoc).toBeTruthy()
    expect(srcdoc).toContain('Content-Security-Policy')
  })

  test('valid current-channel message accepted; wrong channel and spoofed source rejected', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Channel Checks')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openWithRecorder(page, title)
    await awaitPreviewReady(page) // valid current-channel acceptance

    const msgs = await readMessages(page)
    const readyEntry = msgs.find((m) => m.startsWith('rtwiki-preview-ready|'))
    if (!readyEntry) {
      throw new Error('preview ready message should have been recorded')
    }
    const channel = readyEntry.split('|')[2]

    // Posted from INSIDE the frame (correct source) but with a wrong
    // channel: rejected.
    await (await previewFrame(page)).evaluate(() => {
      parent.postMessage(
        { type: 'rtwiki-preview-error', channel: 'f'.repeat(32), operation: 'wrong-channel' },
        '*'
      )
    })

    // Spoofed SOURCE: correct channel but dispatched from the parent window.
    await page.evaluate((ch) => {
      window.postMessage(
        { type: 'rtwiki-preview-error', channel: ch, operation: 'source-spoof' },
        window.location.origin
      )
    }, channel)

    // Both probes are delivered asynchronously via postMessage. Wait until the
    // recorder has actually seen them before asserting the app ignored them;
    // a fixed sleep could pass before either message was dispatched.
    await expect
      .poll(
        async () => {
          const seen = await readMessages(page)
          return (
            seen.some((m) => m.includes('|wrong-channel|')) &&
            seen.some((m) => m.includes('|source-spoof|'))
          )
        },
        { timeout: 10_000, message: 'both rejection probes must reach the application window' }
      )
      .toBe(true)
    await expect(page.locator(PREVIEW_ROOT)).toHaveAttribute('data-preview-status', 'ready')
    await expect(page.getByText(RUNTIME_ISSUE_TEXT)).toHaveCount(0)
  })

  test('runtime errors surface as sanitized status without leaking content', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Runtime Error')
    await seedHtmlPage(request, title, {
      // Synthetic ErrorEvent exercises the real reporting path without an
      // uncaught exception leaking into the application-level pageerror log.
      javascript:
        'window.dispatchEvent(new ErrorEvent("error", { error: new TypeError("probe") }));'
    })
    await openWithRecorder(page, title)

    await expect(page.locator(PREVIEW_ROOT)).toHaveAttribute('data-preview-status', 'runtime-issue')
    await expect(page.getByText(RUNTIME_ISSUE_TEXT)).toBeVisible()

    const msgs = await readMessages(page)
    const errorEntry = msgs.find((m) => m.includes('|runtime|'))
    expect(errorEntry).toBeTruthy()
    // Sanitized: error name only, plus the channel id — never page content.
    expect(errorEntry).toMatch(/\|runtime\|[0-9a-f]{32}$/)
  })

  test('missing nonce fails closed with recovery UI and a sanitized log entry', async ({
    page,
    request
  }) => {
    const clientErrorPayloads: string[] = []
    page.on('request', (req) => {
      if (req.url().includes('/api/client-errors')) {
        clientErrorPayloads.push(req.postData() ?? '')
      }
    })

    const title = uniqueTitle('No Nonce')
    await seedHtmlPage(request, title, { jsEnabled: false })

    // Strip the nonce meta from the served document: the app must fail
    // closed instead of building a preview that could not execute.
    await page.route('/', async (route) => {
      const response = await route.fetch()
      const body = await response.text()
      const stripped = body.replace(/<meta name="rtwiki-preview-nonce"[^>]*>/, '')
      await route.fulfill({ response, body: stripped })
    })

    await page.goto('/')
    await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()

    // Recovery UI appears; the rest of RTWiki stays intact.
    await expect(page.getByText('Preview unavailable')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Retry' })).toBeVisible()
    await expect(page.locator(PREVIEW_FRAME)).toHaveCount(0)

    // A sanitized report reached the diagnostics endpoint.
    await expect
      .poll(() => clientErrorPayloads.some((p) => p.includes('html_preview_error')), {
        timeout: 10_000
      })
      .toBe(true)
    const report = clientErrorPayloads.find((p) => p.includes('html_preview_error')) ?? ''
    const parsed = JSON.parse(report) as Record<string, unknown>
    expect(parsed.errorMessage).toBe('Building the sandboxed HTML preview failed.')
    // Never the page title or content.
    expect(report).not.toContain(title)
    expect(report).not.toContain('seed body')
  })

  test('diagram blocks hydrate in inert preview; unknown fences untouched', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Diagram Hydrate Inert')
    await seedHtmlPage(request, title, {
      jsEnabled: false,
      html: [
        '<pre class="plantuml">@startuml\nAlice -> Bob: Hello\n@enduml</pre>',
        '<pre><code class="language-dot">digraph G { Alpha -> Beta }</code></pre>',
        '<pre class="mermaid">flowchart TD\n A[Start] --> B[End]</pre>',
        '<pre><code class="language-js">const x = 1</code></pre>'
      ].join('\n')
    })
    await openPlain(page, title)
    const frame = await previewFrame(page)

    const plantuml = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(plantuml.locator('svg')).toBeVisible({ timeout: 15_000 })
    await expect(plantuml).toContainText('Alice')

    const graphviz = frame.locator('[data-rt-diagram-language="graphviz"]')
    await expect(graphviz.locator('svg')).toBeVisible({ timeout: 15_000 })
    await expect(graphviz).toContainText('Alpha')

    // Mermaid is not bundled into the frame runtime: untouched code block.
    await expect(frame.locator('pre.mermaid')).toContainText('flowchart TD')
    await expect(frame.locator('pre.mermaid svg')).toHaveCount(0)
    // Unknown fence untouched.
    await expect(frame.locator('pre > code.language-js')).toContainText('const x = 1')
    // No script markup from diagram rendering.
    await expect(frame.locator('[data-rt-diagram-language] script')).toHaveCount(0)
  })

  test('hostile DOT label leaves no script markup in inert preview', async ({ page, request }) => {
    const title = uniqueTitle('Diagram Hostile Inert')
    await seedHtmlPage(request, title, {
      jsEnabled: false,
      html: '<pre><code class="language-dot">digraph G { A [label="&lt;script&gt;alert(1)&lt;/script&gt;"] }</code></pre>'
    })
    await openPlain(page, title)
    const frame = await previewFrame(page)
    const wrapper = frame.locator('[data-rt-diagram-language="graphviz"]')
    await expect(wrapper).toBeVisible({ timeout: 15_000 })
    await expect(wrapper.locator('script')).toHaveCount(0)
  })
})
