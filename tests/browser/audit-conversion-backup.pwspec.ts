import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import {
  createPageViaDialog,
  openViaFinder,
  readPage,
  seedPage,
  uniqueTitle
} from './audit-helpers.js'
import { railSettings } from './utils/shell.js'
import { clickControl } from './utils/toolbar.js'

/** Runtime audit — conversion pairs, backup, Include Note completion, D3 steps. */

async function convert(
  request: APIRequestContext,
  id: string,
  targetType: string,
  expectedVersion: number
): Promise<{ status: number; body: Record<string, unknown> }> {
  const res = await request.post(`/api/pages/${id}/convert`, {
    data: { targetType, expectedVersion }
  })
  return { status: res.status(), body: (await res.json()) as Record<string, unknown> }
}

async function openSettings(page: Page): Promise<void> {
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto('/')
  await railSettings(page).click()
  await expect(page.getByTestId('settings-workspace')).toBeVisible({ timeout: 10_000 })
}

test.describe('Runtime audit — conversion, backup, include', () => {
  test('C01 file -> html conversion is version-checked', async ({ request }) => {
    const upload = await request.post('/api/attachments', {
      multipart: {
        file: {
          name: 'source.pdf',
          mimeType: 'application/pdf',
          buffer: Buffer.from(
            '%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n',
            'latin1'
          )
        }
      }
    })
    expect(upload.status(), 'C01: attachment upload').toBe(201)
    const { attachment } = (await upload.json()) as { attachment: { url: string } }
    const id = await seedPage(
      request,
      uniqueTitle('Convert File'),
      'file',
      JSON.stringify({
        version: 1,
        attachmentUrl: attachment.url,
        displayName: 'source.pdf',
        detectedFormat: 'application/pdf'
      })
    )
    const page = await readPage(request, id)
    const stale = await convert(request, id, 'html', page.version + 5)
    expect(stale.status, 'C01: a stale version must be refused').toBe(409)
    const ok = await convert(request, id, 'html', page.version)
    console.log('C01 body=', JSON.stringify(ok.body))
    expect(ok.status, 'C01: file->html must succeed').toBe(200)
    expect(JSON.stringify(ok.body).toLowerCase().includes('warning'), 'C01: lossy warning').toBe(
      true
    )
  })

  test('C02 html -> code conversion produces inert source', async ({ request }) => {
    const id = await seedPage(
      request,
      uniqueTitle('Convert HTML'),
      'html',
      JSON.stringify({
        version: 3,
        html: '<h1>Hello</h1>',
        jsEnabled: false
      })
    )
    const page = await readPage(request, id)
    const result = await convert(request, id, 'code', page.version)
    expect(result.status, 'C02: html->code must succeed').toBe(200)
    const after = await readPage(request, id)
    expect(after.pageType, 'C02: page type must change').toBe('code')
    expect(after.content, 'C02: source must be preserved').toContain('<h1>Hello</h1>')
  })

  test('C03 code -> markdown conversion', async ({ request }) => {
    const id = await seedPage(
      request,
      uniqueTitle('Convert Code MD'),
      'code',
      JSON.stringify({ version: 1, language: 'markdown', source: '# Converted heading' })
    )
    const page = await readPage(request, id)
    const result = await convert(request, id, 'markdown', page.version)
    expect(result.status, 'C03: code->markdown must succeed').toBe(200)
    const after = await readPage(request, id)
    expect(after.pageType).toBe('markdown')
  })

  test('C04 code -> render conversion', async ({ request }) => {
    const id = await seedPage(
      request,
      uniqueTitle('Convert Code Render'),
      'code',
      JSON.stringify({ version: 1, language: 'javascript', source: 'export default () => null' })
    )
    const page = await readPage(request, id)
    const result = await convert(request, id, 'render', page.version)
    expect(result.status, 'C04: code->render must succeed').toBe(200)
    const after = await readPage(request, id)
    expect(after.pageType).toBe('render')
  })

  test('B01 backup can be run from Settings and metadata is displayed', async ({
    page,
    request
  }) => {
    await seedPage(request, uniqueTitle('Backup Fixture'), 'rich', '[]')
    await openSettings(page)
    await page
      .locator('[data-testid="settings-workspace"] nav button')
      .filter({ hasText: /^Backup$/ })
      .click()
    await expect(page.getByTestId('backup-table')).toBeVisible({ timeout: 10_000 })
    await page.getByTestId('backup-run-daily').click()
    await expect
      .poll(
        async () => {
          const overview = (await (await request.get('/api/backup')).json()) as {
            backups: Array<{ slot: string; byteSize: number | null }>
          }
          return overview.backups.some((b) => b.slot === 'daily' && b.byteSize !== null)
        },
        { timeout: 20_000, message: 'B01: a daily backup must be created' }
      )
      .toBe(true)
    await expect(page.getByTestId('backup-when-daily')).toContainText(/Last taken/i)
  })

  test('B02 backup restore is UNVERIFIED in the browser harness', async () => {
    // Restore requires the per-process shutdown token and a server restart; the
    // Playwright webServer owns that process, so driving it would kill the harness.
    // Recorded as UNVERIFIED rather than claimed.
    test.info().annotations.push({
      type: 'unverified',
      description:
        'restore needs shutdown token + server restart, unavailable in Playwright webServer'
    })
    expect(true).toBe(true)
  })

  test('K02 Include Note picker selects a page and renders a read-only card', async ({
    page,
    request
  }) => {
    const target = uniqueTitle('Include Target Full')
    await seedPage(
      request,
      target,
      'markdown',
      JSON.stringify({ version: 1, markdown: 'Included body' })
    )
    await createHost(page)
    await page.locator('.bn-editor').click()
    // `clickControl`, not a bare toolbar-scoped lookup: at the default
    // viewport the insert controls legitimately sit in the "More formatting
    // options" panel (see utils/toolbar.ts), portalled outside the toolbar
    // and unmounted while closed, so a bar-only locator never finds them.
    await clickControl(page, 'insert-include')
    const picker = page.getByTestId('include-picker')
    await expect(picker).toBeVisible()
    await page.getByTestId('include-select').click()
    await page.getByRole('option', { name: target, exact: true }).click()
    await expect(page.getByTestId('include-card').first()).toBeVisible({ timeout: 15_000 })
    await expect(page.getByTestId('include-card').first()).toHaveAttribute('data-readonly', 'true')
  })

  test('D03 JSX flow is single-page: create, type, enable, see output', async ({ page }) => {
    const renderTitle = uniqueTitle('D3 Render')
    await createPageViaDialog(page, renderTitle, 'render')
    await openViaFinder(page, renderTitle)
    await expect(page.getByTestId('render-note-workspace'), 'D03: render workspace').toBeVisible({
      timeout: 20_000
    })
    await expect(page.getByTestId('render-note-source-editor'), 'D03: editor hidden').toBeHidden()
    await page.getByTestId('render-view-toggle').click()
    const editor = page.getByTestId('render-note-source-editor').locator('.cm-content').first()
    await editor.click()
    await page.keyboard.press('Control+a')
    await page.keyboard.insertText('export default () => <div data-testid="d3-out">D3</div>')
    // ADR-048: enabled by default — no badge click needed.
    // R-B: no manual Refresh — the edit recompiles automatically.
    await expect(page.getByTestId('render-frame')).toHaveAttribute('data-render-status', 'ready', {
      timeout: 20_000
    })
    await expect(
      page.getByTestId('render-note-mount').getByTestId('d3-out'),
      'D03: JSX output must render'
    ).toContainText('D3', { timeout: 20_000 })
  })
})

async function createHost(page: Page): Promise<void> {
  await page.goto('/')
  await page.locator('[aria-label="New page"]').first().click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Title').fill(uniqueTitle('Include Host Full'))
  await dialog.getByRole('button', { name: 'Create', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.locator('.bn-editor')).toBeVisible({ timeout: 20_000 })
}
