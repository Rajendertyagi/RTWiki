import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'

/**
 * HTML-page workspace coverage under the single-document model (ADR-032):
 * - Opening an HTML page shows the CodeMirror editor AND the rendered
 *   sandboxed preview together, with the JavaScript gate in the toolbar.
 * - All persistence writes canonical v3 JSON through the shared autosave
 *   controller; all rendering flows through the secure preview builders.
 */

const WORKSPACE = '[data-testid="html-editor-workspace"]'
const PREVIEW_FRAME = '[data-testid="preview-iframe"]'
const JS_TOGGLE = '[data-testid="js-enabled-toggle"]'

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

interface SeedOptions {
  content: string
}

async function seedHtmlPage(
  request: APIRequestContext,
  title: string,
  options: SeedOptions
): Promise<void> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'html', content: options.content }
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

/** Opens the page into the single-document workspace (preview-only by default). */
async function openPreview(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
  await expect(page.locator(WORKSPACE)).toBeVisible()
  await expect(page.locator(PREVIEW_FRAME)).toBeVisible()
}

/** Reveals the editor beside the preview via the Edit toggle. */
async function openSource(page: Page, title: string): Promise<void> {
  await openPreview(page, title)
  await page.getByTestId('html-view-toggle').click()
  await expect(page.locator('[data-testid="code-editor-html"]')).toBeVisible()
}

/** Types text into the single CodeMirror pane of the source view. */
async function typeIntoEditor(page: Page, text: string): Promise<void> {
  await page.locator('[data-testid^="code-editor-"] .cm-content').click()
  await page.keyboard.type(text)
}

async function expectSaved(page: Page): Promise<void> {
  // The header also relabels its Save button to "Saved" once clean, so the
  // assertion must target the status region specifically. That region is the
  // element carrying role="status" / aria-live="polite"; the "Saved" text sits
  // in a Text component inside it, which does not itself carry aria-live.
  await expect(
    page.locator('[data-testid="workspace-status-bar"]').filter({ hasText: 'Saved' })
  ).toBeVisible({ timeout: 10_000 })
}

/**
 * Waits for the next page-content PATCH and returns request/response truth.
 * UI status text alone cannot distinguish a real save from a stale label —
 * this is the authoritative persistence signal.
 */
function nextSave(page: Page): {
  done: Promise<{ ok: boolean; status: number; payload: string }>
} {
  let resolve: (v: { ok: boolean; status: number; payload: string }) => void
  const done = new Promise<{ ok: boolean; status: number; payload: string }>((res) => {
    resolve = res
  })
  void page
    .waitForEvent('request', {
      predicate: (req) => req.method() === 'PATCH' && req.url().includes('/api/pages/'),
      timeout: 15_000
    })
    .then((req) => {
      // The wire format is the API envelope { content: "<canonical JSON>" };
      // unwrap it so assertions match the document actually being saved.
      let payload = req.postData() ?? ''
      try {
        const envelope = JSON.parse(payload) as { content?: string }
        if (typeof envelope.content === 'string') {
          payload = envelope.content
        }
      } catch {
        // Non-envelope bodies fail the payload assertions below.
      }
      void req.response().then((resp) => {
        if (!resp) {
          resolve({ ok: false, status: 0, payload })
          return
        }
        resolve({ ok: resp.ok(), status: resp.status(), payload })
      })
    })
  return { done }
}

test.describe('HTML editor workspace (real Chromium)', () => {
  test.beforeAll(async ({ request }) => {
    await purgeUntitledPages(request)
  })
  let pageErrors: Error[] = []

  test.beforeEach(async ({ page }) => {
    pageErrors = []
    page.on('pageerror', (err) => pageErrors.push(err))
    // This suite exercises per-navigation dashboard semantics. Workspace
    // restoration (tested in stability-regressions) would otherwise auto-
    // reopen the previous page on goto/reload, so every fresh load starts
    // with an empty session.
    await page.addInitScript(() => {
      try {
        window.sessionStorage.clear()
      } catch {
        // Storage may be unavailable; nothing to reset.
      }
    })
  })

  test.afterEach(() => {
    expect(pageErrors, 'no uncaught exceptions in the application').toEqual([])
  })

  test('opens preview-only with the JS gate in the toolbar; Edit reveals the editor', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Editor Open')
    await seedHtmlPage(request, title, {
      content: JSON.stringify({
        version: 3,
        html: '<p id="open-marker">hello</p>',
        jsEnabled: false
      })
    })
    await openPreview(page, title)

    // Rendered page first: preview and gate visible, editor hidden.
    await expect(page.locator(PREVIEW_FRAME)).toBeVisible()
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeHidden()
    await expect(page.locator(JS_TOGGLE)).toBeVisible()

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('#open-marker')).toBeVisible()

    await page.getByTestId('html-view-toggle').click()
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeVisible()
  })

  test('empty HTML page opens preview-only with a blank preview frame', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Empty Page')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openPreview(page, title)

    await expect(page.locator('[data-testid="code-editor-html"]')).toBeHidden()
    await expect(page.locator(PREVIEW_FRAME)).toBeVisible()
  })

  test('editing HTML updates the rendered preview live', async ({ page, request }) => {
    const title = uniqueTitle('Live Preview')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    const save = nextSave(page)
    await typeIntoEditor(page, '<p id="typed-marker">typed body</p>')
    const result = await save.done
    expect(result.ok, `PATCH failed: ${result.status}`).toBe(true)

    // The preview is already on screen beside the editor: the typed body appears.
    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('#typed-marker')).toHaveText('typed body')
  })

  test('the status bar admits a pending edit instead of claiming Saved', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Pending Indicator')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    const statusBar = page.locator('[data-testid="workspace-status-bar"]')
    await expect(statusBar).toBeVisible()
    await expect(statusBar).toContainText('Saved')

    await typeIntoEditor(page, '.pending-probe { color: red; }')
    // Autosave is debounced, so an edit is pending for a window. During that
    // window the status bar must not claim the work is already saved.
    await expect(statusBar).not.toContainText('Saved')
    await expect(statusBar).toContainText('Unsaved')

    // ...and it settles on Saved once the save completes.
    await expectSaved(page)
  })

  test('autosave reaches Saved and a reload shows the persisted edit', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Autosave Reload')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    const save = nextSave(page)
    await typeIntoEditor(page, '<p id="persist-marker">reload me</p>')
    const result = await save.done
    expect(result.ok, `PATCH failed: ${result.status}`).toBe(true)
    expect(result.payload).toContain('reload me')
    await expectSaved(page)

    await page.reload()
    await openSource(page, title)
    await expect(page.locator('[data-testid="code-editor-html"] .cm-content')).toContainText(
      'reload me'
    )
  })

  test('Mod-S performs a manual save without opening the browser dialog', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Manual Save')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    const save = nextSave(page)
    await typeIntoEditor(page, '<p id="manual-marker">manual</p>')
    await page.keyboard.press('Control+s')
    const result = await save.done
    expect(result.ok, `PATCH failed: ${result.status}`).toBe(true)
    expect(result.payload).toContain('manual-marker')

    const stored = await readStoredContent(request, title)
    expect(stored).toContain('manual-marker')
  })

  test('failed saves surface Retry and recover', async ({ page, request }) => {
    const title = uniqueTitle('Failed Save')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    let failNextPatch = true
    await page.route('**/api/pages/*', async (route) => {
      if (route.request().method() === 'PATCH' && failNextPatch) {
        failNextPatch = false
        await route.fulfill({ status: 500, body: '{"error":"boom"}' })
        return
      }
      await route.continue()
    })

    await typeIntoEditor(page, '<p id="retry-marker">retry me</p>')
    await expect(page.getByText('Save failed')).toBeVisible({ timeout: 10_000 })
    // The editor's own Retry control drains the pending content save. It lives
    // in the status bar, which is where every workspace surfaces save recovery;
    // there is no separate retry button inside the source view.
    const save = nextSave(page)
    await page.getByTestId('status-retry').click()
    const result = await save.done
    expect(result.ok, `PATCH failed after retry: ${result.status}`).toBe(true)
    expect(result.payload).toContain('retry-marker')
    await expectSaved(page)

    const stored = await readStoredContent(request, title)
    expect(stored).toContain('retry-marker')
  })

  test('switching pages flushes pending edits without loss', async ({ page, request }) => {
    const title = uniqueTitle('Switch Flush')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    await typeIntoEditor(page, '<p id="flush-marker">flushed</p>')
    // Leave immediately — before the autosave debounce fires.
    await page.getByRole('navigation', { name: 'RTWiki' }).getByLabel('Home').click()
    await expect(page.getByRole('heading', { name: 'Pages' })).toBeVisible()

    await openSource(page, title)
    await expect(page.locator('[data-testid="code-editor-html"] .cm-content')).toContainText(
      'flushed'
    )
  })

  test('JavaScript is disabled by default and seeded code does not execute', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('JS Default Off')
    await seedHtmlPage(request, title, {
      content: JSON.stringify({
        version: 3,
        html: '<p id="static-marker">static</p><script>document.documentElement.setAttribute("data-probe", "ran")</script>',
        jsEnabled: false
      })
    })
    await openPreview(page, title)

    // The gate is in the toolbar, off by default.
    await expect(page.locator(JS_TOGGLE)).not.toBeChecked()

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('#static-marker')).toBeVisible()
    await page.waitForTimeout(600)
    await expect(frame.locator('html[data-probe="ran"]')).toHaveCount(0)
  })

  test('enabling JavaScript executes the document script after rebuild', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('JS Enable')
    await seedHtmlPage(request, title, {
      content: JSON.stringify({
        version: 3,
        html: '<script>document.documentElement.setAttribute("data-probe", "ran")</script>',
        jsEnabled: false
      })
    })
    await openPreview(page, title)

    const save = nextSave(page)
    // The Switch's input is visually hidden (opacity:0, absolute) and its track
    // paints over it, so clicking the input directly is intercepted by the
    // track's label span. Click the wrapping <label> — the visible control a
    // user actually presses — which toggles the same input.
    await page.getByTestId('js-enabled-toggle').locator('..').click()
    const result = await save.done
    expect(result.ok, `PATCH failed: ${result.status}`).toBe(true)
    expect(result.payload).toContain('"jsEnabled":true')

    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('html[data-probe="ran"]')).toBeAttached({ timeout: 15_000 })
  })

  test('the toggle persists across reload and page switching', async ({ page, request }) => {
    const title = uniqueTitle('Toggle Persist')
    // Non-throwing probe: this scenario targets persistence, not error
    // containment (covered by the security suite).
    await seedHtmlPage(request, title, {
      content: JSON.stringify({
        version: 3,
        html: '<script>document.documentElement.setAttribute("data-probe", "ran")</script>',
        jsEnabled: false
      })
    })
    await openPreview(page, title)

    const save = nextSave(page)
    // Click the visible wrapping <label>, not the visually-hidden input — see
    // the note in the "enabling JavaScript" test above.
    await page.getByTestId('js-enabled-toggle').locator('..').click()
    const result = await save.done
    expect(result.ok, `PATCH failed: ${result.status}`).toBe(true)
    expect(result.payload).toContain('"jsEnabled":true')
    await expectSaved(page)

    await page.reload()
    await openPreview(page, title)
    await expect(page.locator(JS_TOGGLE)).toBeChecked()

    await page.getByRole('navigation', { name: 'RTWiki' }).getByLabel('Home').click()
    await openPreview(page, title)
    await expect(page.locator(JS_TOGGLE)).toBeChecked()
  })

  test('legacy v1/v2 shapes are rejected at creation (clean break)', async ({ request }) => {
    for (const content of [
      '{"version":1,"html":"<b>legacy body</b>","css":"b{}","javascript":"v1fn()"}',
      '{"version":2,"html":"<b>legacy body</b>","css":"","javascript":"","jsEnabled":false}'
    ]) {
      const res = await request.post('/api/pages', {
        data: { title: uniqueTitle('Legacy Reject'), pageType: 'html', content }
      })
      expect(res.status(), 'legacy HTML shape must be refused').toBe(400)
    }
  })

  test('editing never weakens normalization: scripts typed into HTML stay inert', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Edit Security')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"","jsEnabled":false}'
    })
    await openSource(page, title)

    await typeIntoEditor(page, '<p>ok</p><script>window.__injected = true;</script>')
    // The preview beside the editor re-renders sanitized: no script survives.
    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('text=ok')).toBeVisible()
    await expect(frame.locator('script:not([nonce])')).toHaveCount(0)
  })

  test('there is one HTML editor and no field switcher or subfile editors', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Single Editor')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"<p>x</p>","jsEnabled":false}'
    })
    await openPreview(page, title)
    await page.getByTestId('html-view-toggle').click()
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeVisible()
    await expect(page.locator('[data-testid="code-editor-css"]')).toHaveCount(0)
    await expect(page.locator('[data-testid="code-editor-javascript"]')).toHaveCount(0)
    await expect(page.locator('[data-testid^="html-field-"]')).toHaveCount(0)
    await expect(page.getByTestId('return-to-preview')).toHaveCount(0)
  })

  test('the view toggle hides the editor for preview-only reading and restores it', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('View Toggle')
    await seedHtmlPage(request, title, {
      content: JSON.stringify({
        version: 3,
        html: '<p id="vt-marker">toggle body</p>',
        jsEnabled: false
      })
    })
    await openPreview(page, title)
    // Default is preview-only: the toggle offers Edit, the editor is hidden.
    await expect(page.getByTestId('html-view-toggle')).toHaveText(/Edit/)
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeHidden()
    const frame = page.frameLocator(PREVIEW_FRAME)
    await expect(frame.locator('#vt-marker')).toHaveText('toggle body')
    await expect(page.locator(JS_TOGGLE)).toBeVisible()
    await expect(page.getByTestId('refresh-preview')).toBeVisible()

    await page.getByTestId('html-view-toggle').click()
    await expect(page.getByTestId('html-view-toggle')).toHaveText(/Preview/)
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeVisible()
    await expect(page.locator('[data-testid="code-editor-html"] .cm-content')).toContainText(
      'toggle body'
    )

    await page.getByTestId('html-view-toggle').click()
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeHidden()
    await expect(frame.locator('#vt-marker')).toHaveText('toggle body')
  })

  test('preview fills the central area at a mobile viewport', async ({ page, request }) => {
    const title = uniqueTitle('Mobile Preview')
    await seedHtmlPage(request, title, {
      content: '{"version":3,"html":"<p>m</p>","jsEnabled":false}'
    })
    await page.setViewportSize({ width: 480, height: 900 })
    await openPreview(page, title)

    const boxes = await page.evaluate(() => {
      const preview = document
        .querySelector('[data-testid="html-preview-pane"]')
        ?.getBoundingClientRect()
      const workspace = document.querySelector('[data-testid="html-editor-workspace"]')
      const ws = workspace?.getBoundingClientRect()
      if (!preview || !ws) return null
      return { previewWidth: preview.width, workspaceWidth: ws.width }
    })
    if (!boxes) throw new Error('layout probe failed: preview not found')
    // Stacked layout: the preview pane uses effectively the whole width.
    expect(boxes.previewWidth).toBeGreaterThan(boxes.workspaceWidth * 0.8)
  })
})
