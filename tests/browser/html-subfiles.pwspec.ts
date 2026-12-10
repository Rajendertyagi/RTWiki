import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { purgeUntitledPages } from './utils/cleanup.js'
import { waitForRow } from './utils/row-visibility.js'

let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedHtmlPage(
  request: APIRequestContext,
  title: string,
  content: Record<string, unknown>
): Promise<void> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'html', content: JSON.stringify({ version: 3, ...content }) }
  })
  expect(res.status()).toBe(201)
}

async function openTree(page: Page): Promise<void> {
  await page.goto('/')
  await page.getByTestId('page-tree').waitFor()
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function pageRow(page: Page, title: string) {
  const pattern = new RegExp(`^${escapeRegExp(title)}`)
  return page.locator('[role="treeitem"]').filter({ hasText: pattern }).first()
}

test.describe('HTML single-document workspace', () => {
  test.beforeAll(async ({ request }) => {
    await purgeUntitledPages(request)
  })

  test('an HTML page is one tree row with editor and preview together, no subfiles', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('HTML One Row')
    await seedHtmlPage(request, title, {
      html: '<style>p { color: red; }</style><p id="view-marker">rendered</p><script>console.log(1)</script>',
      jsEnabled: false
    })
    await openTree(page)
    const res = await request.get('/api/pages')
    const list = (await res.json()) as { pages: Array<{ id: string; title: string }> }
    const id = list.pages.find((p) => p.title === title)?.id
    if (!id) throw new Error('page not found')
    await waitForRow(page, id)
    await expect(page.locator('[role="treeitem"][data-subfile-id]')).toHaveCount(0)
    await pageRow(page, title).click()
    await expect(page.locator('[data-testid="html-editor-workspace"]')).toBeVisible()
    await page.getByTestId('html-view-toggle').click()
    await expect(page.locator('[data-testid="code-editor-html"]')).toBeVisible()
    await expect(page.locator('[data-testid="html-preview-pane"]')).toBeVisible()
    // CSS and JS are part of the one document — no switcher, no subfile editors.
    await expect(page.locator('[data-testid^="html-field-"]')).toHaveCount(0)
    await expect(page.locator('[data-testid="code-editor-html"] .cm-content')).toContainText(
      'color: red'
    )
    await expect(page.locator('[data-testid="code-editor-html"] .cm-content')).toContainText(
      'console.log(1)'
    )
  })
})
