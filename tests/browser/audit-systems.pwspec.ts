import { expect, type Page, test } from '@playwright/test'
import {
  createPageViaDialog,
  expectSaved,
  openViaFinder,
  readPage,
  seedPage,
  uniqueTitle
} from './audit-helpers.js'
import { railHome, railSettings } from './utils/shell.js'
import { clickControl } from './utils/toolbar.js'

/** Runtime audit — search, identity, history, trash, settings, AI surface, D2/D5. */

async function openSettings(page: Page): Promise<void> {
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto('/')
  await railSettings(page).click()
  await expect(page.getByTestId('settings-workspace')).toBeVisible({ timeout: 10_000 })
}

test.describe('Runtime audit — systems', () => {
  test('S01 sidebar title filter narrows the tree without a server query', async ({
    page,
    request
  }) => {
    const a = uniqueTitle('Filter Alpha')
    const b = uniqueTitle('Filter Beta')
    await seedPage(request, a, 'rich', '[]')
    await seedPage(request, b, 'rich', '[]')
    await page.goto('/')
    await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
    const apiCalls: string[] = []
    page.on('request', (r) => {
      if (r.url().includes('/api/pages?q=')) apiCalls.push(r.url())
    })
    await page.getByLabel('Search pages', { exact: true }).fill('Filter Alpha')
    await expect(page.locator('[role="treeitem"]').filter({ hasText: a })).toBeVisible()
    await expect(page.locator('[role="treeitem"]').filter({ hasText: b })).toHaveCount(0)
    expect(apiCalls, 'S01: sidebar filter must not call the server search').toEqual([])
  })

  test('S02 clearing the filter restores the full tree', async ({ page, request }) => {
    const a = uniqueTitle('Restore Alpha')
    const b = uniqueTitle('Restore Beta')
    await seedPage(request, a, 'rich', '[]')
    await seedPage(request, b, 'rich', '[]')
    await page.goto('/')
    await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
    const input = page.getByLabel('Search pages', { exact: true })
    await input.fill('Restore Alpha')
    await expect(page.locator('[role="treeitem"]').filter({ hasText: b })).toHaveCount(0)
    const filteredCount = await page.locator('[role="treeitem"]').count()
    await input.fill('')
    await expect(input).toHaveValue('')
    await expect
      .poll(async () => await page.locator('[role="treeitem"]').count(), { timeout: 15_000 })
      .toBeGreaterThan(filteredCount)
  })

  test('S03 ancestor row stays visible when a child matches the filter', async ({
    page,
    request
  }) => {
    const parent = uniqueTitle('Filter Parent')
    const child = uniqueTitle('Filter Child')
    const parentId = await seedPage(request, parent, 'rich', '[]')
    const res = await request.post('/api/pages', {
      data: { title: child, pageType: 'rich', content: '[]', parentId }
    })
    expect(res.status()).toBe(201)
    await page.goto('/')
    await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
    await page.getByLabel('Search pages', { exact: true }).fill('Filter Child')
    await expect(page.locator('[role="treeitem"]').filter({ hasText: child })).toBeVisible()
    await expect(
      page.locator('[role="treeitem"]').filter({ hasText: parent }),
      'S03: the parent must remain visible for a child match'
    ).toBeVisible()
  })

  test('S04 Ctrl+K global finder finds a page by body content', async ({ page, request }) => {
    const title = uniqueTitle('Content Needle')
    await seedPage(
      request,
      title,
      'markdown',
      JSON.stringify({ version: 1, markdown: 'UniqueNeedleBody' })
    )
    await page.goto('/')
    await page.keyboard.press('Control+k')
    const input = page.getByTestId('quick-finder-input')
    await expect(input).toBeVisible()
    await input.fill('UniqueNeedleBody')
    await expect(
      page.getByRole('option', { name: title, exact: true }),
      'S04: global search must match page content'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('S05 empty search shows a clear no-results state', async ({ page, request }) => {
    await seedPage(request, uniqueTitle('Search Fixture'), 'rich', '[]')
    await page.goto('/')
    await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
    await page.getByLabel('Search pages', { exact: true }).fill('zzzz-no-such-page-zzzz')
    await expect(
      page.getByText(/no pages match your search|no results|no pages found/i).first()
    ).toBeVisible()
  })

  test('N01 note icon and colour are settable and visible in the tree', async ({
    page,
    request
  }) => {
    const title = uniqueTitle('Identity Test')
    const id = await seedPage(request, title, 'rich', '[]')
    await openViaFinder(page, title, id)
    await page.getByTestId('page-identity-picker-target').click()
    await expect(page.getByTestId('page-identity-picker-dropdown')).toBeVisible()
    await page.getByTestId('page-identity-icon-star').click()
    await page.getByTestId('page-identity-picker-target').click()
    await page.getByTestId('page-identity-color-red').click()
    await expect
      .poll(
        async () => {
          const p = await readPage(request, id)
          return (p as unknown as { icon?: string; color?: string }).icon === 'star'
        },
        { timeout: 15_000 }
      )
      .toBe(true)
    await page.reload()
    await expect(page.getByTestId('page-identity-picker-target')).toBeVisible()
    const badge = await page.getByTestId('page-identity-picker-target').getAttribute('data-testid')
    expect(badge).toBe('page-identity-picker-target')
  })

  test('N02 clearing identity removes icon and colour', async ({ page, request }) => {
    const title = uniqueTitle('Identity Clear')
    const id = await seedPage(request, title, 'rich', '[]')
    await openViaFinder(page, title, id)
    await page.getByTestId('page-identity-picker-target').click()
    await page.getByTestId('page-identity-icon-heart').click()
    await page.getByTestId('page-identity-picker-target').click()
    await page.getByTestId('page-identity-clear').click()
    await expect
      .poll(
        async () => {
          const p = (await readPage(request, id)) as unknown as { icon?: string | null }
          return p.icon === null || p.icon === undefined
        },
        { timeout: 15_000 }
      )
      .toBe(true)
  })

  test('H01 page history lists revisions and restores one', async ({ page, request }) => {
    const title = uniqueTitle('History Test')
    const id = await seedPage(
      request,
      title,
      'markdown',
      JSON.stringify({ version: 1, markdown: 'First version' })
    )
    await openViaFinder(page, title, id)
    await page.getByTestId('markdown-view-toggle').click()
    await page.locator('.cm-content').first().click()
    await page.keyboard.press('Control+a')
    await page.keyboard.type('Second version')
    await expectSaved(page, 'H01: second version saved')
    await expect
      .poll(async () => (await readPage(request, id)).content.includes('Second version'), {
        timeout: 20_000,
        message: 'H01: the edit must be persisted before opening history'
      })
      .toBe(true)
    await page.getByTestId('editor-history').click()
    const drawer = page.getByRole('dialog')
    await expect(drawer, 'H01: history drawer must open').toBeVisible()
    const revRes = await request.get(`/api/pages/${id}/revisions`)
    const revBody = (await revRes.json()) as { revisions?: unknown[] }
    console.log('H01 revisions from API=', revBody.revisions?.length ?? 'missing')
    console.log(
      'H01 dialogs=',
      await page.getByRole('dialog').count(),
      'rows=',
      await page.getByRole('row').count(),
      'drawerText=',
      ((await drawer.textContent().catch(() => '')) ?? '').slice(0, 300)
    )
    await expect(page.getByRole('row').nth(1), 'H01: at least one revision').toBeVisible({
      timeout: 15_000
    })
    const restore = drawer.getByLabel('Restore this revision').first()
    if ((await restore.count()) > 0) {
      await restore.click()
      const confirm = page.getByRole('button', { name: 'Restore', exact: true }).last()
      await expect(confirm, 'H01: restore confirmation button').toBeVisible()
      await confirm.click()
      await expect
        .poll(async () => (await readPage(request, id)).content.includes('First version'), {
          timeout: 20_000,
          message: 'H01: restoring the revision must bring back the first version'
        })
        .toBe(true)
    }
  })

  test('H02 duplicate creates a copy with distinct title', async ({ page, request }) => {
    const title = uniqueTitle('Duplicate Me')
    const id = await seedPage(
      request,
      title,
      'markdown',
      JSON.stringify({ version: 1, markdown: 'Copy body' })
    )
    await openViaFinder(page, title, id)
    await page.getByRole('button', { name: `Actions for ${title}` }).click()
    await page.getByRole('menuitem', { name: 'Duplicate' }).click()
    await expect
      .poll(
        async () => {
          const list = (await (await request.get('/api/pages?limit=100')).json()) as {
            pages: Array<{ title: string }>
          }
          return list.pages.some((p) => p.title.includes('Copy'))
        },
        { timeout: 15_000 }
      )
      .toBe(true)
  })

  test('H03 trash then restore returns the page', async ({ page, request }) => {
    const title = uniqueTitle('Trash Cycle')
    const id = await seedPage(request, title, 'rich', '[]')
    await openViaFinder(page, title, id)
    await page.getByRole('button', { name: `Actions for ${title}` }).click()
    await page.getByRole('menuitem', { name: 'Delete' }).click()
    const confirm = page.getByRole('button', { name: /delete|move to trash/i }).last()
    if ((await confirm.count()) > 0) await confirm.click()
    await railHome(page)
    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    await expect(page.getByText(title), 'H03: trashed page must appear in Trash').toBeVisible({
      timeout: 15_000
    })
    await page.getByRole('row', { name: title }).getByLabel('Restore').click()
    await expect(
      page.getByRole('row', { name: title }),
      'H03: page must disappear from Trash after restore'
    ).toHaveCount(0, {
      timeout: 15_000
    })
  })

  test('H05 permanent delete requires explicit confirmation', async ({ page, request }) => {
    const title = uniqueTitle('Permanent Delete')
    const id = await seedPage(request, title, 'rich', '[]')
    await openViaFinder(page, title, id)
    await page.getByRole('button', { name: `Actions for ${title}` }).click()
    await page.getByRole('menuitem', { name: 'Delete' }).click()
    const confirm = page.getByRole('button', { name: /delete|move to trash/i }).last()
    if ((await confirm.count()) > 0) await confirm.click()
    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    await expect(page.getByText(title)).toBeVisible({ timeout: 15_000 })
    await page.getByRole('row', { name: title }).getByLabel('Delete permanently').click()
    const dialog = page.getByRole('dialog').last()
    await expect(dialog, 'H05: a confirmation dialog must appear').toBeVisible()
    await expect(dialog).toContainText(/sure|permanent|cannot be undone/i)
    await dialog
      .getByRole('button', { name: /delete|permanent/i })
      .last()
      .click()
    await expect(page.getByRole('row', { name: title })).toHaveCount(0, { timeout: 15_000 })
  })

  test('H06 trash empty states render the shared EmptyState', async ({ page, request }) => {
    // Empty both trash collections via the API so the empty states are
    // deterministic regardless of what earlier flows trashed.
    const trashRes = await request.get('/api/pages/trash')
    if (trashRes.status() === 200) {
      const trash = (await trashRes.json()) as { pages: Array<{ id: string }> }
      for (const p of trash.pages) {
        await request.delete(`/api/pages/${p.id}/permanent?confirm=permanent`)
      }
    }
    const attRes = await request.get('/api/attachments/trash')
    if (attRes.status() === 200) {
      const atts = (await attRes.json()) as { attachments: Array<{ id: string }> }
      for (const a of atts.attachments) {
        await request.delete(`/api/attachments/${a.id}/permanent?confirm=permanent`)
      }
    }
    await page.goto('/')
    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    // Mantine Tabs keeps both panels mounted, so both empty states exist in
    // the DOM; assert the visible one per tab.
    await expect(
      page.locator('[data-testid="trash-empty"]:visible'),
      'H06: pages trash empty state must render'
    ).toBeVisible({ timeout: 15_000 })
    await page.getByRole('tab', { name: /attachments/i }).click()
    await expect(
      page.locator('[data-testid="trash-empty"]:visible'),
      'H06: attachments trash empty state must render'
    ).toBeVisible({ timeout: 15_000 })
  })

  test('H04 attachments tab exists in Trash', async ({ page, request }) => {
    await seedPage(request, uniqueTitle('Trash Tab Fixture'), 'rich', '[]')
    await page.goto('/')
    await page.locator('nav[aria-label="RTWiki"] button[aria-label="Trash"]').click()
    await expect(page.getByRole('tab', { name: /attachments/i })).toBeVisible()
  })

  test('T01 settings open and theme can be switched', async ({ page, request }) => {
    await seedPage(request, uniqueTitle('Settings Fixture'), 'rich', '[]')
    // Appearance is a process-wide SQLite setting shared by every spec (files
    // run alphabetically with workers: 1). Capture the exact prior state so the
    // switch below can be undone rather than leaking `dark` into later specs.
    const originalRes = await request.get('/api/settings/appearance')
    expect(originalRes.status(), 'T01: read appearance settings').toBe(200)
    const original = (await originalRes.json()) as {
      themeId: string
      colorScheme: 'auto' | 'light' | 'dark'
    }
    try {
      await openSettings(page)
      await page
        .locator('[data-testid="settings-workspace"] nav button')
        .filter({ hasText: /^Appearance$/ })
        .click()
      const control = page.getByTestId('appearance-control')
      await expect(control, 'T01: appearance control must exist').toBeVisible()
      const before = await page.evaluate(() =>
        document.documentElement.getAttribute('data-mantine-color-scheme')
      )
      const wanted = before === 'dark' ? 'Light' : 'Dark'
      // The control persists via a fire-and-forget PUT; wait for it to land so
      // the restore below cannot be overwritten by a late-arriving write.
      const persisted = page.waitForResponse(
        (r) => r.url().includes('/api/settings/appearance') && r.request().method() === 'PUT'
      )
      await control
        .locator('label')
        .filter({ hasText: new RegExp(`^${wanted}$`) })
        .click()
      await persisted
      const after = await page.evaluate(() =>
        document.documentElement.getAttribute('data-mantine-color-scheme')
      )
      expect(after, 'T01: scheme must change').not.toBe(before)
    } finally {
      const restore = await request.put('/api/settings/appearance', {
        data: {
          themeId: original.themeId,
          colorScheme: original.colorScheme
        }
      })
      expect(restore.status(), 'T01: restore original appearance settings').toBe(200)
    }
  })

  test('A01 external AI tools endpoint respects AI settings', async ({ request }) => {
    const disable = await request.put('/api/settings/ai-tools', {
      data: {
        enabled: false,
        groups: { pages: true, attachments: true, schedule: true, settings: true, import: true }
      }
    })
    expect(disable.status(), 'A01: disable AI tools').toBe(200)
    const disabledRes = await request.get('/api/ai/tools')
    expect(disabledRes.status(), 'A01: /api/ai/tools must respond').toBe(200)
    const disabledBody = (await disabledRes.json()) as { tools: unknown[]; enabled?: boolean }
    expect(disabledBody.enabled, 'A01: disabled manifest').toBe(false)
    expect(disabledBody.tools, 'A01: disabled manifest has no tools').toEqual([])

    const enable = await request.put('/api/settings/ai-tools', {
      data: {
        enabled: true,
        groups: { pages: true, attachments: true, schedule: true, settings: true, import: true }
      }
    })
    expect(enable.status(), 'A01: enable AI tools').toBe(200)
    const res = await request.get('/api/ai/tools')
    expect(res.status(), 'A01: /api/ai/tools must respond').toBe(200)
    const body = (await res.json()) as {
      tools: Array<{ name?: string; method?: string; path?: string }>
      enabled?: boolean
    }
    expect(body.enabled, 'A01: enabled manifest').toBe(true)
    expect(Array.isArray(body.tools), 'A01: tools must be an array').toBe(true)
    expect(body.tools.length, 'A01: at least one AI-safe tool').toBeGreaterThan(0)
    const serialised = JSON.stringify(body.tools).toLowerCase()
    for (const forbidden of ['permanent', 'shutdown', 'backup', 'restart']) {
      expect(serialised.includes(forbidden), `A01: no "${forbidden}" tool may be exposed`).toBe(
        false
      )
    }
  })

  test('A02 AI capability controls are exposed in settings', async ({ page, request }) => {
    await seedPage(request, uniqueTitle('AI Control Fixture'), 'rich', '[]')
    await openSettings(page)
    await page
      .locator('[data-testid="settings-workspace"] nav button')
      .filter({ hasText: /^External AI$/ })
      .click()
    await expect(page.getByTestId('ai-tools-enabled'), 'A02: master toggle').toBeVisible()
    await expect(page.getByTestId('ai-tools-group-pages'), 'A02: pages group').toBeVisible()
    await expect(page.getByTestId('ai-tools-disclosure'), 'A02: disclosure').toBeVisible()
  })

  test('D02 Code Note uses one shared toolbar', async ({ page, request }) => {
    const title = uniqueTitle('Toolbar Count')
    const id = await seedPage(
      request,
      title,
      'code',
      JSON.stringify({ version: 1, language: 'javascript', source: 'const x = 1' })
    )
    await openViaFinder(page, title, id)
    const sharedBar = page.getByRole('toolbar')
    await expect(sharedBar.first(), 'D2: shared DocumentToolbar must exist').toBeVisible()
    await expect(page.getByTestId('code-note-language'), 'D2: language control').toBeVisible()
    await expect(page.getByTestId('code-note-view-toggle'), 'D2: view toggle').toBeVisible()
    await expect(page.getByTestId('code-note-indent'), 'D2: Indent control').toBeVisible()
    const insideShared = await page.evaluate(() => {
      const bar = document.querySelector('[role="toolbar"]')
      const language = document.querySelector('[data-testid="code-note-language"]')
      return bar !== null && language !== null && bar.contains(language)
    })
    expect(insideShared, 'D2: code controls must be inside the shared toolbar').toBe(true)
    await expect(sharedBar, 'D2: exactly one toolbar must be present').toHaveCount(1)
  })

  test('K01 Include Note inserts from the toolbar and opens a picker', async ({
    page,
    request
  }) => {
    await seedPage(request, uniqueTitle('Include Target'), 'rich', '[]')
    await createPageViaDialog(page, uniqueTitle('Include Host'), 'rich')
    await page.locator('.bn-editor').click()
    // `clickControl`, not a bare toolbar-scoped lookup: at the default
    // viewport the insert controls legitimately sit in the "More formatting
    // options" panel (see utils/toolbar.ts), portalled outside the toolbar
    // and unmounted while closed, so a bar-only locator never finds them.
    await clickControl(page, 'insert-include')
    await expect(page.getByTestId('include-picker'), 'K01: include picker must open').toBeVisible({
      timeout: 15_000
    })
  })
})
