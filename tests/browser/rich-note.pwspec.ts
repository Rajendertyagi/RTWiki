import { Database } from 'bun:sqlite'
import { readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'
import { waitForRow } from './utils/row-visibility.js'
import { railHome } from './utils/shell.js'

/** Shared `railHome` lives in ./utils/shell.js; this adds the editor assertion. */

const editorRoot = '[data-testid="rich-editor"]'
// BlockNote 0.54 (tiptap v3): the editable element carries BOTH classes on a
// single node (`<div class="tiptap ProseMirror bn-editor">`), so this must be
// a compound selector, not a descendant combinator.
const editable = '.bn-editor.ProseMirror'

// Shared across the ordered scenarios: the note created through the UI flow.
let _savedTitle = ''

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: 'rich' | 'html',
  content: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    data: { title, pageType, content }
  })
  expect(res.status(), 'seed page should be created').toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  return body.page.id
}

/**
 * Seeds a page whose stored bytes are deliberately malformed.
 *
 * Rich Note writes are validated server-side, so malformed content can no
 * longer be submitted through the API. This test exercises the *read* recovery
 * UI for a row written before validation existed, so the raw bytes go straight
 * into the throwaway Playwright database — the same path a legacy row took.
 */
async function seedMalformedRichPage(request: APIRequestContext, title: string): Promise<void> {
  const id = await seedPage(request, title, 'rich', '')
  const dataDir = resolve(
    process.env.PLAYWRIGHT_DATA_DIR ?? join(tmpdir(), 'rtwiki-playwright-data')
  )
  const db = new Database(join(dataDir, 'rtwiki.sqlite'))
  try {
    db.query('UPDATE pages SET content = ? WHERE id = ?').run('{ not valid json', id)
  } finally {
    db.close()
  }
}

async function openNote(page: Page, title: string): Promise<void> {
  // Go Home first. `page.goto('/')` restores the last session workspace, so the
  // dashboard is not necessarily showing and the card lookup below times out.
  // The sidebar renders a NavLink (<a>) and the dashboard a <button> with the
  // same accessible name; role=button with exact matching uniquely targets the
  // dashboard card.
  await goHome(page)
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
}

async function goHome(page: Page): Promise<void> {
  // Scoped to the rail: the status bar carries its own Home control, so the
  // bare attribute selector matched two elements and every caller died on a
  // strict-mode violation.
  await railHome(page).click()
  await expect(page.locator(editorRoot)).toHaveCount(0)
}

async function expectNotBlank(page: Page): Promise<void> {
  const children = await page.locator('#root > *').count()
  expect(children, 'application root must not be blank').toBeGreaterThan(0)
}

const VALID_DOC = JSON.stringify([
  { type: 'paragraph', content: [{ type: 'text', text: 'Existing note body', styles: {} }] }
])

test.describe('Rich Note lifecycle (real application)', () => {
  test.beforeAll(async ({ request }) => {
    await purgeUntitledPages(request)
  })
  let pageErrors: Error[] = []
  let consoleMessages: string[] = []

  test.beforeEach(({ page }) => {
    pageErrors = []
    consoleMessages = []
    page.on('pageerror', (err) => pageErrors.push(err))
    page.on('console', (msg) => {
      consoleMessages.push(`[${msg.type()}] ${msg.text()}`)
    })
    // Dashboard-first semantics: clear persisted workspace metadata on every
    // load so restoration never auto-reopens a page in this suite (restoration
    // itself is covered in stability-regressions).
    void page.addInitScript(() => {
      try {
        window.sessionStorage.clear()
      } catch {
        // Storage may be unavailable; nothing to reset.
      }
    })
  })

  test.afterEach(async ({ page }) => {
    // Forensics first: stacks, browser console and an editor-DOM probe make
    // CI failures debuggable without artifact downloads.
    const probe = await page
      .evaluate(() => ({
        url: location.href,
        editorRoot: !!document.querySelector('[data-testid="rich-editor"]'),
        bnContainer: !!document.querySelector('.bn-container'),
        bnEditorHtml: document.querySelector('.bn-editor')?.outerHTML?.slice(0, 400) ?? null,
        toggleCount: document.querySelectorAll('[aria-label="Toggle color scheme"]').length,
        railHtml:
          document.querySelector('nav[aria-label="RTWiki"]')?.outerHTML?.slice(0, 300) ?? null,
        prosemirror: !!document.querySelector('.ProseMirror'),
        recoveryUi: document.body.textContent.includes('encountered a problem'),
        rootChildren: document.getElementById('root')?.children.length ?? -1
      }))
      .catch((err) => `probe failed: ${err.message}`)
    console.log(`PAGEPROBE: ${JSON.stringify(probe)}`)
    for (const err of pageErrors) {
      console.log(`PAGEERROR: ${err.message}\n${err.stack ?? '(no stack)'}`)
    }
    for (const msg of consoleMessages.slice(0, 60)) {
      console.log(`BROWSER ${msg}`)
    }
    expect(pageErrors, 'no uncaught browser exceptions').toEqual([])
  })

  test('dashboard renders with a non-blank root', async ({ page }) => {
    await page.goto('/')
    await expect(page.getByRole('heading', { name: 'Pages' })).toBeVisible()
    await expectNotBlank(page)
  })

  test('clicking an existing Rich Note shows the editor, not a blank page', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Existing note')
    await seedPage(request, title, 'rich', VALID_DOC)
    await page.goto('/')
    await openNote(page, title)
    await expect(page.locator(editorRoot)).toBeVisible()
    await expect(page.locator('.bn-editor')).toBeVisible()
    await expect(page.locator(editable)).toContainText('Existing note body')
    await expectNotBlank(page)
  })

  test('creating a new Rich Note shows the editor, not a blank page', async ({ page }) => {
    const title = uniqueTitle('Created note')
    await page.goto('/')
    await page.locator('[aria-label="New page"]').first().click()
    await page.getByRole('dialog').getByLabel('Title').fill(title)
    await page.getByRole('button', { name: 'Create', exact: true }).click()
    await expect(page.locator(editorRoot)).toBeVisible()
    await expect(page.locator('.bn-editor')).toBeVisible()
    await expectNotBlank(page)

    // The persistent Rich Document toolbar is always visible (it does not
    // depend on text selection) and exposes the formatting commands.
    await page.locator(editable).click()
    await page.keyboard.type('Toolbar probe text')
    await expect(page.getByRole('toolbar', { name: 'Formatting' })).toBeVisible()

    // Autosave reaches the Saved state after the debounce window. There is no
    // manual save button: the status bar is the save indicator, and it is the
    // only completion signal. Typing first means 'Saved' can only reappear
    // after the save actually lands.
    const statusBar = page.getByTestId('workspace-status-bar')
    await expect(statusBar).toContainText('Unsaved changes')
    await expect(statusBar).toContainText('Saved', { timeout: 10_000 })
    _savedTitle = title
  })

  test('autosave persists typed content without a manual save', async ({ page, request }) => {
    const title = uniqueTitle('Save probe')
    await seedPage(request, title, 'rich', '')
    await page.goto('/')
    await openNote(page, title)
    await page.locator(editable).click()
    await page.keyboard.type(' Manual save line.')
    // The debounced autosave is the write path. Waiting for the indicator is
    // what proves the PATCH landed before the reload below.
    const statusBar = page.getByTestId('workspace-status-bar')
    await expect(statusBar).toContainText('Unsaved changes')
    await expect(statusBar).toContainText('Saved', { timeout: 10_000 })

    // Reload reproduces the saved content.
    await page.reload()
    await openNote(page, title)
    await expect(page.locator(editable)).toContainText('Manual save line.')
  })

  test('returning home and reopening reproduces saved content', async ({ page, request }) => {
    const title = uniqueTitle('Reload probe')
    await seedPage(request, title, 'rich', '')
    await page.goto('/')
    await openNote(page, title)
    await page.locator(editable).click()
    await page.keyboard.type(' Reload probe text.')
    await expect(page.getByTestId('workspace-status-bar')).toContainText('Saved', {
      timeout: 10_000
    })
    await goHome(page)
    await openNote(page, title)
    await expect(page.locator(editable)).toContainText('Reload probe text.')
  })

  test('switching pages while a save is pending flushes without data loss', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Flush probe')
    await seedPage(request, title, 'rich', '')
    await page.goto('/')
    await openNote(page, title)
    await page.locator(editable).click()
    await page.keyboard.type(' Pending flush line.')
    // Leave before the 2000 ms autosave debounce fires; navigation must flush.
    await goHome(page)
    await expect(page.getByText('unsaved changes')).toHaveCount(0)
    await openNote(page, title)
    await expect(page.locator(editable)).toContainText('Pending flush line.')
  })

  test('creating a child while a save is pending flushes without data loss', async ({
    page,
    request
  }) => {
    // Regression: tree create-child called `setSelectedPage` directly,
    // unmounting the editor and disposing its autosave debounce — edits
    // typed inside the 2000 ms window were silently lost. The controller
    // now flushes through the same gate as `handleSelectPage` before it
    // selects the new child.
    const title = uniqueTitle('CreateChildFlush probe')
    const parentId = await seedPage(request, title, 'rich', '')
    await page.goto('/')
    await openNote(page, title)
    await page.locator(editable).click()
    await page.keyboard.type(' Child-create flush marker.')
    // Prove the edit is still pending before navigating, so this test cannot
    // pass vacuously on a slow machine where the natural 2000 ms autosave
    // debounce fired during the menu waits below and saved the marker without
    // the create-child flush. Both signals the app already exposes must hold
    // at this instant: the status bar still reports the edit unsaved, and the
    // stored parent content does not yet contain the marker.
    await expect(page.getByTestId('workspace-status-bar')).toContainText('Unsaved changes')
    const storedBefore = await request.get(`/api/pages/${parentId}`)
    expect(JSON.stringify((await storedBefore.json()) as unknown)).not.toContain(
      'Child-create flush marker'
    )
    // Act immediately — still inside the autosave debounce window.
    await waitForRow(page, parentId)
    const row = page.locator('[role="treeitem"]').filter({ hasText: title })
    await row.click({ button: 'right' })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await page.getByRole('menuitem', { name: 'Insert child note' }).hover()
    await page.getByRole('menuitem', { name: 'New child Rich Note' }).click()

    // The new child opened...
    await expect(page.getByRole('tab', { name: /Untitled/i })).toHaveAttribute(
      'aria-selected',
      'true'
    )
    // ...and the parent's typed-but-undebounced edit reached the server.
    await expect
      .poll(
        async () => {
          const res = await request.get(`/api/pages/${parentId}`)
          return JSON.stringify((await res.json()) as unknown)
        },
        { timeout: 15_000 }
      )
      .toContain('Child-create flush marker')
    await openNote(page, title)
    await expect(page.locator(editable)).toContainText('Child-create flush marker.')
    await purgeUntitledPages(request)
  })

  test('dark theme restyles the editor surface', async ({ page, request }) => {
    const title = uniqueTitle('Theme probe')
    await seedPage(request, title, 'rich', VALID_DOC)
    await page.goto('/')
    await openNote(page, title)
    const surface = page.locator('body')
    const lightBg = await surface.evaluate((el) => getComputedStyle(el).backgroundColor)
    await page.getByRole('button', { name: 'Theme', exact: true }).click()
    await expect(page.locator('html[data-mantine-color-scheme="dark"]')).toHaveCount(1)
    const darkBg = await surface.evaluate((el) => getComputedStyle(el).backgroundColor)
    expect(darkBg).not.toBe(lightBg)
    expect(darkBg).not.toBe('rgb(255, 255, 255)')
    await page.getByRole('button', { name: 'Theme', exact: true }).click()
  })

  test('HTML pages show their authored preview and never mount BlockNote', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Static HTML page')
    // Empty content leniently becomes the canonical empty HTML document
    // (v3, jsEnabled on by default) — never the Rich editor. Under the
    // own-code trust model (ADR-048) an in-app authored page previews
    // unsandboxed in a same-origin frame; script execution and the inert
    // (jsEnabled off) path are covered by the dedicated preview suites.
    // Here the contract is that an HTML page opens its own workspace and
    // preview, with no sandbox attribute by default.
    await seedPage(request, title, 'html', '')
    await page.goto('/')
    await openNote(page, title)
    await expect(page.getByTestId('html-editor-workspace')).toBeVisible()
    await expect(page.getByTestId('html-preview-pane')).toBeVisible()
    const frame = page.getByTestId('preview-iframe')
    await expect(frame).toBeVisible()
    expect(await frame.getAttribute('sandbox')).toBeNull()
    await expect(page.locator(editorRoot)).toHaveCount(0)
    await expect(page.locator('.bn-editor')).toHaveCount(0)
  })

  test('malformed stored content shows recovery UI instead of blanking', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Broken note')
    await seedMalformedRichPage(request, title)
    await page.goto('/')
    await openNote(page, title)
    await expect(page.getByText('could not be loaded')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Reset document' })).toBeVisible()
    await expectNotBlank(page)

    // Recovery resets to a valid empty document without destroying stored data
    // until the owner confirms; after reset the editor mounts cleanly.
    await page.getByRole('button', { name: 'Reset document' }).click()
    await page.getByRole('button', { name: 'Confirm reset' }).click()
    await expect(page.locator(editorRoot)).toBeVisible()
    await expect(page.locator('.bn-editor')).toBeVisible()
  })
})

test.describe('frontend diagnostics reporting', () => {
  test('a controlled window error is reported and its id reaches rtwiki.log', async ({ page }) => {
    await page.goto('/')
    const reportPromise = page.waitForRequest(
      (req) => req.url().includes('/api/client-errors') && req.method() === 'POST'
    )
    await page.evaluate(() => {
      window.dispatchEvent(new ErrorEvent('error', { error: new TypeError('Controlled probe') }))
    })
    const request = await reportPromise
    const body = request.postDataJSON() as Record<string, unknown>
    const correlationId = String(body.correlationId)
    expect(correlationId).toMatch(/^[0-9a-f]{8}$/)
    // Canned message only — the raw error text must never be transmitted.
    expect(JSON.stringify(body)).not.toContain('Controlled probe')

    // The correlation id must appear in the persistent server-side log.
    const logPath = resolve('logs', 'rtwiki.log')
    await expect
      .poll(async () => (await readFile(logPath, 'utf8').catch(() => '')).includes(correlationId))
      .toBe(true)
  })

  test('an unhandled rejection is reported through the same channel', async ({ page }) => {
    await page.goto('/')
    const reportPromise = page.waitForRequest(
      (req) => req.url().includes('/api/client-errors') && req.method() === 'POST'
    )
    await page.evaluate(() => {
      // Synthetic rejection event: deterministic, and it cannot surface as a
      // late uncaught exception in the afterEach pageerror guard.
      window.dispatchEvent(
        new PromiseRejectionEvent('unhandledrejection', {
          reason: new RangeError('Controlled rejection'),
          promise: Promise.resolve()
        })
      )
    })
    const request = await reportPromise
    const body = request.postDataJSON() as Record<string, unknown>
    expect(body.event).toBe('unhandled_rejection')
  })
})
