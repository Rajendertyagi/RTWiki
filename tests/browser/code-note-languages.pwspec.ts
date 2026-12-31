import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { expectAllTokensColoured } from './utils/token-colours.js'

/**
 * Code Notes in every language of CODE_LANGUAGES get a real editing grammar
 * through the lazy loader, and JSON additionally gets live syntax linting.
 */

async function seedCodeNote(
  request: APIRequestContext,
  title: string,
  language: string,
  source: string
): Promise<void> {
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'code',
      content: JSON.stringify({ version: 1, language, source })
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

test.describe('Code Note language grammars', () => {
  test('JSON gets grammar colours and live syntax-error underlines', async ({ page, request }) => {
    const title = `LangJson ${Date.now()}`
    await seedCodeNote(request, title, 'json', '{\n  "a": 1,\n  "b": [2, 3,],\n}\n')
    await openPage(page, title)

    await expect(page.getByTestId('code-editor-json')).toBeVisible()
    await expectAllTokensColoured(page, 'code-editor-json', 'JSON editor')
    // A trailing comma is invalid JSON, so the parser linter marks it.
    await expect(page.locator('.cm-lint-marker-error')).toHaveCount(1)
  })

  test('Python is highlighted through the legacy mode', async ({ page, request }) => {
    const title = `LangPython ${Date.now()}`
    await seedCodeNote(request, title, 'python', 'def add(a, b):\n    return a + b\n')
    await openPage(page, title)

    await expect(page.getByTestId('code-editor-python')).toBeVisible()
    await expectAllTokensColoured(page, 'code-editor-python', 'Python editor')
    await expect(page.locator('[data-testid="code-editor-python"] .tok-keyword')).not.toHaveCount(0)
  })

  test('YAML is highlighted through the legacy mode', async ({ page, request }) => {
    const title = `LangYaml ${Date.now()}`
    await seedCodeNote(request, title, 'yaml', 'name: value\nlist:\n  - one\n  - two\n')
    await openPage(page, title)

    await expect(page.getByTestId('code-editor-yaml')).toBeVisible()
    await expectAllTokensColoured(page, 'code-editor-yaml', 'YAML editor')
  })

  test('a wrongly-labelled JSON note is detected as JavaScript and saved', async ({
    page,
    request
  }) => {
    const title = `LangDetect ${Date.now()}`
    await seedCodeNote(
      request,
      title,
      'json',
      "import React from 'react'\nexport default function App() { return <div>hi</div> }"
    )
    await openPage(page, title)

    await expect(page.getByTestId('code-editor-javascript')).toBeVisible({ timeout: 15_000 })
    // The corrected language rides the normal autosave.
    await expect
      .poll(
        async () => {
          const res = await request.get(`/api/pages?q=${encodeURIComponent(title)}&limit=100`)
          const list = (await res.json()) as {
            pages: Array<{ id: string; title: string }>
          }
          const match = list.pages.find((p) => p.title === title)
          if (!match) return ''
          const detailRes = await request.get(`/api/pages/${match.id}`)
          if (!detailRes.ok()) return ''
          const detail = (await detailRes.json()) as { page?: { content?: string } }
          return detail.page?.content ?? ''
        },
        { timeout: 20_000 }
      )
      .toContain('"language":"javascript"')
  })
})
