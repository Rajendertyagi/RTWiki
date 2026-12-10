import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { expectAllTokensColoured } from './utils/token-colours.js'

let seq = 0

/** Seeds a Markdown page and opens it in Edit mode with a live caret. */
async function openMarkdownNote(
  page: Page,
  request: APIRequestContext,
  markdown: string
): Promise<void> {
  seq += 1
  const title = `FenceCompletionProbe ${Date.now()}-${seq}`
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'markdown', content: JSON.stringify({ version: 1, markdown }) }
  })
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page?: { id: string }; id?: string }
  const id = body.page?.id ?? body.id
  if (!id) throw new Error('the created page had no id')
  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.locator('.cm-content')).toBeVisible({ timeout: 20_000 })
  await page.waitForTimeout(300)
}

/**
 * Fenced code blocks in Markdown Edit mode use the same lazy grammar
 * catalogue as Code Notes (no @codemirror/language-data).
 */
test('a Python fence in Markdown Edit mode is highlighted', async ({ page, request }) => {
  const title = `MdFence ${Date.now()}`
  const markdown = [
    '# Fence test',
    '',
    '```python',
    'def add(a, b):',
    '    return a + b',
    '```',
    '',
    '```jsx',
    'const App = () => <div className="card">hi</div>',
    '```',
    ''
  ].join('\n')
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'markdown',
      content: JSON.stringify({ version: 1, markdown })
    }
  })
  expect(res.status()).toBe(201)

  await page.goto('/')
  await page.evaluate(() => sessionStorage.clear())
  await page.goto('/')
  await page.getByRole('button', { name: `Open ${title}`, exact: true }).click()
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.locator('[data-testid="markdown-workspace"] .cm-content')).toBeVisible()

  await expectAllTokensColoured(page, 'code-editor-markdown', 'Markdown fence')
  await expect(
    page.locator('[data-testid="code-editor-markdown"] .tok-keyword').first()
  ).toBeVisible()
  // The JSX fence is parsed with the JSX grammar, so the element name is a token.
  await expect(
    page
      .locator(
        '[data-testid="code-editor-markdown"] .tok-typeName, [data-testid="code-editor-markdown"] .tok-tagName'
      )
      .first()
  ).toBeVisible()
})

/**
 * Fence-language completion (plan F3 / M1b): typing an opening fence's info
 * string offers fence languages; anywhere else — the fence body, or prose
 * after the closing fence — it offers nothing.
 */
test.describe('Markdown fence language completion', () => {
  test('typing an opening fence info string offers javascript', async ({ page, request }) => {
    await openMarkdownNote(page, request, '')
    await page.locator('.cm-content').click()
    await page.keyboard.type('```jav')
    const popup = page.locator('.cm-tooltip-autocomplete')
    await expect(popup).toBeVisible()
    await expect(popup).toContainText('javascript')
  })

  test('no popup for body text after a closing fence', async ({ page, request }) => {
    await openMarkdownNote(page, request, '```js\ncode\n```\n')
    await page.locator('.cm-content').click()
    // Caret after the closing fence, on the empty line that follows it.
    await page.keyboard.press('Control+End')
    await page.keyboard.type('jav')
    // Give any completion source its chance to appear before asserting none did.
    await page.waitForTimeout(500)
    await expect(page.locator('.cm-tooltip-autocomplete')).toBeHidden()
  })

  test('no popup inside the fence body', async ({ page, request }) => {
    await openMarkdownNote(page, request, '```js\ncode\n```\n')
    await page.locator('.cm-content').click()
    await page.keyboard.press('Control+Home')
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('End')
    await page.keyboard.type('jav')
    await page.waitForTimeout(500)
    await expect(page.locator('.cm-tooltip-autocomplete')).toBeHidden()
  })
})
