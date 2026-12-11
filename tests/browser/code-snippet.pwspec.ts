import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * `/snippet` completion in the Code editor (plan F2 / T3).
 *
 * ## Why this is a browser test
 *
 * The completion source and `listTextSnippets` are unit-tested headlessly.
 * What is not decidable without a browser is the wired path: a page marked
 * `isSnippet` through the API must reach the Code workspace's
 * `linkablePages`, typing `/snippet <prefix>` in the real CodeMirror view
 * must raise the completion popup offering it, and accepting the option
 * must insert the snippet's source into the live document. This also
 * proves the extension registration itself: the snippet source is
 * installed through `autocompletion({ override })` with delegation to the
 * language's own sources, so a broken registration (or a config-facet
 * conflict with the editor's base `autocompletion()`) shows up here as a
 * popup that never appears.
 */

let seq = 0

interface ApiPage {
  id: string
  version: number
  isSnippet: boolean
}

async function seedCodePage(
  request: APIRequestContext,
  title: string,
  source: string
): Promise<ApiPage> {
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'code',
      content: JSON.stringify({ version: 1, language: 'javascript', source })
    }
  })
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page: ApiPage }
  return body.page
}

async function markAsSnippet(request: APIRequestContext, page: ApiPage): Promise<ApiPage> {
  const res = await request.patch(`/api/pages/${page.id}`, {
    data: { version: page.version, isSnippet: true }
  })
  expect(res.status(), `PATCH isSnippet (${page.id})`).toBe(200)
  const body = (await res.json()) as { page: ApiPage }
  return body.page
}

/** Opens a Code page with a live caret at the end of the document. */
async function openCodeNote(page: Page, id: string): Promise<void> {
  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('code-note-workspace')).toBeVisible({ timeout: 20_000 })
  await expect(page.locator('.cm-content')).toBeVisible({ timeout: 20_000 })
  await page.locator('.cm-content').click()
  await page.keyboard.press('Control+End')
}

/**
 * The document text, read from the live CodeMirror instance.
 *
 * Joins the `.cm-line` divs with `\n`: a bare `textContent` would
 * concatenate lines without their breaks.
 */
async function docText(page: Page): Promise<string> {
  return page.evaluate(() => {
    const content = document.querySelector('.cm-content') as HTMLElement | null
    const lines = content?.querySelectorAll('.cm-line')
    if (!lines) return ''
    return Array.from(lines)
      .map((line) => line.textContent ?? '')
      .join('\n')
  })
}

test('typing /snippet offers the marked code snippet and inserts its source', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const snippetTitle = `CodeSnippet ${stamp}`
  const marker = `code-snippet-${stamp}`
  const snippetSource = `const t3SnippetMarker = "${marker}"\n`
  const snippet = await markAsSnippet(
    request,
    await seedCodePage(request, snippetTitle, snippetSource)
  )
  expect(snippet.isSnippet).toBe(true)
  const host = await seedCodePage(request, `CodeSnippetHost ${stamp}`, 'const host = 1\n')

  await openCodeNote(page, host.id)
  await page.keyboard.type(`/snippet CodeSnippet ${stamp}`)

  const popup = page.locator('.cm-tooltip-autocomplete')
  await expect(popup).toBeVisible({ timeout: 10_000 })
  await expect(popup).toContainText(snippetTitle)
  // Accept the snippet's option by click — the markdown-snippet spec's
  // precedent: CodeMirror renders options as `li[role="option"]`, and its
  // Enter-to-accept refuses within `interactionDelay` of the popup opening.
  await popup.getByRole('option', { name: snippetTitle }).click()

  // The snippet's source lands in the host document, replacing the whole
  // `/snippet ...` trigger span.
  await expect.poll(() => docText(page)).toContain(marker)
  await expect.poll(() => docText(page)).not.toContain('/snippet')
})
