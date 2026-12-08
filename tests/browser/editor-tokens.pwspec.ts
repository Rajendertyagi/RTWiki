import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { expectAllTokensColoured } from './utils/token-colours.js'

/**
 * Every syntax token class the grammars emit must actually be coloured.
 *
 * This is the regression test for the CSS-modules scoping bug measured in
 * Phase 1: `classHighlighter` emits plain global classes (`tok-keyword`, …),
 * and inside a CSS module `.host .tok-keyword` hashed BOTH names, so no token
 * rule matched and every editor rendered in the base text colour.
 */

async function seedHtmlPage(request: APIRequestContext, title: string): Promise<void> {
  const html = [
    '<h1 id="h" class="head">Heading</h1>',
    '<p class="para" data-role="body">Text <em>em</em> <strong>strong</strong></p>',
    '<style>h1 { color: teal; }</style>',
    '<script>const n = 42; function add(a, b) { return a + b + n }</script>'
  ].join('\n')
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'html',
      content: JSON.stringify({ version: 3, html, jsEnabled: true })
    }
  })
  expect(res.status()).toBe(201)
}

async function seedMarkdownPage(request: APIRequestContext, title: string): Promise<void> {
  const markdown = '# Title\n\nSome **bold** and `code`.\n\n```js\nconst x = 1\n```\n'
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'markdown',
      content: JSON.stringify({ version: 1, markdown })
    }
  })
  expect(res.status()).toBe(201)
}

async function openPage(page: Page, title: string): Promise<void> {
  await page.goto('/')
  await page.evaluate(() => sessionStorage.clear())
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
}

test.describe('editor token colours', () => {
  let originalScheme = 'auto'

  test.beforeAll(async ({ request }) => {
    const res = await request.get('/api/settings/appearance')
    originalScheme = ((await res.json()) as { colorScheme?: string }).colorScheme ?? 'auto'
  })

  test.beforeEach(async ({ page, request }) => {
    // Start in a known scheme; the assertions run in both.
    await request.put('/api/settings/appearance', { data: { colorScheme: 'light' } })
    await page.goto('/')
  })

  test.afterAll(async ({ request }) => {
    await request.put('/api/settings/appearance', { data: { colorScheme: originalScheme } })
  })

  for (const scheme of ['light', 'dark'] as const) {
    test(`HTML editor tokens are coloured in ${scheme}`, async ({ page, request }) => {
      await request.put('/api/settings/appearance', { data: { colorScheme: scheme } })
      const title = `TokHtml ${scheme} ${Date.now()}`
      await seedHtmlPage(request, title)
      await openPage(page, title)
      await page.getByTestId('html-view-toggle').click()
      await expect(page.getByTestId('code-editor-html')).toBeVisible()
      await expectAllTokensColoured(page, 'code-editor-html', `HTML ${scheme}`)
    })

    test(`Markdown editor tokens are coloured in ${scheme}`, async ({ page, request }) => {
      await request.put('/api/settings/appearance', { data: { colorScheme: scheme } })
      const title = `TokMd ${scheme} ${Date.now()}`
      await seedMarkdownPage(request, title)
      await openPage(page, title)
      await page.getByTestId('markdown-edit-button').click()
      await expect(page.locator('[data-testid="markdown-workspace"] .cm-content')).toBeVisible()
      await expectAllTokensColoured(page, 'code-editor-markdown', `Markdown ${scheme}`)
    })
  }
})
