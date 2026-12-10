import { type APIRequestContext, expect, type Page } from '@playwright/test'

/**
 * Shared helpers for the runtime audit specs.
 *
 * These specs drive the real UI. The API is used only to seed fixtures and to
 * read back what the UI claims to have saved — never as a substitute for a user
 * journey. Every assertion carries a journey id and a step number so a failure
 * can be reported with the exact step that broke.
 */

let seq = 0

export function uniqueTitle(base: string): string {
  seq += 1
  return `${base} ${Date.now()}-${seq}`
}

/** Seed a page through the API. Setup only — the journey itself uses the UI. */
export async function seedPage(
  request: APIRequestContext,
  title: string,
  pageType: string,
  content: string
): Promise<string> {
  const res = await request.post('/api/pages', {
    data: { title, pageType, content }
  })
  expect(res.status(), `seed ${pageType} page must be created`).toBe(201)
  const body = (await res.json()) as { page: { id: string } }
  return body.page.id
}

/** Create a page through the real New Page dialog. */
export async function createPageViaDialog(
  page: Page,
  title: string,
  pageType: string
): Promise<void> {
  await page.goto('/')
  await page.locator('[aria-label="New page"]').first().click()
  const dialog = page.getByRole('dialog')
  await expect(dialog, 'J-create: New page dialog must open').toBeVisible()
  await dialog.getByLabel('Title').fill(title)
  await dialog.getByTestId(`new-page-type-${pageType}`).click()
  await dialog.getByRole('button', { name: 'Create', exact: true }).click()
  await expect(dialog, 'J-create: dialog must close after Create').toHaveCount(0)
}

/** Open a page through the Ctrl+K finder (works at any database size). */
export async function openViaFinder(page: Page, title: string, pageId?: string): Promise<void> {
  // The finder is a shell overlay; make sure the app is loaded first. Callers
  // that already navigated are unaffected by an idempotent goto.
  await page.goto('/')
  const input = page.getByTestId('quick-finder-input')
  if (await input.isVisible().catch(() => false)) {
    await page.keyboard.press('Escape')
    await expect(input).toHaveCount(0)
  }
  await page.keyboard.press('Control+k')
  await expect(input, 'J-open: finder must open').toBeVisible()
  await input.fill(title)
  const option = pageId
    ? page.getByTestId(`quick-finder-option-${pageId}`)
    : page.getByRole('option', { name: title, exact: true })
  await expect(option, `J-open: finder must offer "${title}"`).toBeVisible({ timeout: 15_000 })
  await option.click()
  await expect(input, 'J-open: finder must close after choosing').toHaveCount(0)
}

/** Wait for the status bar to report a clean save. */
export async function expectSaved(page: Page, label: string): Promise<void> {
  await expect(
    page.locator('[data-testid="workspace-status-bar"]').filter({ hasText: 'Saved' }),
    `${label}: status bar must reach Saved`
  ).toBeVisible({ timeout: 15_000 })
}

/** Read a page's stored content through the API (readback, not a substitute for UI). */
export async function readPage(
  request: APIRequestContext,
  id: string
): Promise<{ title: string; pageType: string; content: string; version: number }> {
  const res = await request.get(`/api/pages/${id}`)
  expect(res.status(), `readback of ${id} must succeed`).toBe(200)
  const body = (await res.json()) as {
    page: { title: string; pageType: string; content: string; version: number }
  }
  return body.page
}

/** Drive the hidden file input that the tree context menu opens. */
export async function importViaInput(
  page: Page,
  files: Array<{ name: string; mimeType: string; buffer: Buffer }>
): Promise<void> {
  await page.goto('/')
  const input = page.locator('input[type="file"]').first()
  await expect(input, 'J-import: file input must exist').toHaveCount(1)
  await input.setInputFiles(
    files.map((file) => ({ name: file.name, mimeType: file.mimeType, buffer: file.buffer }))
  )
}

/** Take a failure screenshot at a deterministic path. */
export async function shot(page: Page, name: string): Promise<string> {
  const path = `test-results/audit/${name}.png`
  await page.screenshot({ path, fullPage: true })
  return path
}

/** Assert a visible element, with a journey/step message and a screenshot on failure. */
export async function visible(
  page: Page,
  locator: import('@playwright/test').Locator,
  message: string,
  shotName: string
): Promise<void> {
  try {
    await expect(locator, message).toBeVisible({ timeout: 15_000 })
  } catch (err) {
    await shot(page, shotName)
    throw err
  }
}
