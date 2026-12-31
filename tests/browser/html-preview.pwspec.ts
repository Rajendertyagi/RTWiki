import { type APIRequestContext, expect, type Frame, type Page, test } from '@playwright/test'
import { resolveThemeSurfaces } from '../../src/web/theme/tokens.js'
import defaultThemeJson from '../../src/web/themes/default.json'
import warmStoneThemeJson from '../../src/web/themes/warm-stone.json'
import { createPageViaDialog, openViaFinder } from './audit-helpers.js'

/** `#rrggbb` -> the `rgb(r, g, b)` form getComputedStyle returns. */
function hexToRgbCss(hex: string): string {
  const value = hex.replace('#', '')
  return `rgb(${Number.parseInt(value.slice(0, 2), 16)}, ${Number.parseInt(value.slice(2, 4), 16)}, ${Number.parseInt(value.slice(4, 6), 16)})`
}

/**
 * Real-Chromium security suite for HTML previews (ADR-048 trust boundary).
 *
 * String/unit tests cannot prove CSP or sandbox enforcement, so every
 * security property below is exercised in a real browser against the real
 * built application. Two modes are pinned:
 *
 * - Authored-unsandboxed (in-app authored pages, `jsEnabled: true`): no
 *   `sandbox` attribute, no CSP meta — authored scripts execute with
 *   app-origin privileges BY DESIGN (own-code trust).
 * - Inert (authored pages with `jsEnabled: false`, and File Note `.html`
 *   previews): sandboxed opaque-origin frame, scripts/handlers stripped,
 *   nonce-only CSP meta — outside code never executes.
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
  const res = await request.get(`/api/pages?q=${encodeURIComponent(title)}&limit=100`)
  const list = (await res.json()) as { pages: Array<{ id: string; title: string }> }
  const match = list.pages.find((p) => p.title === title)
  if (!match) return undefined
  const detail = await request.get(`/api/pages/${match.id}`)
  if (!detail.ok()) return undefined
  return ((await detail.json()) as { page?: { content?: string } }).page?.content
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
    const frame = frames.find((f) => f.url() === 'about:srcdoc')
    if (frame) return frame
    await page.waitForTimeout(100)
  }
  throw new Error('preview frame not found')
}

async function readViolations(page: Page): Promise<string[]> {
  return (await previewFrame(page)).evaluate(() => (window as AppWindow).__violations ?? [])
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

  test('main app sends no CSP header; served HTML carries the per-response meta nonce', async ({
    request
  }) => {
    const res = await request.get('/')
    expect(res.status()).toBe(200)
    // ADR-046: no main-app Content-Security-Policy header. The per-request
    // nonce still arrives via the meta tag, because the sandboxed preview
    // frames carry their own nonce-only CSP meta and their scripts must
    // carry this request's nonce (pairing with frame scripts is exercised
    // by the frame tests below).
    expect(res.headers()['content-security-policy']).toBeUndefined()

    const html = await res.text()
    const metaNonce =
      /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(html)?.[1] ?? null
    expect(metaNonce).not.toBeNull()
  })

  test('separate HTML responses receive different meta nonces', async ({ request }) => {
    const first = await request.get('/')
    const second = await request.get('/')
    expect(first.headers()['content-security-policy']).toBeUndefined()
    expect(second.headers()['content-security-policy']).toBeUndefined()
    const nonceA =
      /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(
        await first.text()
      )?.[1] ?? null
    const nonceB =
      /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(
        await second.text()
      )?.[1] ?? null
    expect(nonceA).not.toBeNull()
    expect(nonceB).not.toBeNull()
    expect(nonceA).not.toBe(nonceB)
  })

  test('SPA fallback responses carry a meta nonce and no CSP header', async ({ request }) => {
    const res = await request.get('/pages/some/route')
    expect(res.status()).toBe(200)
    expect(res.headers()['content-security-policy']).toBeUndefined()
    const html = await res.text()
    const metaNonce =
      /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(html)?.[1] ?? null
    expect(metaNonce).not.toBeNull()
  })

  test('main app sends no Content-Security-Policy header (ADR-046)', async ({ request }) => {
    const res = await request.get('/')
    expect(res.status()).toBe(200)
    expect(res.headers()['content-security-policy']).toBeUndefined()
  })

  // --- Execution and normalization ---

  test('authored document script executes unsandboxed (own-code trust)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('JS Exec')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    // ADR-048: the authored iframe carries no sandbox attribute and its
    // srcdoc carries no CSP meta.
    const iframe = page.locator(PREVIEW_FRAME)
    expect(await iframe.getAttribute('sandbox')).toBeNull()
    const srcdoc = await iframe.getAttribute('srcdoc')
    expect(srcdoc).toBeTruthy()
    expect(srcdoc).not.toContain('Content-Security-Policy')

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

  // --- Own-code trust probes (authored mode has no frame CSP by design) ---

  test('eval executes in authored mode (no frame CSP by design)', async ({ page, request }) => {
    const title = uniqueTitle('Eval Runs')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-eval="ran"]')).toBeAttached()
  })

  test('dynamically injected inline script executes in authored mode', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Dynamic Inline')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-unnonced="ran"]')).toBeAttached({ timeout: 10_000 })
  })

  test('no CSP violations are recorded in authored mode', async ({ page, request }) => {
    const title = uniqueTitle('No Frame CSP')
    await seedHtmlPage(request, title, { javascript: PROBE_JS })
    await openPlain(page, title)

    // Give every probe (external script/fetch/WebSocket/nested frame) time
    // to run. With no CSP meta and no sandbox, nothing is policy-blocked:
    // failures are plain network errors, never securitypolicyviolations.
    await page.waitForTimeout(2000)
    const violations = await readViolations(page)
    expect(violations).toEqual([])
  })

  // --- Navigation and messaging ---

  test('form submission is blocked by the sandbox (inert)', async ({ page, request }) => {
    const title = uniqueTitle('Form Block')
    await seedHtmlPage(request, title, {
      html: '<form action="https://external-probe.invalid/submit"><input name="q"><button type="submit">send</button></form>',
      jsEnabled: false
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

  test('anchor navigation is blocked in inert mode and top-level navigation never occurs', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Anchor Block')
    await seedHtmlPage(request, title, {
      html: '<a href="https://external-probe.invalid/page" target="_top">leave</a><p id="stay-marker">stay here</p>',
      jsEnabled: false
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

  test('valid current-channel message accepted; wrong channel and spoofed source rejected (inert)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Channel Checks')
    // Inert mode: the bootstrap posts the ready message on the channel.
    await seedHtmlPage(request, title, { jsEnabled: false })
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

  test('runtime errors surface as sanitized status without leaking content (inert)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Runtime Error')
    await seedHtmlPage(request, title, { jsEnabled: false })
    await openWithRecorder(page, title)
    await awaitPreviewReady(page)

    // Synthetic ErrorEvent inside the inert frame exercises the real
    // reporting path without an uncaught exception leaking into the
    // application-level pageerror log.
    await (await previewFrame(page)).evaluate(() => {
      window.dispatchEvent(new ErrorEvent('error', { error: new TypeError('probe') }))
    })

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

  test('diagram block injected after load hydrates in inert preview (observer)', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Diagram Late Inject Inert')
    await seedHtmlPage(request, title, {
      jsEnabled: false,
      html: '<p id="late-host">host</p>'
    })
    await openPlain(page, title)
    const frame = await previewFrame(page)
    await expect(frame.locator('#late-host')).toBeVisible()

    // A script running in the frame after load injects a diagram block; the
    // frame runtime's MutationObserver must hydrate it like an initial one.
    await frame.evaluate(() => {
      const pre = document.createElement('pre')
      pre.className = 'plantuml'
      pre.textContent = '@startuml\nAlice -> Bob: Late\n@enduml'
      document.body.appendChild(pre)
    })

    const plantuml = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(plantuml.locator('svg')).toBeVisible({ timeout: 15_000 })
    await expect(plantuml).toContainText('Alice')
    await expect(frame.locator('pre.plantuml')).toHaveCount(0)
  })

  test('File Note .html preview stays sandboxed and inert (outside code)', async ({ page }) => {
    const title = uniqueTitle('File Note Html Inert')
    await createPageViaDialog(page, title, 'file')
    await openViaFinder(page, title)
    await expect(page.getByTestId('file-note-workspace')).toBeVisible({ timeout: 20_000 })
    await page.getByTestId('file-note-file-input').setInputFiles({
      name: 'probe.html',
      mimeType: 'text/html',
      buffer: Buffer.from(
        '<!DOCTYPE html><html><body><p id="fn-marker">file body</p>' +
          '<script>document.documentElement.setAttribute("data-fn-ran", "yes")</script>' +
          '</body></html>'
      )
    })
    await expect(page.getByTestId('file-note-html')).toBeVisible({ timeout: 20_000 })

    // Outside code keeps the exact inert posture: sandbox attribute present,
    // authored script stripped by normalization and never executed.
    const iframe = page.locator('[data-testid="file-note-html"] iframe')
    await expect(iframe).toHaveAttribute('sandbox', 'allow-scripts')
    const frame = await previewFrame(page)
    await expect(frame.locator('#fn-marker')).toBeVisible()
    await expect(frame.locator('html[data-fn-ran="yes"]')).toHaveCount(0)
    await expect(frame.locator('script:not([nonce])')).toHaveCount(0)
  })

  // Bug 3: a same-scheme theme switch (Studio Blue Dark -> Warm Stone Dark)
  // must re-render the open preview. This test locks that behavior (guards
  // a future refactor); it is NOT a proven regression test for the
  // useMantineTheme() subscription in PreviewFrame — with that subscription
  // temporarily reverted, this test still passed, because MantineProvider
  // passes a fresh context value (and cssVariablesResolver identity changes
  // on theme switch), which may already re-render PreviewFrame. The
  // subscription is kept as belt-and-braces, matching the rich-editor
  // pattern.
  test('same-scheme theme switch updates open preview canvas (Bug 3)', async ({
    page,
    request
  }) => {
    const setAppearance = async (themeId: string, colorScheme: string) => {
      const res = await request.put('/api/settings/appearance', {
        data: { themeId, colorScheme }
      })
      expect(res.status(), `PUT appearance ${themeId}/${colorScheme}`).toBe(200)
    }
    const dispatchThemeChange = async (themeId: string) => {
      await page.evaluate((id) => {
        window.dispatchEvent(new CustomEvent('rtwiki:theme-change', { detail: id }))
      }, themeId)
    }
    const readFrameBackground = async (): Promise<string> => {
      try {
        const frame = await previewFrame(page)
        return await frame.evaluate(() => getComputedStyle(document.body).backgroundColor)
      } catch {
        // Frame is navigating (srcdoc rebuild on theme change); poll retries.
        return ''
      }
    }

    try {
      await setAppearance('default', 'dark')
      const title = uniqueTitle('Theme Switch Canvas')
      await seedHtmlPage(request, title, { jsEnabled: false })
      await openPlain(page, title)
      await awaitPreviewReady(page)

      // default/dark canvas resolves from the shipped theme tuple.
      const defaultCanvas = resolveThemeSurfaces(defaultThemeJson).dark.canvas
      await expect
        .poll(readFrameBackground, { timeout: 10_000, message: 'initial dark canvas' })
        .toBe(hexToRgbCss(defaultCanvas))

      // Same scheme (dark), different theme — the exact Bug 3 scenario.
      // Persist like Settings does, then fire the live theme-change event
      // (requestThemeChange) without reloading the page.
      await setAppearance('warm-stone', 'dark')
      await dispatchThemeChange('warm-stone')

      // warm-stone/dark canvas resolves from the shipped theme tuple.
      const warmCanvas = resolveThemeSurfaces(warmStoneThemeJson).dark.canvas
      await expect
        .poll(readFrameBackground, { timeout: 10_000, message: 'warm-stone dark canvas' })
        .toBe(hexToRgbCss(warmCanvas))
      const srcdoc = await page.locator(PREVIEW_FRAME).getAttribute('srcdoc')
      expect(srcdoc).toContain(warmCanvas)
    } finally {
      await setAppearance('default', 'light').catch(() => undefined)
      await dispatchThemeChange('default').catch(() => undefined)
    }
  })
})
