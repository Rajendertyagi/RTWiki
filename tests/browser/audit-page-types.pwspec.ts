import {
  type APIRequestContext,
  expect,
  type Page,
  expect as pwExpect,
  test
} from '@playwright/test'
import {
  createPageViaDialog,
  expectSaved,
  openViaFinder,
  readPage,
  uniqueTitle
} from './audit-helpers.js'

/** Poll the stored page until the UI's autosave has actually committed the text. */
async function waitForStoredText(
  request: APIRequestContext,
  id: string,
  text: string
): Promise<void> {
  await pwExpect
    .poll(
      async () => {
        const page = await readPage(request, id)
        return page.content.includes(text)
      },
      { timeout: 20_000, message: `autosave must persist "${text}" before reload` }
    )
    .toBe(true)
}

/**
 * Runtime audit — create / open / save / reload for all seven page types.
 *
 * Every journey starts from the real New Page dialog and ends with a reload and
 * a visible assertion. The API is used only for readback.
 */

const PDF_BASE64 =
  'JVBERi0xLjQKMSAwIG9iago8PCAvVHlwZSAvQ2F0YWxvZyAvUGFnZXMgMiAwIFIgPj4KZW5kb2JqCjIgMCBvYmoKPDwgL1R5cGUgL1BhZ2VzIC9LaWRzIFszIDAgUl0gL0NvdW50IDEgPj4KZW5kb2JqCjMgMCBvYmoKPDwgL1R5cGUgL1BhZ2UgL1BhcmVudCAyIDAgUiAvTWVkaWFCb3ggWzAgMCA2MTIgNzkyXSAvUmVzb3VyY2VzIDw8IC9Gb250IDw8IC9GMSA1IDAgUiA+PiA+PiAvQ29udGVudHMgNCAwIFIgPj4KZW5kb2JqCjQgMCBvYmoKPDwgL0xlbmd0aCA0MyA+PgpzdHJlYW0KQlQgL0YxIDE4IFRmIDYwIDcwMCBUZCAoQXVkaXQgcmVuZGVyKSBUaiBFVAplbmRzdHJlYW0KZW5kb2JqCjUgMCBvYmoKPDwgL1R5cGUgL0ZvbnQgL1N1YnR5cGUgL1R5cGUxIC9CYXNlRm9udCAvSGVsdmV0aWNhID4+CmVuZG9iagp4cmVmCjAgNgowMDAwMDAwMDAwIDY1NTM1IGYgCjAwMDAwMDAwMDkgMDAwMDAgbiAKMDAwMDAwMDA1OCAwMDAwMCBuIAowMDAwMDAwMTU1IDAwMDAwIG4gCjAwMDAwMDAyNjggMDAwMDAgbiAKMDAwMDAwMDM0MyAwMDAwMCBuIAp0cmFpbGVyCjw8IC9TaXplIDYgL1Jvb3QgMSAwIFIgPj4Kc3RhcnR4cmVmCjQwMAolJUVPRgo='

function pdfBuffer(): Buffer {
  return Buffer.from(PDF_BASE64, 'base64')
}

async function typeInCodeMirror(page: Page, text: string, replace = false): Promise<void> {
  await page.locator('.cm-content').first().click()
  if (replace) {
    await page.keyboard.press('Control+a')
  }
  await page.keyboard.type(text)
}

test.describe('Runtime audit — seven page types', () => {
  test('J01 Rich Note: create, open, type, save, reload', async ({ page, request }) => {
    const title = uniqueTitle('Audit Rich')
    await createPageViaDialog(page, title, 'rich')
    const list = (await (await request.get('/api/pages?limit=100')).json()) as {
      pages: Array<{ id: string; title: string }>
    }
    const pageId = list.pages.find((p) => p.title === title)?.id
    await openViaFinder(page, title, pageId)
    const editor = page.locator('.bn-editor')
    await expect(editor, 'J01 step 1: BlockNote editor must mount').toBeVisible({ timeout: 20_000 })
    await editor.click()
    await page.keyboard.type('Audit rich body text')
    await expect(
      page.getByText('Audit rich body text'),
      'J01 step 2: typed text must appear'
    ).toBeVisible()
    await expectSaved(page, 'J01 step 3')
    await waitForStoredText(request, pageId as string, 'Audit rich body text')
    await page.reload()
    await expect(page.locator('.bn-editor'), 'J01 step 4: editor after reload').toBeVisible({
      timeout: 20_000
    })
    await expect(
      page.getByText('Audit rich body text'),
      'J01 step 5: typed text must survive reload'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('J02 HTML Page: create, edit HTML source, save, reload', async ({ page }) => {
    const title = uniqueTitle('Audit HTML')
    await createPageViaDialog(page, title, 'html')
    await openViaFinder(page, title)
    await expect(
      page.getByTestId('html-editor-workspace'),
      'J02 step 1: editor and preview together'
    ).toBeVisible()

    await page.getByTestId('html-view-toggle').click()
    await typeInCodeMirror(page, '<h1>Audit HTML heading</h1>')
    await expectSaved(page, 'J02 step 3')

    await page.locator(`[role="treeitem"][data-page-id]`).filter({ hasText: title }).first().click()
    await expect(
      page.getByTestId('html-editor-workspace'),
      'J02 step 5: workspace after reopening'
    ).toBeVisible()
    const frame = page.frameLocator('[data-testid="preview-iframe"]')
    await expect(
      frame.locator('h1').filter({ hasText: 'Audit HTML heading' }),
      'J02 step 6: preview must show authored HTML'
    ).toBeVisible({ timeout: 15_000 })

    await page.reload()
    await expect(
      page.getByTestId('html-editor-workspace'),
      'J02 step 7: preview after reload'
    ).toBeVisible()
    await expect(
      page
        .frameLocator('[data-testid="preview-iframe"]')
        .locator('h1')
        .filter({ hasText: 'Audit HTML heading' }),
      'J02 step 8: HTML must survive reload'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('J03 Diagram Page: create, add diagram, edit, save, reload', async ({ page }) => {
    const title = uniqueTitle('Audit Diagram')
    await createPageViaDialog(page, title, 'diagram')
    await openViaFinder(page, title)
    await expect(
      page.getByTestId('diagram-workspace'),
      'J03 step 1: diagram workspace'
    ).toBeVisible()
    await page.getByTestId('diagram-add-block').click()
    await expect(page.getByTestId('diagram-block-item-0'), 'J03 step 2: block added').toBeVisible()
    await page.getByTestId('diagram-block-edit-0').click()
    const source = page.getByTestId('diagram-source-input')
    await expect(source, 'J03 step 3: source editor').toBeVisible()
    await source.fill('graph TD\n  A[Audit] --> B[Render]')
    await page.getByTestId('diagram-apply').click()
    await expect(
      page.locator('[data-testid="diagram-rendered"] svg').first(),
      'J03 step 4: diagram must render'
    ).toBeVisible({ timeout: 15_000 })
    await expectSaved(page, 'J03 step 5')
    await page.reload()
    await expect(
      page.locator('[data-testid="diagram-rendered"] svg').first(),
      'J03 step 6: diagram must survive reload'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('J04 Markdown Note: create, edit, preview, save, reload', async ({ page, request }) => {
    const title = uniqueTitle('Audit Markdown')
    await createPageViaDialog(page, title, 'markdown')
    const list = (await (await request.get('/api/pages?limit=100')).json()) as {
      pages: Array<{ id: string; title: string }>
    }
    const pageId = list.pages.find((p) => p.title === title)?.id
    await openViaFinder(page, title, pageId)
    await expect(
      page.getByTestId('markdown-workspace'),
      'J04 step 1: markdown workspace'
    ).toBeVisible()
    await page.getByTestId('markdown-view-toggle').click()
    await typeInCodeMirror(page, '# Audit Markdown Heading', true)
    await page.getByTestId('markdown-view-toggle').click()
    await expect(
      page
        .getByTestId('markdown-rendered')
        .getByRole('heading', { name: 'Audit Markdown Heading' }),
      'J04 step 2: markdown must render as a heading'
    ).toBeVisible({ timeout: 15_000 })
    await expectSaved(page, 'J04 step 3')
    await waitForStoredText(request, pageId as string, 'Audit Markdown Heading')
    await page.reload()
    await expect(
      page
        .getByTestId('markdown-rendered')
        .getByRole('heading', { name: 'Audit Markdown Heading' }),
      'J04 step 4: markdown must survive reload'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('J05 Code Note: create, type source, save, reload', async ({ page, request }) => {
    const title = uniqueTitle('Audit Code')
    await createPageViaDialog(page, title, 'code')
    const list = (await (await request.get('/api/pages?limit=100')).json()) as {
      pages: Array<{ id: string; title: string }>
    }
    const pageId = list.pages.find((p) => p.title === title)?.id
    await openViaFinder(page, title, pageId)
    await expect(
      page.getByTestId('code-note-workspace'),
      'J05 step 1: code workspace'
    ).toBeVisible()
    await typeInCodeMirror(page, 'const audit = 42')
    await expectSaved(page, 'J05 step 2')
    await waitForStoredText(request, pageId as string, 'const audit = 42')
    await page.reload()
    await expect(
      page.getByTestId('code-note-workspace'),
      'J05 step 3: workspace after reload'
    ).toBeVisible()
    await expect(
      page.locator('.cm-content').first(),
      'J05 step 4: source must survive reload'
    ).toContainText('const audit = 42', { timeout: 15_000 })
  })

  test('J06 File Note: create, upload file, save, reload', async ({ page }) => {
    const title = uniqueTitle('Audit File')
    await createPageViaDialog(page, title, 'file')
    await openViaFinder(page, title)
    await expect(
      page.getByTestId('file-note-workspace'),
      'J06 step 1: file workspace'
    ).toBeVisible()
    const input = page.getByTestId('file-note-file-input')
    await input.setInputFiles({
      name: 'audit.pdf',
      mimeType: 'application/pdf',
      buffer: pdfBuffer()
    })
    await page.getByTestId('file-note-more-menu').click()
    await expect(
      page.getByTestId('file-note-download'),
      'J06 step 2: download control must appear'
    ).toBeVisible({ timeout: 15_000 })
    await page.keyboard.press('Escape')
    await expectSaved(page, 'J06 step 3')
    await page.reload()
    await page.getByTestId('file-note-more-menu').click()
    await expect(
      page.getByTestId('file-note-download'),
      'J06 step 4: file reference must survive reload'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('J07 Render Note: create, type JSX, enable, render', async ({ page, request }) => {
    test.slow()
    const renderTitle = uniqueTitle('Audit Render')
    await createPageViaDialog(page, renderTitle, 'render')
    const renderList = (await (await request.get('/api/pages?limit=100')).json()) as {
      pages: Array<{ id: string; title: string }>
    }
    const renderId = renderList.pages.find((p) => p.title === renderTitle)?.id as string
    await openViaFinder(page, renderTitle, renderId)
    await expect(
      page.getByTestId('render-note-workspace'),
      'J07 step 1: render workspace'
    ).toBeVisible({
      timeout: 20_000
    })

    // Preview is the default view; the editor is hidden but mounted.
    // ADR-048: new Render Notes start enabled, so the empty preview shows
    // instead of the disabled call-to-action.
    await expect(page.getByTestId('render-note-preview'), 'J07: preview first').toBeVisible()
    await expect(page.getByTestId('render-note-source-editor'), 'J07: editor hidden').toBeHidden()
    await expect(
      page.getByTestId('render-note-empty-preview'),
      'J07: enabled by default'
    ).toBeVisible()
    await page.getByTestId('render-view-toggle').click()
    await expect(page.getByTestId('render-note-source-editor')).toBeVisible()

    const editor = page.getByTestId('render-note-source-editor').locator('.cm-content').first()
    await editor.click()
    await page.keyboard.press('Control+a')
    await page.keyboard.insertText(
      "export default function App() { return <div data-testid='jsx-output'>JSX AUDIT OK</div> }"
    )
    await expectSaved(page, 'J07 step 2: JSX source saved')

    // ADR-048: rendering is on by default; the badge reports it without a click.
    const badge = page.getByTestId('render-active-content-badge')
    await expect(badge, 'J07 step 3: badge must report active content').toHaveAttribute(
      'data-active',
      'true'
    )
    await pwExpect
      .poll(async () => (await readPage(request, renderId)).content.includes('"enabled":true'), {
        timeout: 20_000,
        message: 'the enabled flag must be persisted'
      })
      .toBe(true)

    // R-B: no manual Refresh — the edit recompiles automatically.
    await expect(
      page.getByTestId('render-frame'),
      'J07 step 4: mount must reach ready'
    ).toHaveAttribute('data-render-status', 'ready', { timeout: 20_000 })
    await expect(
      page.getByTestId('render-note-mount').getByTestId('jsx-output'),
      'J07 step 5: JSX must render in the main app'
    ).toContainText('JSX AUDIT OK', { timeout: 20_000 })
  })

  test('J08 Render Note: TSX mode renders TypeScript JSX', async ({ page, request }) => {
    test.slow()
    const renderTitle = uniqueTitle('Audit Render TSX')
    await createPageViaDialog(page, renderTitle, 'render')
    const renderList = (await (await request.get('/api/pages?limit=100')).json()) as {
      pages: Array<{ id: string; title: string }>
    }
    const renderId = renderList.pages.find((p) => p.title === renderTitle)?.id as string
    await openViaFinder(page, renderTitle, renderId)
    await expect(page.getByTestId('render-note-workspace')).toBeVisible({ timeout: 20_000 })

    await page.getByTestId('render-view-toggle').click()
    await expect(page.getByTestId('render-note-source-editor')).toBeVisible()

    // Switch the persisted language to TSX, then author TypeScript JSX.
    await page.getByTestId('render-note-language').click()
    await page.getByRole('option', { name: 'TSX' }).click()
    const editor = page.getByTestId('render-note-source-editor').locator('.cm-content').first()
    await editor.click()
    await page.keyboard.press('Control+a')
    await page.keyboard.insertText(
      "type Props = { label: string }; const label: string = 'TSX AUDIT OK'; const App = (_props: Props) => <div data-testid='tsx-output'>{label}</div>; export default App"
    )
    await expectSaved(page, 'J08 step 1: TSX source saved')
    await pwExpect
      .poll(async () => (await readPage(request, renderId)).content.includes('"language":"tsx"'), {
        timeout: 20_000,
        message: 'the TSX language must be persisted'
      })
      .toBe(true)

    // ADR-048: enabled by default — no badge click needed.
    await expectSaved(page, 'J08 step 2: TSX source saved')

    await expect(
      page.getByTestId('render-frame'),
      'J08 step 3: mount must reach ready'
    ).toHaveAttribute('data-render-status', 'ready', { timeout: 20_000 })
    await expect(page.getByTestId('render-note-mount').getByTestId('tsx-output')).toContainText(
      'TSX AUDIT OK',
      { timeout: 20_000 }
    )
  })

  test('J09 Render Note: empty preview and compile-error preview states', async ({ page }) => {
    test.slow()
    const renderTitle = uniqueTitle('Audit Render States')
    await createPageViaDialog(page, renderTitle, 'render')
    await openViaFinder(page, renderTitle)
    await expect(page.getByTestId('render-note-workspace')).toBeVisible({ timeout: 20_000 })

    // ADR-048: enabled by default with no source — the preview says so.
    // Toggling rendering off offers the call-to-action; enabling again
    // returns to the empty preview.
    await expect(page.getByTestId('render-note-empty-preview')).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('render-active-content-badge').click()
    await page.getByTestId('render-active-content-badge-render').click()
    await expect(page.getByTestId('render-note-disabled-cta')).toBeVisible()
    await page
      .getByTestId('render-note-disabled-cta')
      .getByRole('button', { name: 'Enable rendering' })
      .click()
    await expect(page.getByTestId('render-note-empty-preview')).toBeVisible({ timeout: 15_000 })

    // A source that cannot compile reports the error in the preview pane and
    // renders no duplicate disabled placeholder underneath it.
    await page.getByTestId('render-view-toggle').click()
    const editor = page.getByTestId('render-note-source-editor').locator('.cm-content').first()
    await editor.click()
    await page.keyboard.press('Control+a')
    await page.keyboard.insertText('const broken = (')
    await expect(page.getByTestId('render-note-compile-error')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('render-frame')).toHaveCount(0)
  })
})
