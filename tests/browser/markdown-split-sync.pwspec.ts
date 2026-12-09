import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * Side-by-side split Edit view with one-way sync-scroll (plan F4 / M3).
 *
 * ## Why this is a browser test
 *
 * The anchor arithmetic is unit-tested headlessly
 * (`tests/markdown-sync-scroll.test.ts`). What is not decidable without a
 * browser is the wired path: Edit mode must lay the source and preview out
 * side by side, a real caret move in the real CodeMirror view must mark the
 * matching preview block and scroll it into the preview pane's viewport
 * without stealing focus, and Preview mode must hide the source pane while
 * keeping it mounted.
 */

let seq = 0

/** The custom property the workspace writes on the marked preview block. */
const MARKER_PROPERTY = '--rtwiki-md-cursor-marker'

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

/** A long document: a heading plus many unique plain paragraphs. */
function longMarkdown(paragraphCount: number): string {
  const paragraphs = Array.from({ length: paragraphCount }, (_unused, index) => {
    const number = String(index + 1).padStart(2, '0')
    return `Paragraph number ${number} carries unique searchable prose for the sync probe and enough words to wrap across several rendered lines in a narrow preview pane.`
  })
  return `# Sync Probe Title\n\n${paragraphs.join('\n\n')}\n`
}

/** The preview blocks currently carrying the cursor marker. */
async function markedBlocks(page: Page): Promise<Array<{ text: string }>> {
  return page.evaluate((property) => {
    const preview = document.querySelector('[data-testid="markdown-rendered"]')
    if (!preview) return []
    return Array.from(preview.children)
      .filter((child) => (child as HTMLElement).style?.getPropertyValue(property).trim() === '1')
      .map((child) => ({ text: child.textContent ?? '' }))
  }, MARKER_PROPERTY)
}

test('Edit mode is side by side, the cursor marks and scrolls the matching preview block, and Preview hides the source', async ({
  page,
  request
}) => {
  // Wide enough for the split (above the 63.99em stacking breakpoint) and
  // tall enough that a 40-paragraph document overflows the preview pane.
  await page.setViewportSize({ width: 1600, height: 1000 })
  seq += 1
  const paragraphCount = 40
  const id = await seedMarkdownPage(
    request,
    `SplitSyncProbe ${Date.now()}-${seq}`,
    longMarkdown(paragraphCount)
  )

  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('markdown-workspace')).toBeVisible({ timeout: 20_000 })
  // Preview is the default; Edit reveals the split.
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.locator('.cm-content')).toBeVisible({ timeout: 20_000 })
  await page.waitForTimeout(300)

  const preview = page.getByTestId('markdown-rendered')
  await expect(preview).toBeVisible()
  await expect(preview).toContainText('Paragraph number 40')

  // Side by side: both panes visible, preview to the right of the source on
  // the same row.
  const editorBox = await page.getByTestId('code-editor-markdown').boundingBox()
  const previewBox = await preview.boundingBox()
  expect(editorBox, 'the source editor must have a box in Edit mode').not.toBeNull()
  expect(previewBox, 'the preview must have a box in Edit mode').not.toBeNull()
  if (!editorBox || !previewBox) throw new Error('missing pane box')
  expect(previewBox.x).toBeGreaterThan(editorBox.x + editorBox.width - 4)
  expect(Math.abs(previewBox.y - editorBox.y)).toBeLessThan(24)
  expect(editorBox.width).toBeGreaterThan(200)
  expect(previewBox.width).toBeGreaterThan(200)

  // Put the caret in the last source block.
  await page.locator('.cm-content').click()
  await page.keyboard.press('Control+End')

  // The matching (last) preview block is the one marked.
  await expect.poll(() => markedBlocks(page), { timeout: 10_000 }).toHaveLength(1)
  const marked = await markedBlocks(page)
  expect(marked[0]?.text).toContain('Paragraph number 40')

  // And it has been scrolled into the preview pane's viewport: its box sits
  // inside the preview's box, and the pane has actually scrolled.
  const geometry = await page.evaluate((property) => {
    const previewEl = document.querySelector(
      '[data-testid="markdown-rendered"]'
    ) as HTMLElement | null
    const target = previewEl
      ? Array.from(previewEl.children).find(
          (child) => (child as HTMLElement).style?.getPropertyValue(property).trim() === '1'
        )
      : undefined
    if (!previewEl || !target) return null
    const previewRect = previewEl.getBoundingClientRect()
    const targetRect = target.getBoundingClientRect()
    return {
      scrollTop: previewEl.scrollTop,
      targetTop: targetRect.top,
      targetBottom: targetRect.bottom,
      previewTop: previewRect.top,
      previewBottom: previewRect.bottom
    }
  }, MARKER_PROPERTY)
  expect(geometry, 'a marked preview block must exist').not.toBeNull()
  if (!geometry) throw new Error('missing marked block geometry')
  expect(geometry.scrollTop).toBeGreaterThan(0)
  expect(geometry.targetTop).toBeGreaterThanOrEqual(geometry.previewTop - 2)
  expect(geometry.targetBottom).toBeLessThanOrEqual(geometry.previewBottom + 2)

  // Sync-scroll must not steal focus from the source editor.
  const focusInEditor = await page.evaluate(() => {
    const active = document.activeElement as HTMLElement | null
    return Boolean(active?.closest?.('.cm-editor'))
  })
  expect(focusInEditor).toBe(true)

  // Preview mode: the source pane is hidden (but stays mounted), the
  // preview remains visible.
  await page.getByTestId('markdown-view-toggle').click()
  await expect(page.getByTestId('code-editor-markdown')).toBeHidden()
  await expect(preview).toBeVisible()
  expect(await page.getByTestId('code-editor-markdown').count()).toBe(1)
})
