import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * Homogeneous toolbar: every CodeMirror surface publishes the same
 * source-editor bar (history + IDE group) into the one shared shell, in both
 * Edit and Preview. Markdown publishes its formatting bar the same way.
 *
 * Previously HTML was trimmed to Refresh only, Code had a stripped 5-command
 * adapter, Render published empty capabilities, and Markdown/Code unmounted
 * their editor in Preview — leaving a full-looking bar whose commands acted
 * on no view. These tests pin the unified contract per surface.
 */

const WIDE = { width: 1600, height: 900 }

const IDE_CONTROLS = [
  'ide-find',
  'ide-replace',
  'ide-format',
  'ide-comment',
  'ide-indent',
  'ide-outdent',
  'ide-fold-all',
  'ide-unfold-all',
  'ide-word-wrap',
  'ide-font-decrease',
  'ide-font-reset',
  'ide-font-increase',
  'ide-save-now'
] as const

let seq = 0

async function seedPage(
  request: APIRequestContext,
  pageType: string,
  content: string
): Promise<string> {
  seq += 1
  const title = `Homogeneous ${Date.now()}-${seq}`
  const res = await request.post('/api/pages', { data: { title, pageType, content } })
  expect(res.status(), 'seed page should be created').toBe(201)
  const body = (await res.json()) as { page?: { id: string }; id?: string }
  const id = body.page?.id ?? body.id
  if (!id) throw new Error('the created page had no id')
  return id
}

async function openById(page: Page, id: string): Promise<void> {
  await page.goto(`/?page=${id}`)
}

test.describe('homogeneous toolbar on every CodeMirror surface', () => {
  test('Code Note: IDE bar in Edit and in Preview, editor mounted-hidden in Preview', async ({
    page,
    request
  }) => {
    await page.setViewportSize(WIDE)
    const id = await seedPage(
      request,
      'code',
      JSON.stringify({ version: 1, language: 'javascript', source: 'const x = 1\n' })
    )
    await openById(page, id)
    await expect(page.getByTestId('code-note-workspace')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('code-editor-javascript')).toBeVisible()
    for (const controlId of IDE_CONTROLS) {
      await expect(page.getByTestId(controlId), `${controlId} in Edit`).toBeVisible()
    }

    await page.getByTestId('code-note-view-toggle').click()
    await expect(page.getByTestId('code-note-preview')).toBeVisible()
    await expect(page.getByTestId('code-editor-javascript')).toBeHidden()
    for (const controlId of IDE_CONTROLS) {
      await expect(page.getByTestId(controlId), `${controlId} in Preview`).toBeVisible()
    }

    // Back to Edit: the hidden editor must recover measurement and accept
    // typing (CodeMirror re-measures on visibility return).
    await page.getByTestId('code-note-view-toggle').click()
    const editorContent = page.locator('[data-testid="code-editor-javascript"] .cm-content')
    await expect(editorContent).toBeVisible()
    await editorContent.click()
    await page.keyboard.press('End')
    await page.keyboard.type('\nconst recovered = true')
    await expect(editorContent).toContainText('const recovered = true')
  })

  test('Render Note: IDE bar in Preview (default) and in Edit', async ({ page, request }) => {
    await page.setViewportSize(WIDE)
    const id = await seedPage(
      request,
      'render',
      JSON.stringify({
        version: 2,
        source: 'export default function App() { return <div>hi</div> }',
        mode: 'component',
        enabled: false,
        language: 'jsx'
      })
    )
    await openById(page, id)
    await expect(page.getByTestId('render-note-workspace')).toBeVisible({ timeout: 20_000 })
    // Preview first: editor hidden but mounted, IDE bar already present.
    await expect(page.getByTestId('render-note-preview')).toBeVisible()
    await expect(page.getByTestId('render-note-source-editor')).toBeHidden()
    await expect(page.getByTestId('render-view-toggle')).toBeVisible()
    for (const controlId of IDE_CONTROLS) {
      await expect(page.getByTestId(controlId), `${controlId} in Preview`).toBeVisible()
    }

    await page.getByTestId('render-view-toggle').click()
    await expect(page.getByTestId('render-note-source-editor')).toBeVisible()
    for (const controlId of IDE_CONTROLS) {
      await expect(page.getByTestId(controlId), `${controlId} in Edit`).toBeVisible()
    }
  })

  test('Markdown: formatting bar live in Preview, editor mounted-hidden', async ({
    page,
    request
  }) => {
    await page.setViewportSize(WIDE)
    const id = await seedPage(
      request,
      'markdown',
      JSON.stringify({ version: 1, markdown: '# Title\n\nSome text.' })
    )
    await openById(page, id)
    await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
    // Preview is the default: rendered page visible, editor mounted but hidden,
    // and the formatting bar is present rather than dead.
    await expect(page.getByTestId('markdown-rendered')).toBeVisible()
    await expect(page.getByTestId('code-editor-markdown')).toBeHidden()
    const bar = page.getByRole('toolbar')
    await expect(bar.getByRole('button', { name: 'Bold' })).toBeVisible()

    await page.getByTestId('markdown-view-toggle').click()
    await expect(page.getByTestId('code-editor-markdown')).toBeVisible()
    // Edit is a side-by-side split now (F4): the preview stays visible beside
    // the source, so the toolbar must remain live in both modes.
    await expect(page.getByTestId('markdown-rendered')).toBeVisible()
    await expect(bar.getByRole('button', { name: 'Bold' })).toBeVisible()
  })

  test('File Note: shared row above title carries the ebar slot + ••• (ADR-053)', async ({
    page,
    request
  }) => {
    await page.setViewportSize(WIDE)
    // An empty File Note has no document yet: the shared row still renders
    // at the fixed height with an empty ebar slot and the ••• menu, in the
    // same tabs → toolbar → title position as every other page type. The
    // full editable-bar assertions live in file-note-edit.pwspec.ts.
    const id = await seedPage(request, 'file', '')
    await openById(page, id)
    await expect(page.getByTestId('file-note-workspace')).toBeVisible({ timeout: 20_000 })
    const row = page.getByTestId('file-toolbar-row')
    await expect(row).toBeVisible()
    // Empty slot: attached and flexing to the row width, but zero-height
    // until an editable document's bar relocates into it.
    await expect(row.getByTestId('file-note-ebar-slot')).toBeAttached()
    await expect(row.getByTestId('file-note-more-menu')).toBeVisible()
    await expect(row.locator('.de-ebar')).toHaveCount(0)
    await expect(page.getByTestId('rich-toolbar-row')).toHaveCount(0)
    const boxY = async (testid: string): Promise<number> => {
      const box = await page.getByTestId(testid).boundingBox()
      expect(box, `${testid} must have a box`).not.toBeNull()
      return box?.y ?? -1
    }
    expect(await boxY('tab-strip')).toBeLessThan(await boxY('file-toolbar-row'))
    expect(await boxY('file-toolbar-row')).toBeLessThan(await boxY('editor-title'))
    expect((await row.boundingBox())?.height).toBe(40)
  })

  test('Render Note: a format failure surfaces in the global status bar', async ({
    page,
    request
  }) => {
    await page.setViewportSize(WIDE)
    const id = await seedPage(
      request,
      'render',
      JSON.stringify({
        version: 2,
        source: 'const broken = (',
        mode: 'component',
        enabled: false,
        language: 'jsx'
      })
    )
    await openById(page, id)
    await expect(page.getByTestId('render-note-workspace')).toBeVisible({ timeout: 20_000 })
    await page.getByTestId('render-view-toggle').click()
    await expect(page.getByTestId('render-note-source-editor')).toBeVisible()

    // Prettier cannot parse the broken source: the failure is reported in
    // the global status bar (the Code/HTML seam), not as an in-pane alert,
    // and the source is left untouched.
    await page.getByTestId('ide-format').click()
    await expect(page.getByTestId('status-format-error')).toBeVisible({ timeout: 15_000 })
    await expect(page.getByTestId('render-format-error')).toHaveCount(0)
    await expect(page.getByTestId('render-note-source-editor')).toContainText('const broken = (')
  })
})
