import { type APIRequestContext, expect, type Locator, type Page, test } from '@playwright/test'
import { waitForRow } from './utils/row-visibility.js'

/**
 * Phase T1 (ADR-037): user-defined templates in the real UI.
 *
 * A Markdown page marked as a template (via API PATCH, and via the tree
 * context menu) appears in the new-page dialog's "Your templates" group for
 * its type; creating from it copies its stored content verbatim. The built-in
 * rich presets keep working alongside.
 */

const PREFIX = 'PageTemplates'
let seq = 0

function uniqueTitle(caseName: string): string {
  seq += 1
  return `${PREFIX}-${caseName}-${Date.now()}-${seq}`
}

const TEMPLATE_MARKDOWN = '# T1 template heading\n\nT1 template body marker text.'
const TEMPLATE_CONTENT = JSON.stringify({ version: 1, markdown: TEMPLATE_MARKDOWN })

interface ApiPage {
  id: string
  title: string
  content: string
  pageType: string
  version: number
  isTemplate: boolean
  isSnippet: boolean
}

async function createMarkdownPage(request: APIRequestContext, title: string): Promise<ApiPage> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'markdown', content: TEMPLATE_CONTENT }
  })
  expect(res.status(), `POST /api/pages (${title})`).toBe(201)
  const body = (await res.json()) as { page: ApiPage }
  return body.page
}

async function markAsTemplate(request: APIRequestContext, page: ApiPage): Promise<ApiPage> {
  const res = await request.patch(`/api/pages/${page.id}`, {
    data: { version: page.version, isTemplate: true }
  })
  expect(res.status(), `PATCH isTemplate (${page.id})`).toBe(200)
  const body = (await res.json()) as { page: ApiPage }
  return body.page
}

async function getPage(request: APIRequestContext, id: string): Promise<ApiPage> {
  const res = await request.get(`/api/pages/${id}`)
  expect(res.ok()).toBe(true)
  const body = (await res.json()) as { page: ApiPage }
  return body.page
}

async function findPageByTitle(request: APIRequestContext, title: string): Promise<ApiPage | null> {
  const res = await request.get(`/api/pages?q=${encodeURIComponent(title)}&limit=100`)
  expect(res.ok()).toBe(true)
  const body = (await res.json()) as { pages: Array<{ id: string; title: string }> }
  const match = body.pages.find((p) => p.title === title)
  return match ? getPage(request, match.id) : null
}

async function openDialog(page: Page): Promise<Locator> {
  await page.goto('/')
  await page.locator('[aria-label="New page"]').first().click()
  const dialog = page.getByRole('dialog')
  await expect(dialog).toBeVisible()
  return dialog
}

test.afterEach(async ({ request }) => {
  const res = await request.get(`/api/pages?q=${PREFIX}&limit=100`)
  const body = (await res.json()) as { pages: Array<{ id: string; title: string }> }
  for (const p of body.pages) {
    if (p.title.startsWith(PREFIX)) await request.delete(`/api/pages/${p.id}`)
  }
})

test.describe('User-defined templates', () => {
  test('creating from an API-marked Markdown template copies its content verbatim', async ({
    page,
    request
  }) => {
    test.setTimeout(120_000)
    const template = await markAsTemplate(
      request,
      await createMarkdownPage(request, uniqueTitle('Source'))
    )
    expect(template.isTemplate).toBe(true)

    const dialog = await openDialog(page)
    await dialog.getByRole('radio', { name: 'Markdown Note' }).check()
    const userTemplate = dialog.getByTestId(`new-page-user-template-${template.id}`)
    await expect(userTemplate).toBeVisible()
    await userTemplate.click()
    await expect(userTemplate).toHaveAttribute('aria-pressed', 'true')

    const newTitle = uniqueTitle('FromTemplate')
    await dialog.getByLabel('Title').fill(newTitle)
    await dialog.getByRole('button', { name: 'Create' }).click()
    await expect(dialog).toBeHidden()

    await expect
      .poll(async () => (await findPageByTitle(request, newTitle))?.id ?? null, {
        timeout: 10_000,
        message: 'the page created from the template must exist'
      })
      .not.toBeNull()

    const created = await findPageByTitle(request, newTitle)
    expect(created).not.toBeNull()
    if (!created) throw new Error('created page missing after poll')
    expect(created.pageType).toBe('markdown')
    expect(created.content).toBe(TEMPLATE_CONTENT)
    // The copy is an ordinary page, not itself a template.
    expect(created.isTemplate).toBe(false)
  })

  test('tree context menu marks a page as template and the row shows the badge', async ({
    page,
    request
  }) => {
    test.setTimeout(120_000)
    const source = await createMarkdownPage(request, uniqueTitle('MenuSource'))
    expect(source.isTemplate).toBe(false)

    await page.goto('/')
    await page.getByTestId('page-tree').waitFor()
    await waitForRow(page, source.id)

    const row = page.locator(`[role="treeitem"][data-page-id="${source.id}"]`)
    await row.click({ button: 'right' })
    await expect(page.getByTestId('tree-context-menu')).toBeVisible()
    await page.getByRole('menuitem', { name: 'Mark as template' }).click()

    await expect
      .poll(async () => (await getPage(request, source.id)).isTemplate, {
        timeout: 10_000,
        message: 'the context-menu toggle must persist isTemplate'
      })
      .toBe(true)

    // The tree row re-renders from the merged server page and shows the badge.
    await expect(row.getByTestId('tree-template-badge')).toBeVisible()
  })

  test('built-in rich preset still creates a page (regression)', async ({ page, request }) => {
    test.setTimeout(120_000)
    const dialog = await openDialog(page)
    // Rich is the default type; pick the built-in Subject preset.
    await dialog.getByTestId('new-page-template-subject').click()

    const title = uniqueTitle('BuiltIn')
    await dialog.getByLabel('Title').fill(title)
    await dialog.getByRole('button', { name: 'Create' }).click()
    await expect(dialog).toBeHidden()

    await expect
      .poll(async () => (await findPageByTitle(request, title))?.id ?? null, {
        timeout: 10_000,
        message: 'the built-in preset page must exist'
      })
      .not.toBeNull()

    const created = await findPageByTitle(request, title)
    expect(created).not.toBeNull()
    if (!created) throw new Error('built-in preset page missing after poll')
    expect(created.pageType).toBe('rich')
    expect(created.content.length).toBeGreaterThan(0)
    expect(created.isTemplate).toBe(false)
  })
})
