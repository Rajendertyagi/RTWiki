import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, type Page, test } from '@playwright/test'
import {
  buildCfbFixture,
  buildOdpFixture,
  buildOdsFixture,
  buildOdtFixture,
  ODP_TOKEN,
  ODS_TOKEN,
  ODT_TOKEN,
  RTF_FIXTURE_TEXT,
  RTF_TOKEN,
  TSV_FIXTURE_TEXT,
  TSV_TOKEN
} from '../utils/office-fixtures.js'
import { createPageViaDialog, openViaFinder, uniqueTitle } from './audit-helpers.js'

/**
 * Phase 2 (ADR-038): in-app editing for DOCX/XLSX/PPTX only, atomic save-back
 * through the real revision endpoint, and the Save/Discard/Cancel navigation
 * guard. Fixtures are small synthetic files authored for this repo
 * (tests/fixtures/office-spike/).
 */
const FIX = join(process.cwd(), 'tests', 'fixtures', 'office-spike')
const DOCX_MIME = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
const XLSX_MIME = 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
const PPTX_MIME = 'application/vnd.openxmlformats-officedocument.presentationml.presentation'

/**
 * Every page this spec creates carries this prefix (uniqueTitle suffixes
 * appended). The shared throwaway DB accumulates pages across specs, and
 * ~15-20 pages per run here push tree rows outside the virtualized window
 * for later specs — so afterEach deletes exactly this spec's pages.
 */
const SPEC_PREFIX = 'FileNoteEdit '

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

function fixture(name: string): Buffer {
  return readFileSync(join(FIX, name))
}

/** Opens the File Note ••• actions menu (Track C1: secondary actions live there). */
async function openFileNoteMenu(page: Page): Promise<void> {
  await page.getByTestId('file-note-more-menu').click()
}

async function uploadFixture(
  page: Page,
  file: string,
  mime: string
): Promise<{ title: string; pageId: string }> {
  const title = uniqueTitle(`${SPEC_PREFIX}${file}`)
  await createPageViaDialog(page, title, 'file')
  await openViaFinder(page, title)
  await expect(page.getByTestId('file-note-workspace')).toBeVisible()
  await page.getByTestId('file-note-file-input').setInputFiles({
    name: file,
    mimeType: mime,
    buffer: fixture(file)
  })
  await openFileNoteMenu(page)
  await expect(page.getByTestId('file-note-download')).toBeVisible({ timeout: 20_000 })
  await page.keyboard.press('Escape')
  await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
  await page.waitForTimeout(2500)
  return { title, pageId: '' }
}

/** The flush prompt dialog (Mantine Modal root has no box; assert the dialog). */
function flushDialog(page: Page) {
  return page.getByRole('dialog', { name: /unsaved changes/i })
}

/** Navigates via the finder WITHOUT reloading (a reload would bypass the flush guard). */
async function navigateViaFinder(page: Page, title: string): Promise<void> {
  await page.keyboard.press('Control+k')
  const input = page.getByTestId('quick-finder-input')
  await expect(input).toBeVisible()
  await input.fill(title)
  await page.getByRole('option', { name: title, exact: true }).click()
}

async function pageIdByTitle(page: Page, title: string): Promise<string> {
  const list = (await (await page.request.get('/api/pages?limit=100')).json()) as {
    pages: Array<{ id: string; title: string }>
  }
  return list.pages.find((p) => p.title === title)?.id as string
}

async function expectSearchable(page: Page, pageId: string, token: string): Promise<void> {
  await expect
    .poll(
      async () => {
        const res = await page.request.get(`/api/pages?q=${encodeURIComponent(token)}`)
        const body = await res.text()
        return body.includes(pageId)
      },
      { timeout: 20_000, message: `edited token ${token} must be searchable` }
    )
    .toBe(true)
}

async function editDocx(page: Page, token: string): Promise<void> {
  // Always-editable (Track H, ADR-045): office documents open in edit mode —
  // there is no Edit toggle to click.
  await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
  await page.getByText('SPIKE_TOKEN_DOCX paragraph text for extraction.').click()
  await page.keyboard.press('End')
  await page.keyboard.type(` ${token}`)
  await expect(page.getByTestId('file-note-save-button')).toBeEnabled({ timeout: 15_000 })
}

test.describe('File Note Phase 2 editing', () => {
  test('DOCX: edit → Save → reload → edited token searchable', async ({ page }) => {
    test.setTimeout(180_000)
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    // Track H chrome: no RTWiki rich-text toolbar row on a File Note page;
    // the engine's own toolbar is present, and the host action strip shows.
    await expect(page.getByTestId('rich-toolbar-row')).toHaveCount(0)
    await expect(page.getByTestId('file-note-action-strip')).toBeVisible()
    await expect(page.getByTestId('file-note-viewer').locator('.de-ebar').first()).toBeVisible({
      timeout: 20_000
    })
    await editDocx(page, 'EDITED_TOKEN_DOCX_P2')
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText('EDITED_TOKEN_DOCX_P2', {
      timeout: 20_000
    })
    // Post-reload the document reopens editable (editable initial state).
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('status-file-badge')).toContainText('DOCX')
    await expectSearchable(page, pageId, 'EDITED_TOKEN_DOCX_P2')
  })

  test('XLSX: edit → Save → reload → edited token searchable', async ({ page }) => {
    test.setTimeout(180_000)
    const { title } = await uploadFixture(page, 'sample.xlsx', XLSX_MIME)
    const pageId = await pageIdByTitle(page, title)
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    await page.getByText('SPIKE_TOKEN_XLSX').first().click()
    await page.keyboard.type('EDITED_TOKEN_XLSX_P2')
    await page.keyboard.press('Enter')
    await expect(page.getByTestId('file-note-save-button')).toBeEnabled({ timeout: 15_000 })
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText('EDITED_TOKEN_XLSX_P2', {
      timeout: 20_000
    })
    await expectSearchable(page, pageId, 'EDITED_TOKEN_XLSX_P2')
  })

  test('PPTX: edit → Save → reload → edited token searchable', async ({ page }) => {
    test.setTimeout(180_000)
    const { title } = await uploadFixture(page, 'sample.pptx', PPTX_MIME)
    const pageId = await pageIdByTitle(page, title)
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    await page.getByText('Body text here.').click()
    await page.keyboard.press('End')
    await page.keyboard.type(' EDITED_TOKEN_PPTX_P2')
    await expect(page.getByTestId('file-note-save-button')).toBeEnabled({ timeout: 15_000 })
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText('EDITED_TOKEN_PPTX_P2', {
      timeout: 20_000
    })
    await expectSearchable(page, pageId, 'EDITED_TOKEN_PPTX_P2')
  })

  test('PDF and CSV are strictly view-only (no engine toolbar, fixed strip)', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.pdf', 'application/pdf')
    await expect(page.getByTestId('file-note-viewer')).toContainText('SPIKE_TOKEN_PDF')
    await expect(page.getByTestId('file-note-save-button')).toHaveCount(0)
    await expect(page.locator('[aria-readonly="true"]')).toBeVisible()
    // View-only formats show no engine toolbar controls, but the host action
    // strip keeps its fixed height so the layout does not jump.
    await expect(page.getByTestId('file-note-viewer').locator('.de-ebar')).toHaveCount(0)
    await expect(page.getByTestId('file-note-action-strip')).toBeVisible()
    const pdfStripHeight = (await page.getByTestId('file-note-action-strip').boundingBox())?.height

    await uploadFixture(page, 'sample.csv', 'text/csv')
    await expect(page.getByTestId('file-note-viewer')).toContainText('SPIKE_TOKEN_CSV')
    await expect(page.getByTestId('file-note-save-button')).toHaveCount(0)
    await expect(page.getByTestId('file-note-viewer').locator('.de-ebar')).toHaveCount(0)
    const csvStripHeight = (await page.getByTestId('file-note-action-strip').boundingBox())?.height
    expect(csvStripHeight).toBe(pdfStripHeight)
  })

  test('409 stale-version conflict keeps edits and shows the conflict message', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    await editDocx(page, 'EDITED_TOKEN_CONFLICT_P2')
    // Bump the server version behind the editor's back.
    const detail = (await (await page.request.get(`/api/pages/${pageId}`)).json()) as {
      page?: { version?: number }
      version?: number
    }
    const version = detail.page?.version ?? detail.version ?? 1
    const form = new FormData()
    form.append('file', new Blob([new Uint8Array(fixture('sample.docx'))]), 'sample.docx')
    form.append('pageId', pageId)
    form.append('expectedVersion', String(version))
    form.append('displayName', 'sample.docx')
    form.append('detectedFormat', DOCX_MIME)
    const bump = await page.request.post('/api/import/file-note-revision', { multipart: form })
    expect(bump.status()).toBe(200)
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByText(/changed elsewhere/).first()).toBeVisible({ timeout: 20_000 })
    // Dirty retained: Save is still enabled and we are still editing.
    await expect(page.getByTestId('file-note-save-button')).toBeEnabled()
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible()
  })

  test('guard Cancel: stays on page with no pending-flush banner', async ({ page }) => {
    test.setTimeout(180_000)
    const otherTitle = uniqueTitle(`${SPEC_PREFIX}Guard Other`)
    await createPageViaDialog(page, otherTitle, 'rich')
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    await editDocx(page, 'EDITED_TOKEN_GUARD_CANCEL')
    await navigateViaFinder(page, otherTitle)
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-cancel').click()
    await expect(flushDialog(page)).toBeHidden()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible()
    await expect(page.getByTestId('pending-flush-error')).toHaveCount(0)
    expect(title).toContain('Edit sample.docx')
  })

  test('guard Cancel on Settings navigation: stays on page, no banner (regression)', async ({
    page
  }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    await editDocx(page, 'EDITED_TOKEN_GUARD_SETTINGS')
    await page.getByRole('navigation', { name: 'RTWiki' }).getByLabel('Settings').click()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-cancel').click()
    await expect(flushDialog(page)).toBeHidden()
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await expect(page.getByTestId('pending-flush-error')).toHaveCount(0)
  })

  test('guard Discard: navigates away without saving', async ({ page }) => {
    test.setTimeout(180_000)
    const otherTitle = uniqueTitle(`${SPEC_PREFIX}Guard Discard Other`)
    await createPageViaDialog(page, otherTitle, 'rich')
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    await editDocx(page, 'EDITED_TOKEN_GUARD_DISCARD')
    await navigateViaFinder(page, otherTitle)
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-discard').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
    await expect(page.getByTestId('file-note-viewer')).toHaveCount(0)
    const res = await page.request.get(
      `/api/pages?q=${encodeURIComponent('EDITED_TOKEN_GUARD_DISCARD')}`
    )
    expect(await res.text()).not.toContain(pageId)
  })

  test('guard Save: saves, then navigates; token searchable', async ({ page }) => {
    test.setTimeout(180_000)
    const otherTitle = uniqueTitle(`${SPEC_PREFIX}Guard Save Other`)
    await createPageViaDialog(page, otherTitle, 'rich')
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    await editDocx(page, 'EDITED_TOKEN_GUARD_SAVE')
    await navigateViaFinder(page, otherTitle)
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-save').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 30_000 })
    await expect(page.getByTestId('file-note-viewer')).toHaveCount(0)
    await expectSearchable(page, pageId, 'EDITED_TOKEN_GUARD_SAVE')
  })

  test('typing during a held save flight does not land (inert overlay, Track H)', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const otherTitle = uniqueTitle(`${SPEC_PREFIX}Saveflight Other`)
    await createPageViaDialog(page, otherTitle, 'rich')
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    await editDocx(page, 'EDITED_TOKEN_SAVEFLIGHT_A')
    // Hold the revision endpoint so the save flight stays open
    // deterministically while we type into the (inert) viewer.
    let releaseSave: () => void = () => {}
    const saveGate = new Promise<void>((resolve) => {
      releaseSave = resolve
    })
    let revisionRequests = 0
    await page.route('**/api/import/file-note-revision', async (route) => {
      revisionRequests++
      await saveGate
      await route.continue()
    })
    // Focus the editor, then save with Ctrl+S while it keeps focus: if the
    // inert overlay were absent, the token typed below would reach the
    // editor — its absence after the flight proves the overlay, not merely
    // that focus sat on the Save button.
    await page.locator('[contenteditable="true"]').first().click()
    await page.keyboard.press('End')
    await page.keyboard.press('Control+s')
    await expect.poll(() => revisionRequests).toBe(1)
    // The viewer container is inert for the whole flight (ADR-045).
    await expect
      .poll(async () =>
        page.getByTestId('file-note-viewer').evaluate((el) => (el as HTMLElement).inert)
      )
      .toBe(true)
    await page.keyboard.type(' EDITED_TOKEN_SAVEFLIGHT_B')
    releaseSave()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    await page.unroute('**/api/import/file-note-revision')
    // Token A (in the snapshot) is committed and searchable; B never landed —
    // not in the document, not searchable, and no error surfaced.
    await expectSearchable(page, pageId, 'EDITED_TOKEN_SAVEFLIGHT_A')
    const resB = await page.request.get(
      `/api/pages?q=${encodeURIComponent('EDITED_TOKEN_SAVEFLIGHT_B')}`
    )
    expect(await resB.text()).not.toContain(pageId)
    await expect(page.getByTestId('file-note-viewer')).toContainText('EDITED_TOKEN_SAVEFLIGHT_A', {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-viewer')).not.toContainText(
      'EDITED_TOKEN_SAVEFLIGHT_B',
      { timeout: 15_000 }
    )
    await expect(page.getByTestId('file-note-viewer-error')).toHaveCount(0)
    // Post-save reload re-enters edit mode automatically (editable initial
    // state) — no toggle click needed.
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    // Dirty tracking still works normally after the save-back reload: type
    // more, and navigation must prompt.
    await editDocx(page, 'EDITED_TOKEN_AFTER_SAVE')
    await navigateViaFinder(page, otherTitle)
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-discard').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
  })

  test('engine formatting persists after save', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    // The engine toolbar is the page toolbar for File Notes (Track H).
    await expect(page.getByTestId('file-note-viewer').locator('.de-ebar').first()).toBeVisible({
      timeout: 20_000
    })
    const token = 'BOLD_TOKEN_FORMAT'
    await page.getByText('SPIKE_TOKEN_DOCX paragraph text for extraction.').click()
    await page.keyboard.press('End')
    await page.keyboard.type(` ${token}`)
    // Select exactly the typed token and apply the engine's bold command
    // (Ctrl+B → formatBold). Keyboard selection avoids depending on the
    // toolbar's overflow layout, which collapses buttons into a More menu
    // at narrow widths.
    for (let i = 0; i < token.length; i++) {
      await page.keyboard.press('Shift+ArrowLeft')
    }
    await page.keyboard.press('Control+b')
    await expect(page.getByTestId('file-note-save-button')).toBeEnabled({ timeout: 15_000 })
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText(token, { timeout: 20_000 })
    // The reloaded document renders the token bold: some ancestor of its
    // text node is <strong>/<b> or carries a bold computed weight.
    const tokenIsBold = await page.getByTestId('file-note-viewer').evaluate((root, text) => {
      const isBoldWeight = (weight: string): boolean => {
        if (weight === 'bold' || weight === 'bolder') return true
        const numeric = Number.parseInt(weight, 10)
        return !Number.isNaN(numeric) && numeric >= 600
      }
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
      let node: Node | null = walker.nextNode()
      while (node !== null) {
        const nodeText = node.textContent ?? ''
        if (nodeText.trim() !== '' && (nodeText.includes(text) || text.includes(nodeText.trim()))) {
          let el: HTMLElement | null = node.parentElement
          while (el !== null && el !== root) {
            if (el.tagName === 'STRONG' || el.tagName === 'B') return true
            if (isBoldWeight(window.getComputedStyle(el).fontWeight)) return true
            el = el.parentElement
          }
        }
        node = walker.nextNode()
      }
      return false
    }, token)
    expect(tokenIsBold).toBe(true)
  })

  test('save during an upload revision is ignored (no second revision)', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    await editDocx(page, 'EDITED_TOKEN_UPLOAD_GUARD')
    // Hold the upload revision response so the upload window stays open
    // deterministically while a Save is attempted inside it.
    let releaseUpload: () => void = () => {}
    const uploadGate = new Promise<void>((resolve) => {
      releaseUpload = resolve
    })
    let revisionRequests = 0
    await page.route('**/api/import/file-note-revision', async (route) => {
      revisionRequests++
      await uploadGate
      await route.continue()
    })
    // Start an upload revision (same fixture bytes) and, while it is held
    // in flight, click Save. The mutual-exclusion guard must ignore it:
    // no second revision request, no conflict.
    await page.getByTestId('file-note-file-input').setInputFiles({
      name: 'sample.docx',
      mimeType: DOCX_MIME,
      buffer: fixture('sample.docx')
    })
    // Poll until the held upload request is actually in flight, then try Save.
    await expect.poll(() => revisionRequests).toBe(1)
    await page.getByTestId('file-note-save-button').click()
    await page.waitForTimeout(500)
    expect(revisionRequests).toBe(1)
    releaseUpload()
    // Uploaded revision renders; no conflict/action error from a second save.
    await expect(page.getByTestId('file-note-viewer')).toContainText(
      'SPIKE_TOKEN_DOCX paragraph text for extraction.',
      { timeout: 20_000 }
    )
    await expect(page.getByText(/changed elsewhere/)).toHaveCount(0)
    // The uploaded revision reloads editable (always-editable model).
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 15_000 })
    expect(revisionRequests).toBe(1)
  })

  test('convert while dirty prompts flush; Cancel keeps the file note', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    await editDocx(page, 'EDITED_TOKEN_CONVERT_CANCEL')
    await openFileNoteMenu(page)
    await page.getByTestId('file-note-convert-html').click()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-cancel').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
    // Still a file note, still editing: conversion did not happen.
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible()
  })

  test('convert after flush-save shows notice and stays a file note', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    await editDocx(page, 'EDITED_TOKEN_CONVERT_SAVE')
    await openFileNoteMenu(page)
    await page.getByTestId('file-note-convert-html').click()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-save').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 30_000 })
    // Save happened (version moved), so conversion stopped with a notice
    // instead of converting against a stale version.
    await expect(page.getByText(/Changes saved\. Click "Convert to HTML page" again/)).toBeVisible({
      timeout: 15_000
    })
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    // Editable again after the flush save-back reload (Track H).
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 15_000 })
  })

  test('popstate back prompts flush and restores URL on Cancel (popstate regression)', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const otherTitle = uniqueTitle(`${SPEC_PREFIX}Popstate Other`)
    await createPageViaDialog(page, otherTitle, 'rich')
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    // Build a deterministic same-document history tail [..., other, file,
    // other, file] via finder pushes (clean navigations). Earlier entries
    // come from goto() helpers and are not relied on.
    await navigateViaFinder(page, otherTitle)
    await navigateViaFinder(page, title)
    await navigateViaFinder(page, otherTitle)
    await navigateViaFinder(page, title)
    await editDocx(page, 'EDITED_TOKEN_POPSTATE')
    // Browser Back must flush-gate like finder navigation: dirty prompts.
    await page.goBack()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-cancel').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
    // Cancel restores the file note's URL and keeps the viewer mounted.
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await expect.poll(() => page.url()).toContain(pageId)
    // Back to the previous file entry is a same-page no-op (no prompt);
    // Back again reaches the rich entry and prompts.
    await page.goBack()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await page.goBack()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-discard').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
    await expect(page.getByTestId('file-note-viewer')).toHaveCount(0)
    // Landed on the rich page, not merely away from the file note.
    await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 15_000 })
  })

  test('re-entrant popstate during flush dialog does not hang (popstate regression)', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const otherTitle = uniqueTitle(`${SPEC_PREFIX}Popstate Reentrant Other`)
    await createPageViaDialog(page, otherTitle, 'rich')
    const { title } = await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const pageId = await pageIdByTitle(page, title)
    // Deterministic same-document history tail [..., other, file, other,
    // file] via finder pushes (clean navigations).
    await navigateViaFinder(page, otherTitle)
    await navigateViaFinder(page, title)
    await navigateViaFinder(page, otherTitle)
    await navigateViaFinder(page, title)
    await editDocx(page, 'EDITED_TOKEN_POPSTATE_REENTRANT')
    await page.goBack()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    // Second Back while the flush dialog is open: queued as pending, not
    // dropped and not allowed to orphan the first flush. Its target is the
    // previous file entry, so after Cancel restores the file URL the
    // pending processing correctly no-ops (same page) and clears the refs.
    await page.goBack()
    await page.getByTestId('file-note-flush-cancel').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await expect.poll(() => page.url()).toContain(pageId)
    // Popstate refs cleared: Back to the previous file entry is a same-page
    // no-op; Back again still prompts.
    await page.goBack()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible()
    await page.goBack()
    await expect(flushDialog(page)).toBeVisible({ timeout: 15_000 })
    await page.getByTestId('file-note-flush-discard').click()
    await expect(flushDialog(page)).toBeHidden({ timeout: 15_000 })
    await expect(page.getByTestId('file-note-viewer')).toHaveCount(0)
    await expect(page.getByTestId('rich-editor')).toBeVisible({ timeout: 15_000 })
  })

  test('status badge clears on File Note to Code Note transition (caret shows instead)', async ({
    page
  }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    await expect(page.getByTestId('status-file-badge')).toContainText('DOCX')
    const codeTitle = uniqueTitle(`${SPEC_PREFIX}CodeTransition`)
    await createPageViaDialog(page, codeTitle, 'code')
    await openViaFinder(page, codeTitle)
    await expect(page.locator('.cm-editor')).toBeVisible({ timeout: 20_000 })
    await page.locator('.cm-content').click()
    await page.keyboard.type('hello')
    await expect(page.getByTestId('status-file-badge')).toHaveCount(0)
    await expect(page.getByTestId('status-caret-position')).toBeVisible({ timeout: 15_000 })
  })

  test('engine theme tokens reach the viewer root in light and dark', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const rootStyle = (): Promise<string> =>
      page
        .locator('.de-root')
        .first()
        .evaluate((el) => el.getAttribute('style') ?? '')
    await expect.poll(rootStyle).toContain('--de-bg')
    expect(await rootStyle()).toContain('var(--mantine-color-body)')

    await page.emulateMedia({ colorScheme: 'dark' })
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect.poll(rootStyle).toContain('--de-bg')
    expect(await rootStyle()).toContain('var(--mantine-color-body)')
  })

  test('New Page dialog blank Document opens in Edit mode and persists typed text', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = uniqueTitle(`${SPEC_PREFIX}BlankDialog`)
    await page.goto('/')
    await page.locator('[aria-label="New page"]').first().click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Title').fill(title)
    await dialog.getByTestId('new-page-type-file').click()
    await dialog.getByTestId('new-page-blank-docx').click()
    await expect(page.getByTestId('file-note-workspace')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    // Opened straight into Edit mode.
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    // Click the editable surface itself (the blank page's only paragraph);
    // clicking the viewer centre can miss the caret line entirely.
    await page.locator('[contenteditable="true"]').first().click()
    await page.keyboard.type('BlankDocxToken')
    await expect(page.getByTestId('file-note-save-button')).toBeEnabled({ timeout: 15_000 })
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    const pageId = await pageIdByTitle(page, title)
    await expectSearchable(page, pageId, 'BlankDocxToken')
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText('BlankDocxToken', {
      timeout: 20_000
    })
    // Always-editable (Track H): the remount after reload opens editable
    // again by construction — no one-shot start-editing flag exists.
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
  })

  test('empty File Note quick-create Spreadsheet opens in Edit mode and saves', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = uniqueTitle(`${SPEC_PREFIX}BlankQuick`)
    await createPageViaDialog(page, title, 'file')
    await openViaFinder(page, title)
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await page.getByTestId('file-note-new-xlsx').click()
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    // Type into the formula bar ("Cell content"): a blank sheet has no
    // rendered cell elements to click, and the bar commits on Enter.
    await page.getByRole('textbox', { name: 'Cell content' }).click()
    await page.keyboard.type('BlankXlsxToken')
    await page.keyboard.press('Enter')
    await expect(page.getByTestId('file-note-save-button')).toBeEnabled({ timeout: 15_000 })
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    const pageId = await pageIdByTitle(page, title)
    await expectSearchable(page, pageId, 'BlankXlsxToken')
  })

  test('empty File Note quick-create Presentation opens in the engine and enters Edit mode', async ({
    page
  }) => {
    test.setTimeout(180_000)
    const title = uniqueTitle(`${SPEC_PREFIX}BlankPptx`)
    await createPageViaDialog(page, title, 'file')
    await openViaFinder(page, title)
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await page.getByTestId('file-note-new-pptx').click()
    // Engine validity gate: the generated blank PPTX opens and renders a
    // slide (no error alert), editable by construction (Track H).
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer').locator('.de-slide').first()).toBeVisible({
      timeout: 20_000
    })
    await expect(page.locator('[aria-readonly="false"]')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer-error')).toHaveCount(0)
  })

  test('failed blank confirm creates no page', async ({ page, request }) => {
    test.setTimeout(180_000)
    const before = (
      (await (await request.get('/api/pages?limit=100')).json()) as {
        pages: unknown[]
      }
    ).pages.length
    await page.route('**/api/import/confirm', async (route) => {
      await route.fulfill({
        status: 500,
        contentType: 'application/json',
        body: JSON.stringify({ error: 'boom-confirm-failed' })
      })
    })
    await page.goto('/')
    await page.locator('[aria-label="New page"]').first().click()
    const dialog = page.getByRole('dialog')
    await dialog.getByTestId('new-page-type-file').click()
    await dialog.getByTestId('new-page-blank-docx').click()
    await expect(page.getByText('boom-confirm-failed')).toBeVisible({ timeout: 15_000 })
    const after = (
      (await (await request.get('/api/pages?limit=100')).json()) as {
        pages: unknown[]
      }
    ).pages.length
    expect(after).toBe(before)
    await page.unroute('**/api/import/confirm')
  })

  async function uploadGeneratedFile(
    page: Page,
    name: string,
    mimeType: string,
    buffer: Buffer
  ): Promise<void> {
    const title = uniqueTitle(`${SPEC_PREFIX}Gen ${name}`)
    await createPageViaDialog(page, title, 'file')
    await openViaFinder(page, title)
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await page.getByTestId('file-note-file-input').setInputFiles({ name, mimeType, buffer })
  }

  test('File Note ODT renders in the viewer, view-only, and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadGeneratedFile(
      page,
      'sample.odt',
      'application/vnd.oasis.opendocument.text',
      Buffer.from(buildOdtFixture())
    )
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer')).toContainText(ODT_TOKEN, {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-edit-toggle')).toHaveCount(0)
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText(ODT_TOKEN, {
      timeout: 20_000
    })
  })

  test('File Note ODS renders in the viewer, view-only, and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadGeneratedFile(
      page,
      'sample.ods',
      'application/vnd.oasis.opendocument.spreadsheet',
      Buffer.from(buildOdsFixture())
    )
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer')).toContainText(ODS_TOKEN, {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-edit-toggle')).toHaveCount(0)
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText(ODS_TOKEN, {
      timeout: 20_000
    })
  })

  test('File Note ODP renders in the viewer, view-only, and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadGeneratedFile(
      page,
      'sample.odp',
      'application/vnd.oasis.opendocument.presentation',
      Buffer.from(buildOdpFixture())
    )
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer')).toContainText(ODP_TOKEN, {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-edit-toggle')).toHaveCount(0)
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText(ODP_TOKEN, {
      timeout: 20_000
    })
  })

  test('File Note RTF renders in the viewer, view-only, and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadGeneratedFile(
      page,
      'sample.rtf',
      'application/rtf',
      Buffer.from(RTF_FIXTURE_TEXT, 'utf8')
    )
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer')).toContainText(RTF_TOKEN, {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-edit-toggle')).toHaveCount(0)
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText(RTF_TOKEN, {
      timeout: 20_000
    })
  })

  test('File Note TSV renders the sheet preview, view-only, and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadGeneratedFile(
      page,
      'sample.tsv',
      'text/plain',
      Buffer.from(TSV_FIXTURE_TEXT, 'utf8')
    )
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    // Sheet structure, not just viewer text: the engine grid renders.
    await expect(page.getByTestId('file-note-viewer').locator('.de-grid').first()).toBeVisible({
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-viewer')).toContainText(TSV_TOKEN, {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-edit-toggle')).toHaveCount(0)
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText(TSV_TOKEN, {
      timeout: 20_000
    })
  })

  test('File Note legacy .doc is stored view-only with the no-searchable-text notice', async ({
    page
  }) => {
    test.setTimeout(180_000)
    // A synthetic CFB is not a real document: ingest accepts it (classified
    // from its WordDocument stream name), the notice shows, and the engine
    // surfaces its contained error instead of rendering. Real-file rendering
    // is the owner's manual check (local-fixtures/, ADR-044).
    await uploadGeneratedFile(
      page,
      'sample.doc',
      'application/msword',
      Buffer.from(buildCfbFixture())
    )
    await expect(page.getByTestId('file-note-workspace')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-no-searchable-text')).toBeVisible({
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-viewer-error')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-edit-toggle')).toHaveCount(0)
    await page.reload()
    // Settled state after reload is the contained engine error, which
    // unmounts the transient no-searchable-text notice — wait for the
    // error itself instead of racing the notice (audit de-flake).
    await expect(page.getByTestId('file-note-viewer-error')).toBeVisible({ timeout: 20_000 })
  })

  test('File Note .docm is view-only: no Save button, read-only viewer (macro guard)', async ({
    page
  }) => {
    test.setTimeout(180_000)
    // The sample DOCX package under a .docm name + macro MIME: ingest
    // stores it under its base DOCX format (macro files collapse to the
    // base parser server-side), so the display-name extension is what
    // carries the macro variant — exactly the production shape the
    // canEdit guard must catch. The MIME path is covered by unit tests
    // for isMacroOrTemplateFormat.
    await uploadGeneratedFile(
      page,
      'sample.docm',
      'application/vnd.ms-word.document.macroEnabled.12',
      fixture('sample.docx')
    )
    await expect(page.getByTestId('file-note-viewer')).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-viewer')).toContainText('SPIKE_TOKEN_DOCX', {
      timeout: 20_000
    })
    // View-only: no Save button in the host action strip, and the preview
    // reports read-only (the engine was handed editable=false).
    await expect(page.getByTestId('file-note-save-button')).toHaveCount(0)
    await expect(page.locator('[aria-readonly="true"]')).toBeVisible()
    await expect(page.getByTestId('status-file-badge')).toContainText('DOCM')
    await page.reload()
    await expect(page.getByTestId('file-note-viewer')).toContainText('SPIKE_TOKEN_DOCX', {
      timeout: 20_000
    })
    await expect(page.getByTestId('file-note-save-button')).toHaveCount(0)
  })

  test('hostile links stay neutralized in the always-editable viewer', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadFixture(page, 'sample.docx', DOCX_MIME)
    const viewer = page.getByTestId('file-note-viewer')
    // Hostile link targets on the neutralizer's surface: href/xlink:href
    // attributes carrying an executable or non-allowlisted scheme. (Other
    // attributes are out of scope — the engine legitimately uses blob: URLs
    // for rendered images.)
    const readHostileTargets = async (): Promise<string[]> =>
      viewer.evaluate((el) => {
        const found: string[] = []
        for (const node of el.querySelectorAll('*')) {
          for (const name of ['href', 'xlink:href']) {
            const value = node.getAttribute(name)?.trim() ?? ''
            if (/^(javascript|data|vbscript|file|blob):/i.test(value)) {
              found.push(`${name}=${value}`)
            }
          }
        }
        return found
      })
    // Initial render (always-editable, no toggle): the benign link text
    // renders, and no hostile-scheme target survives anywhere in the host
    // DOM. (Edit-mode rendering carries links as spans without href
    // attributes; the neutralizer still guards every re-render.)
    await expect(viewer).toContainText('good link', { timeout: 20_000 })
    await expect(viewer).toContainText('hostile link', { timeout: 20_000 })
    expect(await readHostileTargets()).toEqual([])
    // Edit and save: the save-back reload re-renders the document, and the
    // host neutralization must hold across that re-render too (Track H has
    // no edit-mode toggle to flip).
    await editDocx(page, 'EDITED_TOKEN_LINKS')
    await page.getByTestId('file-note-save-button').click()
    await expect(page.getByTestId('file-note-save-button')).toBeDisabled({ timeout: 20_000 })
    await expect(viewer).toContainText('EDITED_TOKEN_LINKS', { timeout: 20_000 })
    expect(await readHostileTargets()).toEqual([])
  })

  async function uploadDiagramSource(page: Page, name: string, source: string): Promise<string> {
    const title = uniqueTitle(`${SPEC_PREFIX}DiagramSrc ${name}`)
    await createPageViaDialog(page, title, 'file')
    await openViaFinder(page, title)
    await expect(page.getByTestId('file-note-workspace')).toBeVisible()
    await page.getByTestId('file-note-file-input').setInputFiles({
      name,
      mimeType: 'text/plain',
      buffer: Buffer.from(source, 'utf8')
    })
    return title
  }

  test('File Note PlantUML source renders via host dispatcher and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadDiagramSource(
      page,
      'diagram.puml',
      '@startuml\nAlice -> Bob: Hello\nBob --> Alice: Hi\n@enduml'
    )
    const svg = page.getByTestId('file-note-diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Alice')
    await expect(svg).toContainText('Bob')
    // /view refuses signature-less text, so Open externally is hidden;
    // Download stays available (inside the ••• menu).
    await openFileNoteMenu(page)
    await expect(page.getByTestId('file-note-open-externally')).toHaveCount(0)
    await expect(page.getByTestId('file-note-download')).toBeVisible()
    await page.keyboard.press('Escape')

    await page.reload()
    await expect(page.getByTestId('file-note-diagram-svg')).toContainText('Alice', {
      timeout: 20_000
    })
  })

  test('File Note DOT source renders via host dispatcher and persists', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadDiagramSource(page, 'graph.dot', 'digraph G {\n  Alpha -> Beta\n}')
    const svg = page.getByTestId('file-note-diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Alpha')
    await expect(svg).toContainText('Beta')

    await page.reload()
    await expect(page.getByTestId('file-note-diagram-svg')).toContainText('Alpha', {
      timeout: 20_000
    })
  })

  test('File Note Mermaid source renders via host dispatcher', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadDiagramSource(page, 'chart.mmd', 'flowchart TD\n    A[Start] --> B[End]')
    const svg = page.getByTestId('file-note-diagram-svg')
    await expect(svg).toBeVisible({ timeout: 20_000 })
    await expect(svg).toContainText('Start')
  })

  test('File Note hostile DOT label produces no script markup', async ({ page }) => {
    test.setTimeout(180_000)
    await uploadDiagramSource(
      page,
      'hostile.dot',
      'digraph G {\n  A [label="<script>alert(1)</script>"]\n}'
    )
    // Either a sanitized diagram or the contained error state — never script.
    await expect(
      page.getByTestId('file-note-diagram-svg').or(page.getByTestId('file-note-diagram-error'))
    ).toBeVisible({ timeout: 20_000 })
    await expect(page.getByTestId('file-note-workspace').locator('script')).toHaveCount(0)
  })
})
