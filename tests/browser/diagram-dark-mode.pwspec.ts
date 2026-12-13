import { expect, type Page, test } from '@playwright/test'
import { createPageViaDialog, openViaFinder, uniqueTitle } from './audit-helpers.js'

/**
 * ADR-051 dark adaptation on the Diagram page: a Graphviz block in dark
 * mode must have no white surface (host card or in-SVG canvas) and light,
 * readable text. PlantUML dark is asserted in `diagram-languages.pwspec.ts`;
 * Mermaid dark is unchanged there too.
 */

const SPEC_PREFIX = 'DiagramDark '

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
    await request.delete(`/api/pages/${id}`).catch(() => undefined)
  }
})

async function openDiagramPage(page: Page, label: string): Promise<void> {
  const title = uniqueTitle(`${SPEC_PREFIX}${label}`)
  await createPageViaDialog(page, title, 'diagram')
  await openViaFinder(page, title)
  await expect(page.getByTestId('diagram-workspace')).toBeVisible({ timeout: 20_000 })
}

test('Graphviz block in dark mode: no white surface, light text, selector edit-only', async ({
  page
}) => {
  test.setTimeout(180_000)
  await page.emulateMedia({ colorScheme: 'dark' })
  await openDiagramPage(page, 'GraphvizDark')
  const svg = page.getByTestId('diagram-block-0-svg')
  await expect(svg).toBeVisible({ timeout: 20_000 })
  await expect(svg).toContainText('Start')

  // Language selector is edit-only (ADR-051 bar polish).
  await expect(page.getByTestId('diagram-block-language-0')).toHaveCount(0)
  await page.getByTestId('diagram-block-edit-0').click()
  await expect(page.getByTestId('diagram-language-select')).toBeVisible()
  await page.getByTestId('diagram-language-select').click()
  await page.getByRole('option', { name: 'Graphviz' }).click()
  await page.getByTestId('diagram-source-input').fill('digraph G {\n  Alpha -> Beta\n}')
  await page.getByTestId('diagram-apply').click()

  await expect(svg).toContainText('Alpha', { timeout: 20_000 })
  await expect(svg).toContainText('Beta', { timeout: 20_000 })

  // No white card on the host…
  expect(await svg.evaluate((el) => getComputedStyle(el).backgroundColor)).not.toBe(
    'rgb(255, 255, 255)'
  )
  // …and no white full-canvas shape inside the SVG.
  const hasWhiteCanvas = await svg.evaluate((el) => {
    const shapes = el.querySelectorAll('rect, polygon')
    return [...shapes].some((s) => {
      const fill = (s.getAttribute('fill') ?? '').toLowerCase()
      return fill === 'white' || fill === '#ffffff'
    })
  })
  expect(hasWhiteCanvas).toBe(false)
  // Text is light ink on the dark surface (viz emits no fill; the remap sets it).
  const textFill = await svg.evaluate((el) => {
    const t = el.querySelector('text')
    return t ? getComputedStyle(t).fill : null
  })
  expect(textFill).toBe('rgb(255, 255, 255)')
  // Selector stays out of the preview bar after Apply.
  await expect(page.getByTestId('diagram-block-language-0')).toHaveCount(0)
})
