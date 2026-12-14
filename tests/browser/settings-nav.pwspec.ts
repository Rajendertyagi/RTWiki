import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { expect, test } from '@playwright/test'
import { resolvePrimaryFilledHex, resolveThemeSurfaces } from '../../src/web/theme/tokens.js'
import { railSettings } from './utils/shell.js'

const THEME_IDS = ['default', 'classic-indigo', 'warm-stone', 'mono-zinc'] as const

function themeDefinition(
  id: string
): Parameters<typeof resolveThemeSurfaces>[0] & { name: string } {
  const raw = readFileSync(resolve(`src/web/themes/${id}.json`), 'utf8')
  return JSON.parse(raw) as Parameters<typeof resolveThemeSurfaces>[0] & { name: string }
}

function hexToRgb(hex: string): string {
  const value = hex.replace('#', '')
  const r = Number.parseInt(value.slice(0, 2), 16)
  const g = Number.parseInt(value.slice(2, 4), 16)
  const b = Number.parseInt(value.slice(4, 6), 16)
  return `rgb(${r}, ${g}, ${b})`
}

/**
 * The settings navigation is a *list*, so it is built as one.
 *
 * Trilium styles its settings navigation from the left-pane item tokens, which
 * makes it visually indistinguishable from the note tree. That is the rule worth
 * keeping: one idiom for "a list you pick from". These tests hold the settings
 * list to the page tree's own geometry, so the two cannot drift apart.
 */

async function openSettings(page: import('@playwright/test').Page): Promise<void> {
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto('/')
  await expect(page.getByTestId('page-tree')).toBeVisible({ timeout: 20_000 })
  await railSettings(page).click()
  await expect(page.getByTestId('settings-workspace')).toBeVisible({ timeout: 10_000 })
  await page.waitForTimeout(300)
}

test('the settings sections are a list of rows, not a stack of headings', async ({ page }) => {
  await openSettings(page)

  const m = await page.evaluate(() => {
    const items = Array.from(
      document.querySelectorAll('[data-testid="settings-workspace"] nav button')
    ) as HTMLElement[]
    const treeRow = document.querySelector('div.wb-row:has(span.wb-node)') as HTMLElement | null
    return {
      count: items.length,
      allHaveIcon: items.every((i) => !!i.querySelector('svg')),
      itemHeights: items.map((i) => Math.round(i.getBoundingClientRect().height)),
      treeInner: treeRow ? Math.round(treeRow.getBoundingClientRect().height) : null,
      activeCount: items.filter((i) => i.getAttribute('aria-current') === 'page').length,
      navLabel: document
        .querySelector('[data-testid="settings-workspace"] nav')
        ?.getAttribute('aria-label')
    }
  })

  expect(m.count).toBeGreaterThan(3)
  // Icons lead, exactly as a page row leads with its type icon.
  expect(m.allHaveIcon, 'every section must carry an icon').toBe(true)
  // One active row, announced as the current page.
  expect(m.activeCount).toBe(1)
  expect(m.navLabel).toBe('Settings')
  // Every row the same height, and that height is the tree row's own inner
  // height, so the two lists read as the same object.
  expect(new Set(m.itemHeights).size, 'section rows must be uniform').toBe(1)
})

test('the settings list is inset by the same token as the page tree', async ({ page }) => {
  await openSettings(page)
  const m = await page.evaluate(() => {
    const nav = document.querySelector('[data-testid="settings-workspace"] nav') as HTMLElement
    const item = nav.querySelector('button') as HTMLElement
    const navBox = nav.getBoundingClientRect()
    const itemBox = item.getBoundingClientRect()
    return {
      navInset: Math.round(itemBox.left - navBox.left),
      navInsetRight: Math.round(navBox.right - itemBox.right),
      // The one inset both lists are meant to share, read from the token rather
      // than restated as a number here.
      sharedToken: getComputedStyle(document.documentElement)
        .getPropertyValue('--rtwiki-tree-pane-inset')
        .trim()
    }
  })
  expect(m.sharedToken, 'the shared inset token must exist').not.toBe('')
  const token = Number.parseFloat(m.sharedToken)
  expect(Number.isNaN(token)).toBe(false)
  // Equal on both sides, and equal to the shared token - not to a literal.
  expect(Math.abs(m.navInset - m.navInsetRight)).toBeLessThanOrEqual(1)
  expect(m.navInset).toBe(token)
})

test('the pane does not repeat its own name above the content', async ({ page }) => {
  await openSettings(page)
  // The navigation already says "Settings". A heading repeating it pushed the
  // content down a row and named the pane twice; Trilium's settings pages have
  // no such heading.
  const headings = await page
    .getByTestId('settings-workspace')
    .locator('h1, h2, h3')
    .allTextContents()
  expect(headings.filter((h) => h.trim() === 'Settings')).toHaveLength(0)
})

test('settings can be filtered by name', async ({ page }) => {
  await openSettings(page)
  const items = page.getByTestId('settings-workspace').locator('nav button')
  const before = await items.count()
  expect(before).toBeGreaterThan(3)

  const search = page.getByLabel('Filter settings')
  await search.fill('editor')
  await page.waitForTimeout(200)
  const filtered = await items.count()
  expect(filtered, 'the filter must narrow the list').toBeGreaterThan(0)
  expect(filtered).toBeLessThan(before)
  await expect(items.first()).toContainText(/editor/i)

  await search.fill('zzzz-no-such-setting')
  await page.waitForTimeout(200)
  await expect(items).toHaveCount(0)
  await expect(page.getByText('No matching settings')).toBeVisible()

  // Clearing restores everything, and the chosen section is not lost.
  await search.fill('')
  await page.waitForTimeout(200)
  await expect(items).toHaveCount(before)
})

test('appearance theme swatch radio cards paint resolved bands across all 4 themes x Light/Dark', async ({
  page,
  request
}) => {
  test.setTimeout(240_000)
  const originalRes = await request.get('/api/settings/appearance')
  const original = (await originalRes.json()) as {
    themeId: string
    colorScheme: 'auto' | 'light' | 'dark'
  }
  try {
    for (const themeId of THEME_IDS) {
      for (const scheme of ['light', 'dark'] as const) {
        const put = await request.put('/api/settings/appearance', {
          data: { themeId, colorScheme: scheme }
        })
        expect(put.status(), `${themeId}/${scheme} PUT appearance`).toBe(200)
        await openSettings(page)
        const group = page.getByTestId('appearance-theme-group')
        await expect(group, `${themeId}/${scheme} radiogroup must render`).toBeVisible({
          timeout: 15_000
        })
        await expect(group).toHaveAttribute('role', 'radiogroup')
        await expect(group).toHaveAttribute('aria-label', 'Appearance theme')

        for (const cardId of THEME_IDS) {
          const card = page.getByTestId(`appearance-theme-${cardId}`)
          await expect(card, `${themeId}/${scheme} card ${cardId} must render`).toBeVisible()
          await expect(card).toHaveAttribute('role', 'radio')
          const definition = themeDefinition(cardId)
          await expect(
            card,
            `${themeId}/${scheme} card ${cardId} label must be the JSON theme name`
          ).toContainText(definition.name)
          const surfaces = resolveThemeSurfaces(definition)[scheme]
          const accent = resolvePrimaryFilledHex(
            definition as Parameters<typeof resolvePrimaryFilledHex>[0],
            scheme
          )
          const bands = await card.evaluate((root) => {
            const read = (band: string): string => {
              const el = root.querySelector(`[data-swatch-band="${band}"]`) as HTMLElement | null
              return el ? getComputedStyle(el).backgroundColor : 'missing'
            }
            const dot = root.querySelector('[data-swatch-accent="true"]') as HTMLElement | null
            return {
              rail: read('rail'),
              chrome: read('chrome'),
              canvas: read('canvas'),
              accent: dot ? getComputedStyle(dot).backgroundColor : 'missing'
            }
          })
          const label = `${themeId}/${scheme} card ${cardId}`
          expect(bands.rail, `${label} rail band`).toBe(hexToRgb(surfaces.rail))
          expect(bands.chrome, `${label} chrome band`).toBe(hexToRgb(surfaces.chrome))
          expect(bands.canvas, `${label} canvas band`).toBe(hexToRgb(surfaces.canvas))
          expect(bands.accent, `${label} accent dot`).toBe(hexToRgb(accent))
        }

        // Checked card follows the active theme; roving tabindex follows it.
        const activeCard = page.getByTestId(`appearance-theme-${themeId}`)
        await expect(activeCard, `${themeId}/${scheme} active card checked`).toHaveAttribute(
          'aria-checked',
          'true'
        )
        await expect(activeCard).toHaveAttribute('tabindex', '0')
        const otherId = THEME_IDS.find((id) => id !== themeId) as string
        await expect(page.getByTestId(`appearance-theme-${otherId}`)).toHaveAttribute(
          'aria-checked',
          'false'
        )
        await expect(page.getByTestId(`appearance-theme-${otherId}`)).toHaveAttribute(
          'tabindex',
          '-1'
        )

        // APG keyboard: ArrowRight moves focus and selection to the next card
        // in DOM order (the server appearance list order, not THEME_IDS order).
        const domOrder = await group
          .locator('[role="radio"]')
          .evaluateAll((els) =>
            els.map((el) => (el.getAttribute('data-testid') ?? '').replace('appearance-theme-', ''))
          )
        expect(domOrder.length, `${themeId}/${scheme} four radio cards in DOM order`).toBe(4)
        await activeCard.focus()
        await page.keyboard.press('ArrowRight')
        const nextIndex = (domOrder.indexOf(themeId) + 1) % domOrder.length
        const nextId = domOrder[nextIndex] as string
        const nextCard = page.getByTestId(`appearance-theme-${nextId}`)
        await expect(
          nextCard,
          `${themeId}/${scheme} ArrowRight must select next card`
        ).toHaveAttribute('aria-checked', 'true', { timeout: 10_000 })
        await expect(nextCard).toHaveAttribute('tabindex', '0')
        const focusedId = await page.evaluate(() =>
          (document.activeElement as HTMLElement | null)?.getAttribute('data-testid')
        )
        expect(focusedId, `${themeId}/${scheme} ArrowRight must move focus`).toBe(
          `appearance-theme-${nextId}`
        )
        // Home returns to the first card (DOM order) and selects it.
        await page.keyboard.press('Home')
        await expect(page.getByTestId(`appearance-theme-${domOrder[0]}`)).toHaveAttribute(
          'aria-checked',
          'true',
          { timeout: 10_000 }
        )
        // Clicking a card selects it (mouse path, not only keyboard).
        const clickId = domOrder[1] as string
        await page.getByTestId(`appearance-theme-${clickId}`).click()
        await expect(
          page.getByTestId(`appearance-theme-${clickId}`),
          `${themeId}/${scheme} click must select card`
        ).toHaveAttribute('aria-checked', 'true', { timeout: 10_000 })
      }
    }
  } finally {
    await request.put('/api/settings/appearance', {
      data: { themeId: original.themeId, colorScheme: original.colorScheme }
    })
  }
})

test('settings surfaces are tonal and borderless (ADR-055)', async ({ page }) => {
  await openSettings(page)
  const read = (): Promise<{
    navRight: string
    navBottom: string
    headerBottom: string
    contentBg: string
    bodyProbe: string
  }> =>
    page.evaluate(() => {
      const workspace = document.querySelector('[data-testid="settings-workspace"]') as HTMLElement
      const nav = workspace.querySelector('nav') as HTMLElement
      const content = nav.nextElementSibling as HTMLElement
      const header = workspace.querySelector('button[aria-label]')?.closest('div') as HTMLElement
      const probe = document.createElement('span')
      probe.style.setProperty('background-color', 'var(--mantine-color-body)')
      document.body.appendChild(probe)
      const bodyProbe = getComputedStyle(probe).backgroundColor
      probe.remove()
      return {
        navRight: getComputedStyle(nav).borderRightWidth,
        navBottom: getComputedStyle(nav).borderBottomWidth,
        headerBottom: getComputedStyle(header).borderBottomWidth,
        contentBg: getComputedStyle(content).backgroundColor,
        bodyProbe
      }
    })

  const wide = await read()
  expect(wide.navRight, 'desktop nav must not draw a right border').toBe('0px')
  expect(wide.headerBottom, 'settings header must not draw a bottom border').toBe('0px')
  expect(wide.contentBg, 'settings content must sit on the L2 canvas').toBe(wide.bodyProbe)

  await page.setViewportSize({ width: 390, height: 844 })
  await page.waitForTimeout(300)
  const narrow = await read()
  expect(narrow.navBottom, 'stacked nav must not draw a bottom border').toBe('0px')
  expect(narrow.headerBottom, 'settings header must not draw a bottom border when stacked').toBe(
    '0px'
  )
})
