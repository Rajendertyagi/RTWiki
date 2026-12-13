import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * `/snippet` completion in the Markdown editor (plan F2 / T2).
 *
 * ## Why this is a browser test
 *
 * The completion source and `listTextSnippets` are unit-tested headlessly.
 * What is not decidable without a browser is the wired path: a page marked
 * `isSnippet` through the API must reach the Markdown workspace's
 * `linkablePages`, typing `/snippet <prefix>` in the real CodeMirror view
 * must raise the completion popup offering it (with its frontmatter
 * `description:` as the option detail), accepting the option must insert
 * the snippet's Markdown source into the live document, and the preview
 * must render the inserted source.
 */

let seq = 0

interface ApiPage {
  id: string
  version: number
  isSnippet: boolean
}

async function seedMarkdownPage(
  request: APIRequestContext,
  title: string,
  markdown: string
): Promise<ApiPage> {
  const res = await request.post('/api/pages', {
    // The envelope, not raw text: a Markdown page's stored content is
    // `{ version, markdown }`, and the API answers 400 for anything else.
    data: { title, pageType: 'markdown', content: JSON.stringify({ version: 1, markdown }) }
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

/** Opens a Markdown page in Edit mode with a live caret. */
async function openMarkdownNoteInEdit(page: Page, id: string): Promise<void> {
  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.locator('.cm-content')).toBeVisible({ timeout: 20_000 })
  await page.waitForTimeout(300)
}

/**
 * The document text, read from the live CodeMirror instance.
 *
 * Joins the `.cm-line` divs with `\n`: a bare `textContent` would concatenate
 * lines without their breaks.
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

test('typing /snippet offers the marked snippet, inserts its source, and the preview renders it', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const snippetTitle = `MdSnippet ${stamp}`
  const bodyMarker = `Inserted snippet body ${stamp}`
  const snippetMarkdown = [
    '---',
    'description: "T2 browser snippet"',
    '---',
    '',
    `# Snippet heading ${stamp}`,
    '',
    `${bodyMarker}.`,
    ''
  ].join('\n')
  const snippet = await markAsSnippet(
    request,
    await seedMarkdownPage(request, snippetTitle, snippetMarkdown)
  )
  expect(snippet.isSnippet).toBe(true)
  const host = await seedMarkdownPage(request, `MdSnippetHost ${stamp}`, 'Host start. ')

  await openMarkdownNoteInEdit(page, host.id)
  await page.locator('.cm-content').click()
  await page.keyboard.press('End')
  await page.keyboard.type(`/snippet MdSnippet ${stamp}`)

  const popup = page.locator('.cm-tooltip-autocomplete')
  await expect(popup).toBeVisible()
  await expect(popup).toContainText(snippetTitle)
  // The frontmatter `description:` rides along as the option detail.
  await expect(popup).toContainText('T2 browser snippet')
  // Accept the snippet's option. CodeMirror renders options as
  // `li[role="option"]` with no class, and its Enter-to-accept refuses
  // within `interactionDelay` of the popup opening, so the click is the
  // reliable path here (the markdown-note-link spec's precedent). The
  // accessible name is label + detail, so the title matches as a substring.
  await popup.getByRole('option', { name: snippetTitle }).click()

  // The snippet's Markdown source lands in the host document, replacing the
  // whole `/snippet ...` trigger span.
  await expect.poll(() => docText(page)).toContain(bodyMarker)
  await expect.poll(() => docText(page)).not.toContain('/snippet')

  // Preview renders the inserted source.
  await page.getByTestId('markdown-view-toggle').click()
  const preview = page.getByTestId('markdown-rendered')
  await expect(preview).toContainText(bodyMarker)
  await expect(preview).toContainText(`Snippet heading ${stamp}`)
})
