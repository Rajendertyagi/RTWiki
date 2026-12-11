import { expect, type Page, test } from '@playwright/test'
import { createPageViaDialog, openViaFinder, uniqueTitle } from './audit-helpers.js'

/**
 * Diagram block languages (Track E1): PlantUML and Graphviz insert directly
 * from the Rich toolbar beside the Mermaid chooser, render through the same
 * sanitized-SVG pipeline, and persist language + source across reload.
 * Mermaid's own pipeline is unchanged and covered here as a control.
 */

/**
 * Every page this spec creates carries this prefix (uniqueTitle suffixes
 * appended). The shared throwaway DB accumulates pages across specs, so
 * afterEach deletes exactly this spec's pages and leaves the DB as found.
 */
const SPEC_PREFIX = 'DiagramLang '

test.afterEach(async ({ request }) => {
  const ids: string[] = []
  for (let offset = 0; ; offset += 100) {
    const res = await request.get(`/api/pages?limit=100&offset=${offset}`)
    if (!res.ok()) return
    const body = (await res.json()) as { pages: Array<{ id: string; title: string }> }
    for (const p of body.pages) {
      if (p.title.startsWith(SPEC_PREFIX)) ids.push(p.id)
    }
    if (body.pages.length < 100) break
  }
  for (const id of ids) {
    // Tolerant: a page may already be gone; non-ok responses are ignored.
    await request.delete(`/api/pages/${id}`).catch(() => undefined)
  }
})

async function pageIdByTitle(page: Page, title: string): Promise<string> {
  const list = (await (await page.request.get('/api/pages?limit=100')).json()) as {
    pages: Array<{ id: string; title: string }>
  }
  return list.pages.find((p) => p.title === title)?.id as string
}

test.describe('Diagram languages (PlantUML/Graphviz)', () => {
  async function openRichPage(page: Page, label: string): Promise<string> {
    const title = uniqueTitle(`${SPEC_PREFIX}${label}`)
    await createPageViaDialog(page, title, 'rich')
    await openViaFinder(page, title)
    await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 20_000 })
    return title
  }

  async function clickInsert(page: Page, testId: string): Promise<void> {
    const trigger = page.getByTestId(testId)
    if ((await trigger.count()) === 0) {
      await page.getByTestId('toolbar-more').click()
      await trigger.waitFor({ state: 'visible', timeout: 5_000 })
    }
    await trigger.click()
  }

  test('PlantUML: insert from toolbar, edit, reload persists language and source', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = await openRichPage(page, 'Plantuml')
    const pageId = await pageIdByTitle(page, title)
    await clickInsert(page, 'insert-diagram-plantuml')
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Alice')
    await expect(svg).toContainText('Bob')

    await page.getByTestId('diagram-edit-button').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('PlantUML')
    await input.fill(
      '@startuml\nAlice -> Bob: Hello\nBob --> Alice: Hi\nAlice -> Carol: Edited\n@enduml'
    )
    await page.getByTestId('diagram-apply').click()
    await expect(svg).toContainText('Carol', { timeout: 20_000 })
    // Poll the API until the edit is actually persisted (the status bar can
    // still read Saved inside the autosave debounce window).
    await expect
      .poll(async () => {
        const res = await page.request.get(`/api/pages/${pageId}`)
        return (await res.text()).includes('Carol')
      })
      .toBe(true)

    await page.reload()
    await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-svg')).toContainText('Carol', { timeout: 20_000 })
    await page.getByTestId('diagram-edit-button').click()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('PlantUML')
    await expect(page.getByTestId('diagram-source-input')).toHaveValue(/Carol/)
  })

  test('Graphviz: insert from toolbar, edit, reload persists language and source', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = await openRichPage(page, 'Graphviz')
    const pageId = await pageIdByTitle(page, title)
    await clickInsert(page, 'insert-diagram-graphviz')
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })

    await page.getByTestId('diagram-edit-button').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('Graphviz')
    await input.fill('digraph G {\n  Alpha -> Beta\n}')
    await page.getByTestId('diagram-apply').click()
    await expect(svg).toContainText('Alpha', { timeout: 20_000 })
    await expect(svg).toContainText('Beta', { timeout: 20_000 })
    await expect
      .poll(async () => {
        const res = await page.request.get(`/api/pages/${pageId}`)
        return (await res.text()).includes('Alpha')
      })
      .toBe(true)

    await page.reload()
    await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-svg')).toContainText('Alpha', { timeout: 20_000 })
    await page.getByTestId('diagram-edit-button').click()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('Graphviz')
    await expect(page.getByTestId('diagram-source-input')).toHaveValue(/Alpha/)
  })

  test('Mermaid still renders unchanged via the chooser', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'Mermaid')
    await clickInsert(page, 'insert-diagram')
    await page.getByTestId('insert-diagram-option-flowchart').click()
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')
    await page.getByTestId('diagram-edit-button').click()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('Mermaid')
  })
})
