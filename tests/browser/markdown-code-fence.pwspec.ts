import { expect, test } from '@playwright/test'
import { expectAllTokensColoured } from './utils/token-colours.js'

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
