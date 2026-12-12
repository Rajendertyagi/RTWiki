import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * E6 (ADR-042) under ADR-048/ADR-049: PlantUML/Graphviz/Mermaid hydration
 * in the Render Note main-app mount through the official dispatcher
 * (`renderDiagramSvg`). JSX output blocks are replaced by the host-side
 * MutationObserver with sanitized SVG. There is no iframe — output mounts
 * directly in the app.
 */

const seededIds: string[] = []
let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedRender(
  request: APIRequestContext,
  title: string,
  source: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'render',
      content: JSON.stringify({ version: 1, source, mode: 'component', enabled: true })
    }
  })
  expect(res.status(), 'seed render page should be created').toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  seededIds.push(body.page.id)
  return body.page.id
}

async function openRender(page: Page, id: string): Promise<void> {
  await page.goto(`/?page=${id}`)
  await expect(page.getByTestId('render-note-workspace')).toBeVisible({ timeout: 20_000 })
}

test.afterEach(async ({ request }) => {
  for (const id of seededIds.splice(0)) {
    await request.delete(`/api/pages/${id}`).catch(() => undefined)
  }
})

test.describe('Render Note diagram hydration', () => {
  test('PlantUML pre renders SVG in the main app (no iframe)', async ({ page, request }) => {
    test.setTimeout(180_000)
    const id = await seedRender(
      request,
      uniqueTitle('Render Diagram Plantuml'),
      'export default function Note(){ return <pre className="plantuml">{"@startuml\\nAlice -> Bob: Hello\\n@enduml"}</pre>; }'
    )
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    await expect(page.getByTestId('render-note-workspace').locator('iframe')).toHaveCount(0)
    const wrapper = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(wrapper.locator('svg')).toBeVisible({ timeout: 20_000 })
    await expect(wrapper).toContainText('Alice')
    await expect(wrapper).toContainText('Bob')
  })

  test('Graphviz pre renders SVG in the main app', async ({ page, request }) => {
    test.setTimeout(180_000)
    const id = await seedRender(
      request,
      uniqueTitle('Render Diagram Graphviz'),
      'export default function Note(){ return <pre className="graphviz">{"digraph G { Alpha -> Beta }"}</pre>; }'
    )
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    const wrapper = frame.locator('[data-rt-diagram-language="graphviz"]')
    await expect(wrapper.locator('svg')).toBeVisible({ timeout: 20_000 })
    await expect(wrapper).toContainText('Alpha')
    await expect(wrapper).toContainText('Beta')
  })

  test('Mermaid pre renders via the dispatcher in the mount (ADR-049)', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const id = await seedRender(
      request,
      uniqueTitle('Render Diagram Mermaid'),
      'export default function Note(){ return <pre className="mermaid">{"flowchart TD\\n A[Start] --> B[End]"}</pre>; }'
    )
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    const wrapper = frame.locator('[data-rt-diagram-language="mermaid"]')
    await expect(wrapper.locator('svg')).toBeVisible({ timeout: 20_000 })
    await expect(wrapper).toContainText('Start')
    await expect(wrapper).toContainText('End')
    await expect(frame.locator('pre.mermaid')).toHaveCount(0)
  })

  test('PlantUML Gantt renders in JSX (official-engine fidelity, ADR-049)', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    // The lightweight @p10node renderer failed Gantt with "not supported
    // yet"; the official PlantUML engine draws it. This is the fidelity
    // case ADR-047 recorded as the hybrid preview limitation.
    const source =
      'export default function Note(){ return <pre className="plantuml">{"@startgantt\\n[Design] lasts 5 days\\n[Build] lasts 10 days\\n[Design] -> [Build]\\n@endgantt"}</pre>; }'
    const id = await seedRender(request, uniqueTitle('Render Diagram Gantt'), source)
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    const wrapper = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(wrapper.locator('svg')).toBeVisible({ timeout: 30_000 })
    await expect(wrapper).toContainText('Design')
    await expect(wrapper).toContainText('Build')
    await expect(wrapper).not.toContainText('Diagram error')
  })

  test('hostile DOT label leaves no script markup in the mount', async ({ page, request }) => {
    test.setTimeout(180_000)
    const id = await seedRender(
      request,
      uniqueTitle('Render Diagram Hostile'),
      'export default function Note(){ return <pre><code className="language-dot">{"digraph G { A [label=\\"<script>alert(1)</script>\\"] }"}</code></pre>; }'
    )
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    const wrapper = frame.locator('[data-rt-diagram-language="graphviz"]')
    await expect(wrapper).toBeVisible({ timeout: 20_000 })
    await expect(wrapper.locator('script')).toHaveCount(0)
  })

  test('diagram rendered after a React update is hydrated by the observer', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const source = [
      "import { useState } from 'react'",
      'export default function Note(){',
      '  const [show, setShow] = useState(false)',
      '  return <div><button onClick={() => setShow(true)}>show diagram</button>',
      '{show ? <pre className="plantuml">{"@startuml\\nAlice -> Bob: Hello\\n@enduml"}</pre> : null}</div>',
      '}'
    ].join('\n')
    const id = await seedRender(request, uniqueTitle('Render Diagram Observer'), source)
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    await frame.getByRole('button', { name: 'show diagram' }).click()
    const wrapper = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(wrapper.locator('svg')).toBeVisible({ timeout: 20_000 })
    await expect(wrapper).toContainText('Alice')
  })

  test('invalid PlantUML shows the error state without crashing the app', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const id = await seedRender(
      request,
      uniqueTitle('Render Diagram Error'),
      'export default function Note(){ return <pre className="plantuml">{"this is not plantuml at all {{{"}</pre>; }'
    )
    await openRender(page, id)
    const frame = page.getByTestId('render-note-mount')
    const wrapper = frame.locator('[data-rt-diagram-language="plantuml"]')
    await expect(wrapper).toBeVisible({ timeout: 20_000 })
    await expect(wrapper).toContainText('Diagram error')
    await expect(page.getByTestId('render-note-workspace')).toBeVisible()
  })
})
