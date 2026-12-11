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

test.describe('Diagram page languages', () => {
  async function openDiagramPage(page: Page, label: string): Promise<string> {
    const title = uniqueTitle(`${SPEC_PREFIX}${label}`)
    await createPageViaDialog(page, title, 'diagram')
    await openViaFinder(page, title)
    await expect(page.getByTestId('diagram-workspace')).toBeVisible({ timeout: 20_000 })
    return title
  }

  async function switchBlockLanguage(page: Page, index: number, label: string): Promise<void> {
    await page.getByTestId(`diagram-block-language-${index}`).click()
    await page.getByRole('option', { name: label }).click()
  }

  test('PlantUML on Diagram page: switch, edit, reload persists; dark light surface', async ({
    page
  }) => {
    test.setTimeout(180_000)
    await page.emulateMedia({ colorScheme: 'dark' })
    const title = await openDiagramPage(page, 'PagePlantuml')
    const pageId = await pageIdByTitle(page, title)
    const svg = page.getByTestId('diagram-block-0-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')
    // Mermaid host is not light-surfaced in dark mode.
    expect(await svg.evaluate((el) => getComputedStyle(el).backgroundColor)).not.toBe(
      'rgb(255, 255, 255)'
    )

    await switchBlockLanguage(page, 0, 'PlantUML')
    await page.getByTestId('diagram-block-edit-0').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await input.fill(
      '@startuml\nAlice -> Bob: Hello\nBob --> Alice: Hi\nAlice -> Carol: Edited\n@enduml'
    )
    await page.getByTestId('diagram-apply').click()
    await expect(svg).toContainText('Carol', { timeout: 20_000 })
    // Non-Mermaid host sits on a light surface in dark mode; SVG fits width.
    expect(await svg.evaluate((el) => getComputedStyle(el).backgroundColor)).toBe(
      'rgb(255, 255, 255)'
    )
    const maxWidth = await svg.evaluate((el) => {
      const inner = el.querySelector('svg')
      return inner ? getComputedStyle(inner).maxWidth : null
    })
    expect(maxWidth).toBe('100%')
    await expect
      .poll(async () => {
        const res = await page.request.get(`/api/pages/${pageId}`)
        return (await res.text()).includes('Carol')
      })
      .toBe(true)

    // The fit cap is scheme-independent: in light mode (no light surface)
    // the fixed-dimension PlantUML SVG is still capped to its container.
    await page.emulateMedia({ colorScheme: 'light' })
    await page.reload()
    await expect(page.getByTestId('diagram-workspace')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-block-0-svg')).toContainText('Carol', {
      timeout: 20_000
    })
    const lightMaxWidth = await page.getByTestId('diagram-block-0-svg').evaluate((el) => {
      const inner = el.querySelector('svg')
      return inner ? getComputedStyle(inner).maxWidth : null
    })
    expect(lightMaxWidth).toBe('100%')
    await expect(page.getByTestId('diagram-block-language-0')).toHaveValue('PlantUML')
  })

  test('Graphviz on Diagram page: switch, edit, reload persists language and source', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = await openDiagramPage(page, 'PageGraphviz')
    const pageId = await pageIdByTitle(page, title)
    const svg = page.getByTestId('diagram-block-0-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')

    await switchBlockLanguage(page, 0, 'Graphviz')
    await page.getByTestId('diagram-block-edit-0').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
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
    await expect(page.getByTestId('diagram-workspace')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-block-0-svg')).toContainText('Alpha', {
      timeout: 20_000
    })
    await expect(page.getByTestId('diagram-block-language-0')).toHaveValue('Graphviz')
  })

  test('Mermaid on Diagram page renders unchanged', async ({ page }) => {
    test.setTimeout(180_000)
    await openDiagramPage(page, 'PageMermaid')
    const svg = page.getByTestId('diagram-block-0-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')
    await expect(page.getByTestId('diagram-block-language-0')).toHaveValue('Mermaid')
  })
})
