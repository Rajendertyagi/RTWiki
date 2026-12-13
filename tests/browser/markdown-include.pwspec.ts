import { type APIRequestContext, expect, test } from '@playwright/test'

/**
 * `:::include` transclusion in the Markdown editor (plan M7b / F2).
 *
 * ## Why this is a browser test
 *
 * The extraction, guards and placeholders are unit-tested headlessly. What
 * is not decidable without a browser is the wired path: the workspace's
 * `resolvePageContent` must find the target in the real `linkablePages`
 * list (content included), the recursive render must land inside the
 * host preview, and a wiki link *inside* the included content must
 * navigate through the same preview click delegation as a host link —
 * the included markup is injected HTML with no React owner, so only the
 * delegated handler can make it clickable.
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

test(':::include embeds the target markdown in Preview, and a wiki link inside the embed navigates', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const thirdTitle = `IncludeThird ${stamp}`
  const thirdId = await seedMarkdownPage(request, thirdTitle, '# Third Page\n')
  const targetId = await seedMarkdownPage(
    request,
    `IncludeTarget ${stamp}`,
    `# Included Heading ${stamp}\n\nIncluded paragraph text.\n\nSee [[${thirdId}]].\n`
  )
  const hostId = await seedMarkdownPage(
    request,
    `IncludeHost ${stamp}`,
    `Host intro.\n\n:::include\n[[${targetId}]]\n:::\n`
  )

  // The Markdown workspace opens in Preview: the embed is already there.
  await page.goto(`/?page=${hostId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  const preview = page.getByTestId('markdown-rendered')
  const embed = preview.locator('.rtwiki-include')
  await expect(embed).toBeVisible()
  await expect(embed.locator('h1')).toContainText(`Included Heading ${stamp}`)
  await expect(embed).toContainText('Included paragraph text.')

  // The wiki link inside the included content renders as a live anchor
  // carrying the third page's title.
  const innerLink = embed.locator(`a[href="#/page/${thirdId}"]`)
  await expect(innerLink).toBeVisible()
  await expect(innerLink).toHaveText(thirdTitle)

  // Clicking it navigates to the third page through the workspace seam,
  // exactly as a host-page wiki link does.
  await innerLink.click()
  await expect(page.getByTestId('editor-title')).toHaveText(thirdTitle)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible()
})

test(':::include with a fragment embeds only the named section in Preview', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const sectionOneText = `Section one unique text ${stamp}.`
  const sectionTwoText = `Section two unique text ${stamp}.`
  const targetId = await seedMarkdownPage(
    request,
    `SectionIncludeTarget ${stamp}`,
    `## One {#one}\n\n${sectionOneText}\n\n## Two {#two}\n\n${sectionTwoText}\n`
  )
  const hostId = await seedMarkdownPage(
    request,
    `SectionIncludeHost ${stamp}`,
    `Host intro.\n\n:::include\n[[${targetId}#two]]\n:::\n`
  )

  await page.goto(`/?page=${hostId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  const preview = page.getByTestId('markdown-rendered')
  const embed = preview.locator('.rtwiki-include')
  await expect(embed).toBeVisible()
  // Only section two is embedded: its heading (carrying the rendered id)
  // and its text are present, section one's text is absent.
  await expect(embed.locator('h2#two')).toContainText('Two')
  await expect(embed).toContainText(sectionTwoText)
  await expect(embed).not.toContainText(sectionOneText)
  await expect(embed.locator('#one')).toHaveCount(0)
})
