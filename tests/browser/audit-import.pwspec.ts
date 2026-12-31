import { expect, type Page, test } from '@playwright/test'
import { importViaInput, openViaFinder, shot } from './audit-helpers.js'

/**
 * Runtime audit — import formats, intents and target choices.
 *
 * The file is handed to the real hidden file input the tree context menu opens;
 * everything after that (preview, re-preview, confirm, tree refresh) is the real
 * UI. The API is used only to read back what was created.
 */

const MD = Buffer.from('# Imported Heading\n\nImported body paragraph.', 'utf8')
const TXT = Buffer.from('Plain imported text body', 'utf8')
const CSV = Buffer.from('name,value\nalpha,1\nbeta,2\n', 'utf8')
const HTML = Buffer.from(
  '<html><head><style>h1{color:red}</style></head><body><h1>Imported HTML</h1><script>window.__pwned=1</script></body></html>',
  'utf8'
)
const JS = Buffer.from('export const imported = 7\n', 'utf8')
const PDF = Buffer.from(
  '%PDF-1.4\n' +
    '1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n' +
    '2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n' +
    '3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>\nendobj\n' +
    '4 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n' +
    'trailer\n<< /Size 5 /Root 1 0 R >>\n%%EOF\n',
  'latin1'
)
const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64'
)
const EXE = Buffer.from('MZ\x90\x00not a real executable', 'latin1')

async function previewModal(page: Page): Promise<void> {
  await expect(page.getByRole('dialog'), 'import: Review import dialog must open').toBeVisible({
    timeout: 20_000
  })
  await expect(page.getByText('Proposed pages'), 'import: proposal list must render').toBeVisible()
}

async function setSelect(page: Page, label: string, option: string): Promise<void> {
  const combo = page.getByLabel(label, { exact: true }).first()
  await combo.click()
  await page.getByRole('option', { name: option, exact: true }).click()
  // Re-preview is asynchronous; wait for the confirm button to become usable.
  await expect
    .poll(async () => await page.getByRole('button', { name: 'Confirm import' }).isEnabled(), {
      timeout: 20_000,
      message: `re-preview after choosing ${option} must finish`
    })
    .toBe(true)
}

async function confirm(page: Page): Promise<void> {
  await page.getByRole('button', { name: 'Confirm import' }).click()
  await expect(page.getByRole('dialog'), 'import: dialog must close after confirm').toHaveCount(0, {
    timeout: 20_000
  })
}

async function pageCount(request: import('@playwright/test').APIRequestContext): Promise<number> {
  const res = await request.get('/api/pages?limit=100')
  const body = (await res.json()) as { total: number }
  return body.total
}

test.describe('Runtime audit — import', () => {
  test('I01 Markdown default convert creates a Markdown Note', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [
      { name: 'audit-default.md', mimeType: 'text/markdown', buffer: MD }
    ])
    await previewModal(page)
    await confirm(page)
    await expect
      .poll(async () => (await pageCount(request)) > before, { timeout: 20_000 })
      .toBe(true)
    const title = 'audit-default'
    await openViaFinder(page, title)
    await expect(
      page.getByTestId('markdown-rendered').getByRole('heading', { name: 'Imported Heading' }),
      'I01: imported Markdown must render as a heading'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('I02 Markdown converted to Rich Note creates a Rich Note', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [
      { name: 'audit-to-rich.md', mimeType: 'text/markdown', buffer: MD }
    ])
    await previewModal(page)
    await setSelect(page, 'Target type', 'Rich Note')
    await confirm(page)
    await expect
      .poll(async () => (await pageCount(request)) > before, {
        timeout: 20_000,
        message: 'I02: rich conversion must create a page'
      })
      .toBe(true)
    await openViaFinder(page, 'audit-to-rich')
    await expect(page.locator('.bn-editor'), 'I02: Rich Note editor must mount').toBeVisible({
      timeout: 20_000
    })
    await expect(
      page.getByText('Imported Heading').first(),
      'I02: imported markdown content must appear in the Rich Note'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('I03 Markdown attachment-only creates no page', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [{ name: 'audit-attach.md', mimeType: 'text/markdown', buffer: MD }])
    await previewModal(page)
    await setSelect(page, 'Import as', 'Attachment only')
    await confirm(page)
    await page.waitForTimeout(1500)
    expect(await pageCount(request), 'I03: attach must not create a page').toBe(before)
  })

  test('I04 Markdown as File Note creates a File Note page', async ({ page, request }) => {
    await importViaInput(page, [
      { name: 'audit-file-note.md', mimeType: 'text/markdown', buffer: MD }
    ])
    await previewModal(page)
    await setSelect(page, 'Import as', 'Document')
    await confirm(page)
    await expect
      .poll(
        async () => {
          const list = (await (await request.get('/api/pages?limit=100')).json()) as {
            pages: Array<{ title: string; pageType: string }>
          }
          return list.pages.some((p) => p.title === 'audit-file-note' && p.pageType === 'file')
        },
        { timeout: 20_000 }
      )
      .toBe(true)
    await openViaFinder(page, 'audit-file-note')
    await expect(page.getByTestId('file-note-workspace'), 'I04: File Note workspace').toBeVisible()
  })

  test('I05 Plain text converts to a Markdown Note', async ({ page }) => {
    await importViaInput(page, [{ name: 'audit-plain.txt', mimeType: 'text/plain', buffer: TXT }])
    await previewModal(page)
    await confirm(page)
    await openViaFinder(page, 'audit-plain')
    await expect(
      page.getByTestId('markdown-rendered'),
      'I05: text must be imported as a Markdown Note'
    ).toContainText('Plain imported text body', { timeout: 15_000 })
  })

  test('I06 CSV converts to a Markdown table', async ({ page }) => {
    await importViaInput(page, [{ name: 'audit-table.csv', mimeType: 'text/csv', buffer: CSV }])
    await previewModal(page)
    await confirm(page)
    await openViaFinder(page, 'audit-table')
    const rendered = page.getByTestId('markdown-rendered')
    await expect(rendered.locator('table'), 'I06: CSV must become a table').toBeVisible({
      timeout: 15_000
    })
    await expect(rendered).toContainText('alpha')
  })

  test('I07 HTML default convert creates an HTML page with scripts disabled', async ({ page }) => {
    await importViaInput(page, [{ name: 'audit-page.html', mimeType: 'text/html', buffer: HTML }])
    await previewModal(page)
    await expect(
      page.getByText(/Scripts in this HTML file are disabled/i),
      'I07: script-disabled warning must be shown'
    ).toBeVisible()
    await confirm(page)
    await openViaFinder(page, 'audit-page')
    await expect(
      page.getByTestId('html-editor-workspace'),
      'I07: HTML page workspace'
    ).toBeVisible()
    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(frame.locator('h1'), 'I07: imported HTML must render').toContainText(
      'Imported HTML',
      { timeout: 15_000 }
    )
    const childFrame = page.frames().find((f) => f !== page.mainFrame())
    const pwned = await childFrame?.evaluate(
      () => (window as unknown as { __pwned?: number }).__pwned
    )
    expect(pwned, 'I07: imported script must not execute').toBeUndefined()
  })

  test('I08 HTML converted to Code Note', async ({ page }) => {
    await importViaInput(page, [
      { name: 'audit-html-code.html', mimeType: 'text/html', buffer: HTML }
    ])
    await previewModal(page)
    await setSelect(page, 'Target type', 'Code Note')
    await confirm(page)
    await openViaFinder(page, 'audit-html-code')
    await expect(page.getByTestId('code-note-workspace'), 'I08: Code Note workspace').toBeVisible()
    await expect(page.locator('.cm-content').first()).toContainText('<h1>Imported HTML</h1>', {
      timeout: 15_000
    })
  })

  test('I09 JavaScript source file converts to an inert Code Note', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [{ name: 'audit-code.js', mimeType: 'text/plain', buffer: JS }])
    await previewModal(page)
    await confirm(page)
    await expect
      .poll(async () => (await pageCount(request)) > before, {
        timeout: 20_000,
        message: 'I09: .js import must create a page'
      })
      .toBe(true)
    await openViaFinder(page, 'audit-code')
    await expect(page.getByTestId('code-note-workspace'), 'I09: Code Note workspace').toBeVisible({
      timeout: 15_000
    })
    await expect(page.locator('.cm-content').first()).toContainText('export const imported = 7', {
      timeout: 15_000
    })
    const list = (await (await request.get('/api/pages?limit=100')).json()) as {
      pages: Array<{ id: string; title: string; pageType: string }>
    }
    const importedSummary = list.pages.find((p) => p.title === 'audit-code')
    expect(importedSummary?.pageType, 'I09: page type must be code').toBe('code')
    const detailRes = await request.get(`/api/pages/${importedSummary?.id}`)
    expect(detailRes.ok(), 'I09: GET /api/pages/:id must succeed').toBe(true)
    const imported = ((await detailRes.json()) as { page: { content: string } }).page
    expect(imported.content, 'I09: language must be javascript').toContain(
      '"language":"javascript"'
    )
  })

  test('I10 PDF defaults to attachment-only', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [
      { name: 'audit-doc.pdf', mimeType: 'application/pdf', buffer: PDF }
    ])
    await previewModal(page)
    await confirm(page)
    await page.waitForTimeout(1500)
    expect(await pageCount(request), 'I10: PDF must not create a page by default').toBe(before)
  })

  test('I11 PDF as File Note creates a page with download', async ({ page }) => {
    await importViaInput(page, [
      { name: 'audit-pdf-note.pdf', mimeType: 'application/pdf', buffer: PDF }
    ])
    await previewModal(page)
    await setSelect(page, 'Import as', 'Document')
    await confirm(page)
    await openViaFinder(page, 'audit-pdf-note')
    await page.getByTestId('file-note-more-menu').click()
    await expect(page.getByTestId('file-note-download'), 'I11: download control').toBeVisible({
      timeout: 15_000
    })
  })

  test('I12 PNG defaults to attachment-only', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [{ name: 'audit-image.png', mimeType: 'image/png', buffer: PNG }])
    await previewModal(page)
    await confirm(page)
    await page.waitForTimeout(1500)
    expect(await pageCount(request), 'I12: image must not create a page').toBe(before)
  })

  test('I13 per-item rename changes the created page title', async ({ page }) => {
    await importViaInput(page, [
      { name: 'audit-original.md', mimeType: 'text/markdown', buffer: MD }
    ])
    await previewModal(page)
    await page.getByLabel('Page title').fill('Audit Renamed Title')
    await confirm(page)
    await openViaFinder(page, 'Audit Renamed Title')
    await expect(page.getByTestId('markdown-rendered'), 'I13: renamed page must open').toBeVisible()
  })

  test('I14 cancel creates nothing', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [{ name: 'audit-cancel.md', mimeType: 'text/markdown', buffer: MD }])
    await previewModal(page)
    await page.getByRole('button', { name: 'Cancel' }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await page.waitForTimeout(1000)
    expect(await pageCount(request), 'I14: cancel must create no page').toBe(before)
  })

  test('I15 unsupported executable is refused with a message', async ({ page, request }) => {
    const before = await pageCount(request)
    await importViaInput(page, [
      { name: 'audit-bad.exe', mimeType: 'application/octet-stream', buffer: EXE }
    ])
    await page.waitForTimeout(2000)
    const dialog = await page.getByRole('dialog').count()
    const error = await page.getByText(/not supported|unsupported|could not be imported/i).count()
    await shot(page, 'I15-unsupported')
    expect(
      dialog === 0 || error > 0,
      'I15: an unsupported file must be refused, not silently accepted'
    ).toBe(true)
    expect(await pageCount(request), 'I15: refused file must create no page').toBe(before)
  })

  test('I16 imported HTML shows one tree row with editor and preview together', async ({
    page
  }) => {
    await importViaInput(page, [
      { name: 'audit-subfiles.html', mimeType: 'text/html', buffer: HTML }
    ])
    await previewModal(page)
    await confirm(page)
    await openViaFinder(page, 'audit-subfiles')
    const subfiles = page.locator('[role="treeitem"][data-subfile-id]')
    await expect(subfiles, 'I16: HTML import must not create virtual subfile rows').toHaveCount(0)
    await expect(
      page.getByTestId('html-editor-workspace'),
      'I16: HTML workspace must be visible'
    ).toBeVisible({
      timeout: 15_000
    })
    // Style and script are part of the one document in the one editor.
    await expect(page.locator('[data-testid="code-editor-html"] .cm-content')).toContainText(
      'color:red'
    )
    await expect(page.locator('[data-testid^="html-field-"]')).toHaveCount(0)
  })

  test('I17 extension mismatch warning is surfaced', async ({ page }) => {
    await importViaInput(page, [
      { name: 'audit-mismatch.txt', mimeType: 'application/pdf', buffer: PDF }
    ])
    await previewModal(page)
    await expect(
      page.getByText(/does not match its contents/i),
      'I17: extension mismatch warning must be visible'
    ).toBeVisible()
  })
})
