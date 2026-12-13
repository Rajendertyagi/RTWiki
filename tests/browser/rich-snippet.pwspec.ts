import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * `/snippet` menu in the Rich editor (plan F2 / T3).
 *
 * ## Why this is a browser test
 *
 * `listRichSnippets` is unit-tested headlessly. What is not decidable
 * without a browser is the wired path: a page marked `isSnippet` through
 * the API must reach the Rich editor's `linkablePages`, typing `/snippet`
 * in the real BlockNote editor must raise the snippet menu (taking over
 * from the `/` slash menu by longest-trigger precedence), and picking an
 * option must insert a copy of the snippet's blocks into the live
 * document, with the trigger text cleared.
 */

let seq = 0

interface ApiPage {
  id: string
  version: number
  isSnippet: boolean
}

async function seedRichPage(
  request: APIRequestContext,
  title: string,
  blocks: Array<Record<string, unknown>>
): Promise<ApiPage> {
  const res = await request.post('/api/pages', {
    data: { title, pageType: 'rich', content: JSON.stringify(blocks) }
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

function paragraph(text: string): Record<string, unknown> {
  return { type: 'paragraph', content: [{ type: 'text', text, styles: {} }] }
}

/** Opens a Rich page with a live caret at the end of the document. */
async function openRichNote(page: Page, id: string): Promise<void> {
  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 20_000 })
  await expect(page.locator('.bn-editor.ProseMirror')).toBeVisible({ timeout: 20_000 })
  await page.locator('.bn-editor.ProseMirror').click()
  await page.keyboard.press('Control+End')
}

test('typing /snippet offers the marked rich snippet and inserts its blocks', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const snippetTitle = `RichSnippet ${stamp}`
  const bodyMarker = `Inserted rich snippet body ${stamp}`
  const snippet = await markAsSnippet(
    request,
    await seedRichPage(request, snippetTitle, [
      paragraph(`Snippet heading ${stamp}`),
      paragraph(`${bodyMarker}.`)
    ])
  )
  expect(snippet.isSnippet).toBe(true)
  const host = await seedRichPage(request, `RichSnippetHost ${stamp}`, [paragraph('Host start.')])

  await openRichNote(page, host.id)
  await page.keyboard.type(`/snippet RichSnippet ${stamp}`)

  // Filtered by title: the `/` slash menu's popover element also exists in
  // the DOM (hidden) while the `/snippet` menu is up, so the bare class
  // locator would strict-mode-violate on the pair.
  const menu = page.locator('.bn-suggestion-menu').filter({ hasText: snippetTitle })
  await expect(menu).toBeVisible({ timeout: 10_000 })
  await expect(menu).toContainText(snippetTitle)

  // Enter picks the highlighted (first) item — the connect-find spec's
  // precedent for the `[[` picker, which shares this menu machinery.
  await page.keyboard.press('Enter')
  await expect(menu).toHaveCount(0)

  // The snippet's blocks land in the host document, and the `/snippet ...`
  // trigger text is gone (BlockNote clears it before the item runs).
  const editable = page.locator('.bn-editor.ProseMirror')
  await expect(editable).toContainText(bodyMarker)
  await expect(editable).toContainText(`Snippet heading ${stamp}`)
  await expect(editable).not.toContainText('/snippet')
})
