import { type APIRequestContext, expect, test } from '@playwright/test'

/**
 * Heading-target note links: `[[<uuid>#slug]]` → a heading carrying
 * `{#slug}` on the target page (plan F6a/F6b).
 *
 * ## Why this is a browser test
 *
 * The renderer and the click delegation's same-page branch are unit-tested
 * headlessly. What is not decidable without a browser is the wired path:
 * a `[[<target>#target]]` source must preview as an anchor whose href is
 * `#/page/<target>#target` carrying the target's title, clicking it must
 * navigate to the target page through the workspace's `onOpenPage` seam
 * (the cross-page fragment is dropped — the documented limitation), and
 * the target page's preview must render a heading with its `id`.
 *
 * The id-survival assertion uses `{#details}`, not `{#target}`: measured in
 * Chromium, DOMPurify's `SANITIZE_DOM` anti-clobbering check strips
 * `id="target"` because `target` is a built-in property of every
 * `HTMLFormElement` (`'target' in document.createElement('form')` is true),
 * so the sanitiser removes the attribute. jsdom does not reproduce this —
 * its form element lacks the `target` IDL attribute — which is why the
 * unit tests cannot see it. A heading id that collides with a
 * document/form built-in property name (`target`, `action`, `submit`, …)
 * therefore loses its `id` in the browser preview (the marker is still
 * swallowed); ordinary ids are unaffected.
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

test('[[<target>#target]] previews as a fragment anchor and clicking it navigates to the target page', async ({
  page,
  request
}) => {
  seq += 1
  const stamp = `${Date.now()}-${seq}`
  const targetTitle = `HeadingLinkTarget ${stamp}`
  const targetId = await seedMarkdownPage(
    request,
    targetTitle,
    '# Target\n\n## Section {#target}\n\n## Details {#details}\n\nBody text.\n'
  )
  const sourceId = await seedMarkdownPage(
    request,
    `HeadingLinkSource ${stamp}`,
    `See: [[${targetId}#target]]\n`
  )

  // The Markdown workspace opens in Preview, which is where the link lives.
  await page.goto(`/?page=${sourceId}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })

  const preview = page.getByTestId('markdown-rendered')
  const link = preview.locator(`a[href="#/page/${targetId}#target"]`)
  await expect(link).toBeVisible()
  await expect(link).toHaveText(targetTitle)

  // Clicking navigates to the target page through the workspace seam. The
  // fragment is dropped cross-page (documented limitation): the assertion
  // is on the page reached, via its editor title.
  await link.click()
  await expect(page.getByTestId('editor-title')).toHaveText(targetTitle)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible()

  // The target page's preview carries a heading id in the browser. This
  // asserts on `{#details}` rather than the linked `{#target}` — see the
  // header note on DOMPurify's SANITIZE_DOM stripping `id="target"`.
  const heading = page.getByTestId('markdown-rendered').locator('h2[id="details"]')
  await expect(heading).toBeVisible()
  await expect(heading).toHaveText('Details')
})
