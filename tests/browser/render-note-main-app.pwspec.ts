import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

/**
 * ADR-048: Render Notes mount in the main app — no iframe, no bridge.
 * The compiled JSX executes host-side with a direct `api` object
 * (`readCurrentNote` / `createNote` / `showMessage`), and the per-note
 * `enabled` flag is the disable switch (on by default for new notes).
 */

const seededIds: string[] = []
const createdTitles: string[] = []
let titleSeq = 0

function uniqueTitle(base: string): string {
  titleSeq += 1
  return `${base} ${Date.now()}-${titleSeq}`
}

async function seedRender(
  request: APIRequestContext,
  title: string,
  source: string,
  options: { mode?: 'component' | 'script'; enabled?: boolean } = {}
): Promise<string> {
  const res = await request.post('/api/pages', {
    data: {
      title,
      pageType: 'render',
      content: JSON.stringify({
        version: 2,
        source,
        mode: options.mode ?? 'component',
        enabled: options.enabled ?? true,
        language: 'jsx'
      })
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
  for (const title of createdTitles.splice(0)) {
    const res = await request.get('/api/pages?limit=100')
    if (!res.ok()) continue
    const body = (await res.json()) as { pages: Array<{ id: string; title: string }> }
    for (const p of body.pages.filter((entry) => entry.title === title)) {
      await request.delete(`/api/pages/${p.id}`).catch(() => undefined)
    }
  }
})

test.describe('Render Note main-app mount (ADR-048)', () => {
  test('component mounts in the main app with direct api.readCurrentNote', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const title = uniqueTitle('Main App Read')
    const source = [
      "import { useEffect, useState } from 'react'",
      'export default function Note({ api }) {',
      "  const [label, setLabel] = useState('waiting')",
      '  useEffect(() => { void api.readCurrentNote().then((n) => setLabel(n.title)) }, [api])',
      '  return <div data-testid="main-app-out">{label}</div>',
      '}'
    ].join('\n')
    const id = await seedRender(request, title, source)
    await openRender(page, id)

    await expect(page.getByTestId('render-note-workspace').locator('iframe')).toHaveCount(0)
    await expect(page.getByTestId('main-app-out')).toHaveText(title, { timeout: 20_000 })
    await expect(page.getByTestId('render-frame')).toHaveAttribute('data-render-status', 'ready')
  })

  test('api.showMessage surfaces the workspace notice directly', async ({ page, request }) => {
    test.setTimeout(180_000)
    const source = [
      "import { useEffect } from 'react'",
      'export default function Note({ api }) {',
      "  useEffect(() => { void api.showMessage('hello from note') }, [api])",
      '  return <div>note body</div>',
      '}'
    ].join('\n')
    const id = await seedRender(request, uniqueTitle('Main App Message'), source)
    await openRender(page, id)

    await expect(page.getByTestId('render-note-notice')).toContainText('hello from note', {
      timeout: 20_000
    })
  })

  test('api.createNote creates a page through the host handler', async ({ page, request }) => {
    test.setTimeout(180_000)
    const createdTitle = uniqueTitle('Created By Render')
    createdTitles.push(createdTitle)
    page.on('dialog', (dialog) => void dialog.accept())
    const source = [
      "import { useEffect } from 'react'",
      'export default function Note({ api }) {',
      `  useEffect(() => { void api.createNote({ title: '${createdTitle}' }) }, [api])`,
      '  return <div>creator</div>',
      '}'
    ].join('\n')
    const id = await seedRender(request, uniqueTitle('Main App Create'), source)
    await openRender(page, id)

    await expect
      .poll(
        async () => {
          const res = await request.get('/api/pages?limit=100')
          const body = (await res.json()) as { pages: Array<{ title: string }> }
          return body.pages.some((p) => p.title === createdTitle)
        },
        { timeout: 20_000, message: 'created page must appear in the pages list' }
      )
      .toBe(true)
  })

  test('script mode reaches the global api directly', async ({ page, request }) => {
    test.setTimeout(180_000)
    const id = await seedRender(
      request,
      uniqueTitle('Main App Script'),
      "api.showMessage('script hello')",
      {
        mode: 'script'
      }
    )
    await openRender(page, id)

    await expect(page.getByTestId('render-note-notice')).toContainText('script hello', {
      timeout: 20_000
    })
    await expect(page.getByTestId('render-note-workspace').locator('iframe')).toHaveCount(0)
  })

  test('disable switch off shows the placeholder and executes nothing; on renders', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const source =
      'export default function Note(){ return <div data-testid="switch-out">switch rendered</div>; }'
    const id = await seedRender(request, uniqueTitle('Main App Switch'), source, {
      enabled: false
    })
    await openRender(page, id)

    await expect(page.getByTestId('render-note-disabled-cta')).toBeVisible()
    await expect(page.getByTestId('switch-out')).toHaveCount(0)

    await page
      .getByTestId('render-note-disabled-cta')
      .getByRole('button', { name: 'Enable rendering' })
      .click()
    await expect(page.getByTestId('switch-out')).toHaveText('switch rendered', {
      timeout: 20_000
    })

    await page.getByTestId('render-active-content-badge').click()
    await page.getByTestId('render-active-content-badge-render').click()
    await expect(page.getByTestId('render-note-disabled-cta')).toBeVisible()
    await expect(page.getByTestId('switch-out')).toHaveCount(0)
  })

  test('a throwing component shows a local error and the app shell stays intact', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    const source = "export default function Note(){ throw new Error('boom from note'); }"
    const id = await seedRender(request, uniqueTitle('Throwing Note'), source)
    await openRender(page, id)

    await expect(page.getByTestId('render-note-runtime-error')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('render-note-runtime-error')).toContainText(
      'Code in this Render Note stopped unexpectedly.'
    )
    // App shell intact: workspace, view toggle and disable switch reachable.
    await expect(page.getByTestId('render-note-workspace')).toBeVisible()
    await expect(page.getByTestId('render-view-toggle')).toBeVisible()
    await expect(page.getByTestId('render-active-content-badge')).toBeVisible()
    await expect(page.getByText('The application hit an unexpected problem.')).toHaveCount(0)

    await page.getByTestId('render-active-content-badge').click()
    await page.getByTestId('render-active-content-badge-render').click()
    await expect(page.getByTestId('render-note-disabled-cta')).toBeVisible()
    await expect(page.getByTestId('render-note-runtime-error')).toHaveCount(0)
  })

  test('a disabled infinite loop never executes and the host stays responsive', async ({
    page,
    request
  }) => {
    test.setTimeout(180_000)
    // ADR-048 has no watchdog: an enabled infinite loop would block the tab
    // by design. The disable switch is the protection, pinned here.
    const id = await seedRender(request, uniqueTitle('Disabled Loop'), 'while (true) {}', {
      mode: 'script',
      enabled: false
    })
    await openRender(page, id)

    await expect(page.getByTestId('render-note-disabled-cta')).toBeVisible()
    await page.getByTestId('render-view-toggle').click()
    await expect(page.getByTestId('render-note-source-editor')).toBeVisible()
    expect((await page.title()).length).toBeGreaterThan(0)
  })
})
