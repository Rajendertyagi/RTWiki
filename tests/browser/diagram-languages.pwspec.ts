import { expect, type Page, test } from '@playwright/test'
import {
  GRAPHVIZ_TEMPLATES,
  PLANTUML_TEMPLATES
} from '../../src/web/features/rich-editor/insert-blocks.js'
import { createPageViaDialog, openViaFinder, seedPage, uniqueTitle } from './audit-helpers.js'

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

  /**
   * Inserts a PlantUML/Graphviz diagram by picking a template from its
   * chooser, and waits for the starter to render. The wait matters beyond
   * convenience: several tests then edit to a bad source, and last-valid
   * retention (the previous diagram stays visible, dimmed) is only
   * deterministic once a valid SVG has actually landed.
   */
  async function insertPlantuml(page: Page, optionId = 'plantuml-sequence'): Promise<void> {
    await clickInsert(page, 'insert-diagram-plantuml')
    await page.getByTestId(`insert-diagram-plantuml-option-${optionId}`).click()
    await expect(page.getByTestId('diagram-svg')).toBeVisible({ timeout: 20_000 })
  }

  async function insertGraphviz(page: Page, optionId = 'graphviz-flowchart'): Promise<void> {
    await clickInsert(page, 'insert-diagram-graphviz')
    await page.getByTestId(`insert-diagram-graphviz-option-${optionId}`).click()
    await expect(page.getByTestId('diagram-svg')).toBeVisible({ timeout: 20_000 })
  }

  /** The retained last-valid diagram is dimmed while its source errors. */
  async function expectDimmed(page: Page): Promise<void> {
    const opacity = await page
      .getByTestId('diagram-svg')
      .evaluate((el) => getComputedStyle(el).opacity)
    expect(Number(opacity), 'the retained diagram must be dimmed').toBeLessThan(1)
  }

  async function expectNotDimmed(page: Page): Promise<void> {
    const opacity = await page
      .getByTestId('diagram-svg')
      .evaluate((el) => getComputedStyle(el).opacity)
    expect(Number(opacity), 'a healthy diagram must not be dimmed').toBe(1)
  }

  test('PlantUML: insert from toolbar, edit, reload persists language and source', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = await openRichPage(page, 'Plantuml')
    const pageId = await pageIdByTitle(page, title)
    await insertPlantuml(page)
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
    await insertGraphviz(page)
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

  // --- Graphviz official engine (viz-js worker, Option B Phase 1) ---
  // Real-render coverage for the worker host swap: record+ports, HTML-table
  // labels, `layout=` handling by Graphviz core, hostile/bad sources, and
  // the pathological complete-50 timeout/terminate/respawn path.

  async function setGraphvizSource(page: Page, source: string): Promise<void> {
    await insertGraphviz(page)
    await page.getByTestId('diagram-edit-button').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await input.fill(source)
    await page.getByTestId('diagram-apply').click()
  }

  async function editBlockSource(page: Page, source: string): Promise<void> {
    await page.getByTestId('diagram-edit-button').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await input.fill(source)
    await page.getByTestId('diagram-apply').click()
  }

  test('Graphviz: record shape with ports renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvRecord')
    await setGraphvizSource(
      page,
      'digraph G {\n  r [shape=record, label="L|{<p1>mid|<p2>right}"]\n  x -> r:p1\n  y -> r:p2\n}'
    )
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('mid')
    await expect(svg).toContainText('right')
  })

  test('Graphviz: HTML-table label renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvHtmlTable')
    await setGraphvizSource(
      page,
      'digraph G {\n  a [label=< <TABLE><TR><TD>Head</TD></TR><TR><TD PORT="p">Cell</TD></TR></TABLE> >]\n  b -> a:p\n}'
    )
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Head')
    await expect(svg).toContainText('Cell')
  })

  test('Graphviz: layout=neato lays out differently from layout=dot', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvLayout')
    const cycle = (layout: string): string =>
      `digraph G {\n  layout=${layout}\n  A -> B\n  B -> C\n  C -> A\n}`
    await setGraphvizSource(page, cycle('dot'))
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('A')

    // Node A's geometry signature: ellipse centre for the default shape,
    // polygon points when the shape has them.
    const nodeAGeometry = async (): Promise<string> => {
      const host = page.getByTestId('diagram-svg')
      if ((await host.count()) === 0) return ''
      return host.evaluate((el) => {
        const groups = Array.from(el.querySelectorAll('g.node'))
        const group = groups.find((g) => g.querySelector('title')?.textContent === 'A')
        if (!group) return ''
        const ellipse = group.querySelector('ellipse')
        if (ellipse) return `ellipse:${ellipse.getAttribute('cx')},${ellipse.getAttribute('cy')}`
        return `polygon:${group.querySelector('polygon')?.getAttribute('points') ?? ''}`
      })
    }
    const viewBox = async (): Promise<string | null> =>
      svg.evaluate((host) => host.querySelector('svg')?.getAttribute('viewBox') ?? null)
    const dotGeometry = await nodeAGeometry()
    const dotViewBox = await viewBox()
    expect(dotGeometry).not.toBe('')

    await editBlockSource(page, cycle('neato'))
    // Wait for a rendered geometry, then for it to differ from the dot layout
    // (the first poll may still observe the pre-edit dot SVG).
    await expect.poll(nodeAGeometry, { timeout: 20_000 }).not.toBe('')
    await expect.poll(nodeAGeometry, { timeout: 20_000 }).not.toBe(dotGeometry)
    const neatoViewBox = await viewBox()
    // Coordinates/layout must actually differ from the dot output.
    expect(neatoViewBox !== dotViewBox || (await nodeAGeometry()) !== dotGeometry).toBe(true)
  })

  test('Graphviz: layout=bogus surfaces the not-recognized error', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvBogusLayout')
    await setGraphvizSource(page, 'digraph G {\n  layout=bogus\n  A -> B\n}')
    // The starter rendered validly first, so it is retained (dimmed) with
    // the error note under it rather than replaced by the full error box.
    const error = page.getByTestId('diagram-error-note')
    await expect(error).toBeVisible({ timeout: 20_000 })
    await expect(error).toContainText('not recognized')
    await expect(page.getByTestId('diagram-svg')).toBeVisible()
    await expectDimmed(page)
  })

  test('Graphviz: hostile label script is stripped', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvHostile')
    await setGraphvizSource(
      page,
      'digraph G {\n  A [label="<script>alert(1)</script>"]\n  A -> B\n}'
    )
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    expect(await svg.locator('script').count()).toBe(0)
    const html = await svg.evaluate((el) => el.innerHTML)
    expect(html.toLowerCase()).not.toContain('<script')
  })

  test('Graphviz: bad syntax surfaces a bounded render error', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvBadSyntax')
    await setGraphvizSource(page, 'digraph { A -> } {{{')
    const error = page.getByTestId('diagram-error-note')
    await expect(error).toBeVisible({ timeout: 20_000 })
    await expect(error).toContainText(/syntax error/i)
    await expect(page.getByTestId('diagram-svg')).toBeVisible()
    await expectDimmed(page)
  })

  test('Graphviz: pathological complete-50 times out, then a simple diagram renders', async ({
    page
  }) => {
    test.setTimeout(60_000)
    await openRichPage(page, 'GvTimeout')
    const nodes = Array.from({ length: 50 }, (_, i) => i)
    const edges = nodes.flatMap((i) => nodes.slice(i + 1).map((j) => `  ${i} -> ${j}`))
    const source = `digraph G {\n${edges.join('\n')}\n}`
    await setGraphvizSource(page, source)
    // The 10 s host timeout terminates the worker and surfaces render_error;
    // the valid starter diagram is retained, dimmed, with the error note.
    const error = page.getByTestId('diagram-error-note')
    await expect(error).toBeVisible({ timeout: 30_000 })
    await expect(error).toContainText('timed out')
    await expectDimmed(page)
    // A fresh worker serves the next render, and the error clears.
    await editBlockSource(page, 'digraph G {\n  Alpha -> Beta\n}')
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Alpha')
    await expect(svg).toContainText('Beta')
    await expect(page.getByTestId('diagram-error-note')).toHaveCount(0)
    await expectNotDimmed(page)
  })

  // --- PlantUML official engine (@plantuml/core, Option B Phase 2) ---
  // Real-render coverage for the host swap: diagram types the lightweight
  // p10node renderer could not draw (Gantt, timing), mindmap, bare-snippet
  // auto-wrap, `!theme`, and the Phase 0 error-picture conversions
  // (kind-1/kind-2 → RTWiki error text; `@startdot` is an accepted
  // limitation via the Viz hand-over).

  async function setPlantumlSource(page: Page, source: string): Promise<void> {
    await insertPlantuml(page)
    await page.getByTestId('diagram-edit-button').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await input.fill(source)
    await page.getByTestId('diagram-apply').click()
  }

  test('PlantUML: Gantt renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuGantt')
    await setPlantumlSource(
      page,
      "@startgantt\nProject starts 2026-01-01\n[Prototype design] requires 15 days\n[Test prototype] requires 10 days\n[Test prototype] starts at [Prototype design]'s end\n@endgantt"
    )
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Prototype design')
    await expect(svg).toContainText('Test prototype')
  })

  test('PlantUML: timing diagram renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuTiming')
    await setPlantumlSource(
      page,
      '@startuml\nrobust "Clock" as Clock\nconcise "Data" as Data\n@0\nClock is HIGH\nData is LOW\n@10\nClock is LOW\n@20\nData is HIGH\n@30\nData is LOW\n@enduml'
    )
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Clock')
    await expect(svg).toContainText('Data')
  })

  test('PlantUML: mindmap renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuMindmap')
    await setPlantumlSource(page, '@startmindmap\n* Root\n** Branch\n*** Leaf\n@endmindmap')
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Root')
    await expect(svg).toContainText('Leaf')
  })

  test('PlantUML: @startdot surfaces the accepted unsupported error', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuStartdot')
    await setPlantumlSource(page, '@startdot\ndigraph G { A -> B }\n@enddot')
    const error = page.getByTestId('diagram-error-note')
    await expect(error).toBeVisible({ timeout: 20_000 })
    await expect(error).toContainText(/not supported/i)
    // The valid starter is retained, dimmed, under the error note.
    await expect(page.getByTestId('diagram-svg')).toBeVisible()
    await expectDimmed(page)
  })

  test('PlantUML: bare snippet without markers renders (auto-wrap)', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuBare')
    await setPlantumlSource(page, 'Alice -> Bob: Hello')
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Alice')
    await expect(svg).toContainText('Bob')
  })

  test('PlantUML: !theme plain renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuTheme')
    await setPlantumlSource(page, '@startuml\n!theme plain\nAlice -> Bob: Hello\n@enduml')
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Alice')
    await expect(svg).toContainText('Bob')
  })

  test('PlantUML: stdlib !include surfaces cannot-include error text', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuInclude')
    await setPlantumlSource(page, '@startuml\n!include <C4/C4_Context>\n@enduml')
    const error = page.getByTestId('diagram-error-note')
    await expect(error).toBeVisible({ timeout: 20_000 })
    await expect(error).toContainText('cannot include')
    await expect(page.getByTestId('diagram-svg')).toBeVisible()
    await expectDimmed(page)
  })

  test('PlantUML: dense tall class diagram renders (maxSvgSize disabled)', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuDense')
    const classes = Array.from({ length: 200 }, (_, i) => `class C${i}`)
    const relations = Array.from({ length: 199 }, (_, i) => `C${i} -- C${i + 1}`)
    await setPlantumlSource(page, `@startuml\n${[...classes, ...relations].join('\n')}\n@enduml`)
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 60_000 })
    await expect(svg).toContainText('C199')
    // The upstream default cap (8192) would have failed this diagram via the
    // error callback; with maxSvgSize disabled the full height renders.
    const height = await svg.evaluate((el) => {
      const viewBox = el.querySelector('svg')?.getAttribute('viewBox')
      return viewBox ? Number(viewBox.split(' ')[3]) : 0
    })
    expect(height).toBeGreaterThan(8192)
  })

  test('PlantUML: bad syntax surfaces error text, never the error picture', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuBadSyntax')
    await setPlantumlSource(
      page,
      '@startuml\nAlice -> Bob: Hello\n@@@ not a diagram line @@@\n@enduml'
    )
    const error = page.getByTestId('diagram-error-note')
    await expect(error).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-svg')).toBeVisible()
    await expectDimmed(page)
    // The official error picture (with literal $version$ placeholders) must
    // never reach the DOM.
    const bodyText = (await page.locator('body').textContent()) ?? ''
    expect(bodyText).not.toContain('$version$')
  })

  // --- Starter templates per language (follow-up polish) ---
  // Every offered template must render through the real pipeline, and each
  // chooser must offer exactly its own language's set.

  test('PlantUML/Graphviz choosers offer exactly their template sets', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'Choosers')
    await clickInsert(page, 'insert-diagram-plantuml')
    await expect(page.getByTestId('insert-diagram-plantuml-submenu')).toBeVisible({
      timeout: 10_000
    })
    for (const id of Object.keys(PLANTUML_TEMPLATES)) {
      await expect(
        page.getByTestId(`insert-diagram-plantuml-option-${id}`),
        `${id} must be offered by the PlantUML chooser`
      ).toHaveCount(1)
    }
    await page.keyboard.press('Escape')
    await expect(page.getByTestId('insert-diagram-plantuml-submenu')).toBeHidden()

    await clickInsert(page, 'insert-diagram-graphviz')
    await expect(page.getByTestId('insert-diagram-graphviz-submenu')).toBeVisible({
      timeout: 10_000
    })
    for (const id of Object.keys(GRAPHVIZ_TEMPLATES)) {
      await expect(
        page.getByTestId(`insert-diagram-graphviz-option-${id}`),
        `${id} must be offered by the Graphviz chooser`
      ).toHaveCount(1)
    }
  })

  test('PlantUML: every starter template renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuTemplates')
    await insertPlantuml(page)
    const expected: Record<string, string> = {
      'plantuml-sequence': 'Alice',
      'plantuml-class': 'Animal',
      'plantuml-activity': 'Do thing',
      'plantuml-gantt': 'Prototype design',
      'plantuml-state': 'Idle'
    }
    for (const [id, def] of Object.entries(PLANTUML_TEMPLATES)) {
      await editBlockSource(page, def.source)
      const svg = page.getByTestId('diagram-svg')
      await expect(svg, `${id} must render`).toBeVisible({ timeout: 20_000 })
      await expect(svg, `${id} must draw its content`).toContainText(expected[id] as string, {
        timeout: 20_000
      })
      await expect(page.getByTestId('diagram-error-note'), `${id} must not error`).toHaveCount(0)
      await expect(page.getByTestId('diagram-error'), `${id} must not error`).toHaveCount(0)
    }
  })

  test('Graphviz: every starter template renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvTemplates')
    await insertGraphviz(page)
    const expected: Record<string, string> = {
      'graphviz-flowchart': 'A',
      'graphviz-cluster': 'Cluster A',
      'graphviz-neato': 'A',
      'graphviz-record': 'mid'
    }
    for (const [id, def] of Object.entries(GRAPHVIZ_TEMPLATES)) {
      await editBlockSource(page, def.source)
      const svg = page.getByTestId('diagram-svg')
      await expect(svg, `${id} must render`).toBeVisible({ timeout: 20_000 })
      await expect(svg, `${id} must draw its content`).toContainText(expected[id] as string, {
        timeout: 20_000
      })
      await expect(page.getByTestId('diagram-error-note'), `${id} must not error`).toHaveCount(0)
      await expect(page.getByTestId('diagram-error'), `${id} must not error`).toHaveCount(0)
    }
  })

  test('PlantUML: Gantt template inserts from the chooser and renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'PuChooserGantt')
    await insertPlantuml(page, 'plantuml-gantt')
    await expect(page.getByTestId('diagram-svg')).toContainText('Prototype design', {
      timeout: 20_000
    })
  })

  test('Graphviz: neato template inserts from the chooser and renders', async ({ page }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'GvChooserNeato')
    await insertGraphviz(page, 'graphviz-neato')
    await expect(page.getByTestId('diagram-svg')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-error-note')).toHaveCount(0)
  })

  // --- Copy SVG / Download PNG ---

  test('Copy SVG and Download PNG act on the rendered diagram', async ({ page }) => {
    test.setTimeout(180_000)
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
    await openRichPage(page, 'Export')
    await clickInsert(page, 'insert-diagram')
    await page.getByTestId('insert-diagram-option-flowchart').click()
    const svg = page.getByTestId('diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')

    const copy = page.getByTestId('diagram-copy-svg')
    const download = page.getByTestId('diagram-download-png')
    await expect(copy, 'Copy SVG must be enabled with an SVG showing').toBeEnabled()
    await expect(download, 'Download PNG must be enabled with an SVG showing').toBeEnabled()

    await copy.click()
    await expect(page.getByText('SVG copied to clipboard')).toBeVisible({ timeout: 10_000 })
    const clipboard = await page.evaluate(() => navigator.clipboard.readText())
    expect(clipboard, 'the clipboard must hold the sanitized SVG').toContain('<svg')

    const [downloadEvent] = await Promise.all([
      page.waitForEvent('download', { timeout: 15_000 }),
      download.click()
    ])
    expect(downloadEvent.suggestedFilename()).toBe('diagram.png')
  })

  // --- Keep last valid diagram visible while typing ---

  test('live preview keeps the last valid diagram while typing an invalid line', async ({
    page
  }) => {
    test.setTimeout(180_000)
    await openRichPage(page, 'Retention')
    await clickInsert(page, 'insert-diagram')
    await page.getByTestId('insert-diagram-option-flowchart').click()
    await expect(page.getByTestId('diagram-svg')).toContainText('Start', { timeout: 20_000 })

    await page.getByTestId('diagram-edit-button').click()
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await expect(page.getByTestId('diagram-svg')).toContainText('Start', { timeout: 20_000 })

    await input.fill('flowchart TD\n  A[Start] -->\n  @@@broken')
    const note = page.getByTestId('diagram-error-note')
    await expect(note, 'the error note must appear under the retained diagram').toBeVisible({
      timeout: 20_000
    })
    await expect(note).toContainText('Diagram error')
    const liveSvg = page.getByTestId('diagram-svg')
    await expect(liveSvg, 'the previous diagram must still be visible').toBeVisible()
    await expect(liveSvg).toContainText('Start')
    await expectDimmed(page)

    await input.fill('flowchart TD\n  A[Fixed] --> B[Ok]')
    await expect(page.getByTestId('diagram-error-note')).toHaveCount(0)
    await expect(liveSvg).toContainText('Fixed', { timeout: 20_000 })
    await expectNotDimmed(page)
  })

  // --- Near-viewport lazy rendering ---

  test('below-fold diagram shows a placeholder, then renders on scroll', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const title = uniqueTitle(`${SPEC_PREFIX}BelowFold`)
    const fillers = Array.from({ length: 80 }, (_, i) => ({
      id: `filler-${i}`,
      type: 'paragraph',
      content: [{ type: 'text', text: `Filler paragraph ${i}`, styles: {} }]
    }))
    await seedPage(
      request,
      title,
      'rich',
      JSON.stringify([
        ...fillers,
        { id: 'below-fold', type: 'diagram', content: 'flowchart TD\n  A[Start] --> B[End]' }
      ])
    )
    await openViaFinder(page, title)
    await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 20_000 })

    const preview = page.getByTestId('diagram-preview')
    await expect(preview).toBeVisible()
    await expect(
      page.getByTestId('diagram-pending'),
      'a below-fold block must show its placeholder'
    ).toBeVisible()
    await expect(
      page.getByTestId('diagram-svg'),
      'a below-fold block must not render on open'
    ).toHaveCount(0)
    const placeholderBox = await page.getByTestId('diagram-pending').boundingBox()
    expect(
      placeholderBox?.height ?? 0,
      'the placeholder must carry a real height so layout does not jump'
    ).toBeGreaterThan(50)

    await preview.scrollIntoViewIfNeeded()
    await expect(page.getByTestId('diagram-svg')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('diagram-svg')).toContainText('Start')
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

  /**
   * ADR-051 bar polish: the language selector lives on the edit bar only,
   * never in the preview card bar. Switching therefore enters edit mode
   * first and leaves it open — callers fill the source input next.
   */
  async function switchBlockLanguage(page: Page, index: number, label: string): Promise<void> {
    await expect(page.getByTestId(`diagram-block-language-${index}`)).toHaveCount(0)
    await page.getByTestId(`diagram-block-edit-${index}`).click()
    await page.getByTestId('diagram-language-select').click()
    await page.getByRole('option', { name: label }).click()
  }

  test('PlantUML on Diagram page: switch, edit, reload persists; dark adapted surface', async ({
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
    const input = page.getByTestId('diagram-source-input')
    await expect(input).toBeVisible()
    await input.fill(
      '@startuml\nAlice -> Bob: Hello\nBob --> Alice: Hi\nAlice -> Carol: Edited\n@enduml'
    )
    await page.getByTestId('diagram-apply').click()
    await expect(svg).toContainText('Carol', { timeout: 20_000 })
    // ADR-051: dark PlantUML is adapted (engine dark palette + remap), so
    // the host carries no white card and no white full-canvas surface.
    expect(await svg.evaluate((el) => getComputedStyle(el).backgroundColor)).not.toBe(
      'rgb(255, 255, 255)'
    )
    const hasWhiteCanvas = await svg.evaluate((el) => {
      const shapes = el.querySelectorAll('rect, polygon')
      return [...shapes].some((s) => {
        const fill = (s.getAttribute('fill') ?? '').toLowerCase()
        return fill === 'white' || fill === '#ffffff'
      })
    })
    expect(hasWhiteCanvas).toBe(false)
    // Key text is light on the dark surface, not dark-on-dark.
    const textFill = await svg.evaluate((el) => {
      const t = el.querySelector('text')
      return t ? getComputedStyle(t).fill : null
    })
    expect(textFill).toBe('rgb(255, 255, 255)')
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

    // The fit cap is scheme-independent: in light mode the fixed-dimension
    // PlantUML SVG is still capped to its container.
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
    // Selector hidden in preview; present (with the persisted value) in edit.
    await expect(page.getByTestId('diagram-block-language-0')).toHaveCount(0)
    await page.getByTestId('diagram-block-edit-0').click()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('PlantUML')
    await page.getByTestId('diagram-cancel').click()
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
    await expect(page.getByTestId('diagram-block-language-0')).toHaveCount(0)
    await page.getByTestId('diagram-block-edit-0').click()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('Graphviz')
    await page.getByTestId('diagram-cancel').click()
  })

  test('Mermaid on Diagram page renders unchanged', async ({ page }) => {
    test.setTimeout(180_000)
    await openDiagramPage(page, 'PageMermaid')
    const svg = page.getByTestId('diagram-block-0-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')
    await expect(page.getByTestId('diagram-block-language-0')).toHaveCount(0)
    await page.getByTestId('diagram-block-edit-0').click()
    await expect(page.getByTestId('diagram-language-select')).toHaveValue('Mermaid')
    await page.getByTestId('diagram-cancel').click()
  })
})
