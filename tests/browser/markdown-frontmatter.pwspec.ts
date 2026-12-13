import { type APIRequestContext, expect, test } from '@playwright/test'

/**
 * Frontmatter properties panel in the Markdown editor (plan M7c1 / F3 C1).
 *
 * ## Why this is a browser test
 *
 * The splitter, parsers and renderer agreement are unit-tested headlessly.
 * What is not decidable without a browser is the wired path: the workspace
 * must lazy-load the YAML parser only because a fence is present, render
 * the read-only panel above the document (not over the sidebar), resolve a
 * `[[uuid]]` property value to the target page's title through the real
 * `linkablePages` list, and navigate on click through `onOpenPage`.
 */

let seq = 0

async function seedMarkdownPage(
  request: APIRequestContext,
  title: string,
  markdown: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    // The envelope, not raw text: a Markdown page's stored content is
    // `{ version, markdown }`, and the API answers 400 for anything else.
    data: { title, pageType: 'markdown', content: JSON.stringify({ version: 1, markdown }) }
  })
  expect(res.status()).toBe(201)
  const body = (await res.json()) as { page?: { id: string }; id?: string }
  const id = body.page?.id ?? body.id
  if (!id) throw new Error('the created page had no id')
  return id
}

test('frontmatter shows a read-only properties panel and its [[uuid]] value navigates', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const targetTitle = `FmTarget ${stamp}`
  const targetId = await seedMarkdownPage(request, targetTitle, '# Target\n')
  const hostId = await seedMarkdownPage(
    request,
    `FmHost ${stamp}`,
    `---\ntitle: Probe Title ${stamp}\ntags:\n  - alpha\n  - beta\nrelated: "[[${targetId}]]"\n---\n\n# Body Heading ${stamp}\n\nBody text.\n`
  )

  // The Markdown workspace opens in Preview; the panel is above the
  // document regardless of mode.
  await page.goto(`/?page=${hostId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })

  const panel = page.getByTestId('markdown-properties')
  await expect(panel).toBeVisible()
  await expect(panel).toContainText('Properties')
  await expect(panel).toContainText('title')
  await expect(panel).toContainText(`Probe Title ${stamp}`)
  await expect(panel).toContainText('tags')
  await expect(panel).toContainText('alpha, beta')
  await expect(panel).toContainText('related')

  // The [[uuid]] value renders as an anchor carrying the target's title.
  const link = panel.locator(`a[href="#/page/${targetId}"]`)
  await expect(link).toBeVisible()
  await expect(link).toHaveText(targetTitle)

  // Clicking it navigates to the target page.
  await link.click()
  await expect(page.getByTestId('editor-title')).toHaveText(targetTitle)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible()
})

test('a page without frontmatter shows no properties panel', async ({ page, request }) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const hostId = await seedMarkdownPage(
    request,
    `FmPlain ${stamp}`,
    `# Plain Heading ${stamp}\n\nNo frontmatter here.\n`
  )

  await page.goto(`/?page=${hostId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  await expect(page.getByTestId('markdown-rendered')).toContainText(`Plain Heading ${stamp}`)
  await expect(page.getByTestId('markdown-properties')).toHaveCount(0)
})
