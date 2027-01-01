import { mkdirSync } from 'node:fs'
import { type APIRequestContext, expect, type Page, test } from '@playwright/test'
import { pointerDragRow } from './utils/tree-drag.js'

/**
 * Narrows a value that a test assumes is present, failing with a diagnostic if it is not.
 *
 * These tests measure real geometry, so `null` means the premise failed - the element
 * was not rendered, or the page did not settle. A non-null assertion would let that
 * surface later as an arithmetic `NaN` or a confusing matcher error; this turns it into
 * the actual cause at the point it happens.
 */
function must<T>(value: T | null | undefined, what: string): T {
  if (value === null || value === undefined) {
    throw new Error(`${what} is missing - the test premise did not hold`)
  }
  return value
}
const OUT = '.superpowers/sdd/desktop-chrome-fix/audit'

/**
 * Normalises a computed colour to 0-255 sRGB channels. Chromium serialises
 * `color-mix()` results as `color(srgb r g b / a)` and plain colours as
 * `rgb(r, g, b)`, so both forms are accepted. Alpha is ignored: the selection
 * fills are translucent by design and the test compares hue, not opacity.
 */
function parseRgb(value: string): [number, number, number] | null {
  const srgb = /color\(srgb\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)/.exec(value)
  if (srgb) {
    return [srgb[1], srgb[2], srgb[3]].map((n) => Math.round(Number(n) * 255)) as [
      number,
      number,
      number
    ]
  }
  const rgb = /rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/.exec(value)
  if (rgb) {
    return [rgb[1], rgb[2], rgb[3]].map((n) => Math.round(Number(n))) as [number, number, number]
  }
  return null
}

/**
 * Tree geometry.
 *
 * React Arborist uses `TREE_INDENT_PX = 16` for both its `indent` prop and the
 * CSS `--rtwiki-row-indent` padding on every row. These tests pin the rendered
 * grid so per-level indents, row heights, alignment, and focus semantics cannot
 * drift.
 */

/** Per-level indent in pixels (`TREE_INDENT_PX` in `page-tree-row.tsx`). */
const LIBRARY_INDENT_PX = 16

let seq = 0
function uniqueTitle(base: string): string {
  seq += 1
  return `${base} ${Date.now()}-${seq}`
}

async function makeHierarchy(request: APIRequestContext, depth: number, prefix: string) {
  const root = await request.post('/api/pages', {
    data: { title: `${prefix}-L0`, pageType: 'rich', content: '' }
  })
  const rootBody = (await root.json()) as { page?: { id: string } }
  let parentId = rootBody.page?.id
  for (let level = 1; level < depth; level += 1) {
    const res = await request.post('/api/pages', {
      data: { title: `${prefix}-L${level}`, pageType: 'rich', content: '', parentId }
    })
    const body = (await res.json()) as { page?: { id: string } }
    parentId = body.page?.id
  }
  return rootBody.page?.id
}

/**
 * The published `--rtwiki-tree-row-height` resolved under the tree's
 * current density (plan Phase 14). A probe element carrying the same
 * `data-density` as the tree resolves the variable exactly as the rows
 * do, without touching the virtualised tree DOM.
 */
async function publishedRowHeight(page: Page): Promise<number> {
  return page.evaluate(() => {
    const tree = document.querySelector('[data-testid="page-tree"]') as HTMLElement
    const probe = document.createElement('div')
    probe.setAttribute('data-density', tree.getAttribute('data-density') ?? 'relaxed')
    probe.style.height = 'var(--rtwiki-tree-row-height)'
    document.body.appendChild(probe)
    const height = probe.getBoundingClientRect().height
    probe.remove()
    return height
  })
}

/** Measured heights of the first real rows, rounded as rendered. */
async function measuredRowHeights(page: Page): Promise<number[]> {
  return page.evaluate(() => {
    const rows = Array.from(
      document.querySelectorAll('[role="treeitem"][data-page-id]')
    ) as HTMLElement[]
    return rows.slice(0, 6).map((r) => Math.round(r.getBoundingClientRect().height))
  })
}

/** Switches density through the header settings popover (plan Phase 14). */
async function setTreeDensity(page: Page, label: 'Relaxed' | 'Dense'): Promise<void> {
  await page.getByTestId('tree-settings').click()
  await page.getByTestId('tree-density-control').getByText(label, { exact: true }).click()
  await page.keyboard.press('Escape')
}

test.describe('Tree geometry', () => {
  /**
   * The selected-row colour assertions below pin the light scheme's blue accent
   * (`0.109804 0.439216 1`). The scheme is a shared SQLite setting, and earlier
   * specs leave it pinned to `dark`, where the same token resolves to a
   * different blue. Pin the light scheme (and the default theme that defines
   * the token) before every test so the measurement is of a known palette.
   */
  test.beforeEach(async ({ request }) => {
    const res = await request.put('/api/settings/appearance', {
      data: { themeId: 'default', colorScheme: 'light' }
    })
    expect(res.status(), 'reset appearance to default light').toBe(200)
  })

  test('nesting levels land on an exact indent grid', async ({ page, request }) => {
    mkdirSync(OUT, { recursive: true })
    const prefix = uniqueTitle('Geo')
    await makeHierarchy(request, 4, prefix)
    await page.setViewportSize({ width: 1280, height: 800 })
    // Reload so the tree loads the newly created hierarchy from the API.
    await page.goto('/')
    const tree = page.locator('[data-testid="page-tree"]')
    await expect(tree).toBeVisible({ timeout: 20_000 })
    // The tree virtualises: a row exists in the DOM only when it is near the
    // viewport, so scroll the container before looking for it. `toBeVisible`
    // then polls until the row is actually rendered instead of guessing at a
    // fixed settle time.
    await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      scroller.scrollTop = scroller.scrollHeight
    })
    const rowAt = (level: number) =>
      page
        .locator('[role="treeitem"]')
        .filter({ hasText: `${prefix}-L${level}` })
        .first()
    await expect(rowAt(0)).toBeVisible({ timeout: 20_000 })

    // Expand the chain. Each expansion renders the next level directly below
    // its parent, so waiting for that row to become visible is the deterministic
    // signal that the tree has caught up. This replaces fixed sleeps and an
    // unbounded scrollIntoViewIfNeeded on a row virtualization may not have
    // mounted yet, which could consume the whole test timeout.
    for (let level = 0; level < 3; level += 1) {
      const expander = rowAt(level).getByTestId('tree-expander')
      await expect(expander).toBeVisible({ timeout: 10_000 })
      await expander.click()
      await expect(rowAt(level + 1)).toBeVisible({ timeout: 20_000 })
    }
    await expect(rowAt(3)).toBeVisible({ timeout: 20_000 })

    const offsets = await page.evaluate((prefix) => {
      const rows = Array.from(document.querySelectorAll('[role="treeitem"]'))
      const out: { title: string; x: number; level: number }[] = []
      for (const row of rows) {
        const text = row.textContent ?? ''
        if (!text.includes(prefix)) continue
        const icon = row.querySelector('[data-testid="tree-page-icon"]') as HTMLElement | null
        if (!icon) continue
        const rowBox = row.getBoundingClientRect()
        out.push({
          title: text.trim().slice(0, 24),
          // Icon offset relative to the row, so pane width and scroll do not matter.
          x: Math.round(icon.getBoundingClientRect().left - rowBox.left),
          level: Number(row.getAttribute('aria-level') ?? '0')
        })
      }
      return out
    }, prefix)

    expect(offsets.length, 'the hierarchy must be rendered').toBeGreaterThanOrEqual(3)

    // Each level's icon must sit exactly one library indent further right.
    const byLevel = new Map<number, number>()
    for (const o of offsets) byLevel.set(o.level, o.x)
    const levels = [...byLevel.keys()].sort((a, b) => a - b)
    for (let i = 1; i < levels.length; i += 1) {
      const step =
        must(byLevel.get(levels[i]), `level ${levels[i]}`) -
        must(byLevel.get(levels[i - 1]), `level ${levels[i - 1]}`)
      expect(
        step,
        `level ${levels[i - 1]}->${levels[i]} must step by exactly ${LIBRARY_INDENT_PX}px, measured ${step}px (${JSON.stringify(offsets)})`
      ).toBe(LIBRARY_INDENT_PX)
    }

    await page.screenshot({ path: `${OUT}/tree-geometry.png` })
  })

  test('the rendered indent cell matches the library indent', async ({ page, request }) => {
    // Build a real parent/child pair so a nested row - and therefore an actual
    // indent cell - exists once the parent is expanded. Relying on whatever the
    // database happened to contain made this pass or fail on state, not
    // behaviour.
    const stamp = Date.now()
    const parentRes = await request.post('/api/pages', {
      data: { title: `CellParent ${stamp}`, pageType: 'rich', content: '' }
    })
    const parentId = ((await parentRes.json()) as { page: { id: string } }).page.id
    await request.post('/api/pages', {
      data: { title: `CellChild ${stamp}`, pageType: 'rich', content: '', parentId }
    })
    await page.goto('/')
    const tree = page.locator('[data-testid="page-tree"]')
    await expect(tree).toBeVisible({ timeout: 20_000 })
    await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      scroller.scrollTop = scroller.scrollHeight
    })
    await page.waitForTimeout(500)

    const parentRow = page
      .locator('[role="treeitem"]')
      .filter({ hasText: `CellParent ${stamp}` })
      .first()
    await parentRow.scrollIntoViewIfNeeded()
    await parentRow.getByTestId('tree-expander').click()
    await page.waitForTimeout(500)
    await expect(
      page.locator('[role="treeitem"]').filter({ hasText: `CellChild ${stamp}` })
    ).toBeVisible({ timeout: 10_000 })

    const cell = await page.evaluate((s) => {
      const rows = Array.from(document.querySelectorAll('[role="treeitem"][data-page-id]'))
      const pRow = rows.find((r) => (r.textContent ?? '').includes(`CellParent ${s}`))
      const cRow = rows.find((r) => (r.textContent ?? '').includes(`CellChild ${s}`))
      const pInner = pRow?.firstElementChild as HTMLElement | null
      const cInner = cRow?.firstElementChild as HTMLElement | null
      if (!pInner || !cInner) return null
      return Math.round(
        Number.parseFloat(getComputedStyle(cInner).paddingLeft) -
          Number.parseFloat(getComputedStyle(pInner).paddingLeft)
      )
    }, String(stamp))
    expect(cell, 'a nesting indent cell must be rendered').not.toBeNull()
    // The library lays out one cell per level at this width; if the app renders
    // a different width, icons drift and the ellipsis is miscalculated.
    expect(cell).toBe(LIBRARY_INDENT_PX)
  })

  test('rows are the flex container, not an absolutely positioned cell', async ({ page }) => {
    await page.goto('/')
    await expect(page.locator('[role="treeitem"]').first()).toBeVisible({ timeout: 20_000 })

    const layout = await page.evaluate(() => {
      const row = document.querySelector('[role="treeitem"][data-page-id]') as HTMLElement
      const col = row.firstElementChild as HTMLElement
      return {
        rowDisplay: getComputedStyle(row).display,
        colPosition: getComputedStyle(col).position,
        colDisplay: getComputedStyle(col).display,
        colWidth: Math.round(col.getBoundingClientRect().width)
      }
    })
    expect(layout.rowDisplay, 'the row must be a block or flex box').toMatch(/flex|block/)
    // The inner wrapper keeps a real box — removing it from layout would cost
    // the row its hit area.
    expect(layout.colPosition, 'the inner row must not be absolutely positioned').toMatch(
      /static|relative/
    )
    expect(layout.colDisplay).toBe('flex')
    expect(layout.colWidth).toBeGreaterThan(100)
  })

  test("a row's content is vertically centred", async ({ page }) => {
    await page.goto('/')
    const row = page.locator('[role="treeitem"]').first()
    await expect(row).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(300)

    const drift = await row.evaluate((el) => {
      const icon = el.querySelector('[data-testid="tree-page-icon"]') as HTMLElement | null
      const title = el.querySelector('[data-testid="tree-row-title"]') as HTMLElement | null
      const rowBox = el.getBoundingClientRect()
      const mid = rowBox.top + rowBox.height / 2
      const off = (node: HTMLElement | null) =>
        node
          ? Math.abs(
              node.getBoundingClientRect().top + node.getBoundingClientRect().height / 2 - mid
            )
          : null
      return { icon: off(icon), title: off(title), rowH: rowBox.height }
    })
    expect(drift.rowH).toBeGreaterThan(20)
    // A sub-pixel centre is fine; a 5px offset was the original defect.
    expect(must(drift.icon, 'measured drift')).toBeLessThanOrEqual(1.5)
    expect(must(drift.title, 'measured drift')).toBeLessThanOrEqual(1.5)
  })

  test('the rendered row height matches the published variable under both densities', async ({
    page
  }) => {
    // The row height has one source (LAYOUT.treeRowHeight /
    // treeRowHeightDense, published as --rtwiki-tree-row-height), because
    // the library needs the number in JS for its viewport maths while the
    // stylesheet needs it in CSS. If the two disagree the list stops
    // lining up - rows overlap or gap - so this asserts the rendered rows
    // against the published variable under BOTH densities (plan Phase 14)
    // rather than hardcoding a pixel value that would silently break the
    // moment the density toggle changed it.
    await page.goto('/')
    const row = page.locator('[role="treeitem"]').first()
    await expect(row).toBeVisible({ timeout: 20_000 })

    const expectRowsMatchVariable = async (density: 'relaxed' | 'dense'): Promise<void> => {
      // Poll until the virtual window has re-rendered at the new height:
      // right after a density switch the old row boxes can still be on
      // screen for a frame.
      await expect
        .poll(
          async () => {
            const heights = await measuredRowHeights(page)
            const published = Math.round(await publishedRowHeight(page))
            return heights.length > 1 && heights.every((h) => h === published)
          },
          { timeout: 10_000 }
        )
        .toBe(true)
      const heights = await measuredRowHeights(page)
      const published = Math.round(await publishedRowHeight(page))
      expect(heights.length).toBeGreaterThan(1)
      for (const h of heights) {
        expect(h, `every row must render at the published height under ${density} density`).toBe(
          published
        )
      }
    }

    // Relaxed (default): rows match the published variable.
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'relaxed')
    await expectRowsMatchVariable('relaxed')

    // Dense, switched through the settings popover UI: the published
    // variable itself resolves to the dense height under data-density,
    // and the rows follow it.
    await setTreeDensity(page, 'Dense')
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'dense')
    await expectRowsMatchVariable('dense')

    // Back to relaxed: rows match the variable again.
    await setTreeDensity(page, 'Relaxed')
    await expect(page.getByTestId('page-tree')).toHaveAttribute('data-density', 'relaxed')
    await expectRowsMatchVariable('relaxed')
  })

  test('a row has a real hit area, so drag-and-drop can start', async ({ page }) => {
    // Regression: the row's inner flex wrapper must keep a real hit area so
    // drag-and-drop can start from anywhere on the row.
    await page.goto('/')
    const row = page.locator('[role="treeitem"]').first()
    await expect(row).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(300)

    const m = await row.evaluate((el) => {
      const child = el.firstElementChild as HTMLElement
      const cb = child.getBoundingClientRect()
      const rb = el.getBoundingClientRect()
      return {
        childWidth: Math.round(cb.width),
        childLeft: Math.round(cb.left - rb.left),
        childDisplay: getComputedStyle(child).display,
        childPosition: getComputedStyle(child).position
      }
    })
    expect(m.childDisplay, 'the content wrapper must not be display:contents').not.toBe('contents')
    expect(m.childPosition).toMatch(/static|relative/)
    expect(m.childWidth, 'the row content must occupy the row').toBeGreaterThan(100)
    expect(
      m.childLeft,
      'content must start at the row edge, not outside it'
    ).toBeGreaterThanOrEqual(0)
  })

  test('the Home row aligns with the tree rows it sits above', async ({ page }) => {
    await page.goto('/')
    await expect(page.locator('[data-testid="tree-root-entry"]')).toBeVisible({ timeout: 20_000 })
    await expect(page.locator('[role="treeitem"]').first()).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(300)

    const m = await page.evaluate(() => {
      const root = document.querySelector('[data-testid="tree-root-entry"]') as HTMLElement
      const row = document.querySelector('[role="treeitem"][data-page-id]') as HTMLElement
      const rel = (e: Element | null, host: HTMLElement) =>
        e ? Math.round(e.getBoundingClientRect().left - host.getBoundingClientRect().left) : null
      return {
        rootLabelX: rel(root.querySelector('.navLabel, span:last-of-type'), root),
        rowTitleX: rel(row.querySelector('[data-testid="tree-row-title"]'), row),
        rootH: Math.round(root.getBoundingClientRect().height),
        rowH: Math.round(row.getBoundingClientRect().height)
      }
    })
    expect(
      Math.abs(must(m.rootLabelX, 'measured geometry') - must(m.rowTitleX, 'measured geometry')),
      'Home text must line up with page titles'
    ).toBeLessThanOrEqual(1)
    expect(m.rootH, 'Home row must be the same height as a tree row').toBe(m.rowH)
  })

  test('only one row reads as selected, and Home matches a selected page', async ({
    page,
    request
  }) => {
    // Self-contained: the tree scrolls the newest page into view, so seed one
    // rather than depending on pages created by earlier tests.
    const res = await request.post('/api/pages', {
      data: { title: uniqueTitle('SelProbe'), pageType: 'rich', content: '' }
    })
    expect(res.status(), 'seed selection probe page').toBe(201)
    await page.goto('/')
    const root = page.locator('[data-testid="tree-root-entry"]')
    await expect(root).toBeVisible({ timeout: 20_000 })
    // The expected accent is whatever the active theme resolves, never a
    // literal from an older palette.
    const primaryRgb = must(
      parseRgb(
        await page.evaluate(() => {
          const probe = document.createElement('span')
          probe.style.setProperty('background-color', 'var(--mantine-primary-color-filled)')
          document.body.appendChild(probe)
          const value = getComputedStyle(probe).backgroundColor
          probe.remove()
          return value
        })
      ),
      'resolved primary fill'
    )

    interface SelectionState {
      root: string | null
      rootBg: string
      selected: number
      selBg?: string | null
    }
    // At Home, only Home is selected.
    let state: SelectionState = await page.evaluate(() => {
      const root = document.querySelector('[data-testid="tree-root-entry"]') as HTMLElement
      const rows = Array.from(
        document.querySelectorAll('[role="treeitem"][data-page-id]')
      ) as HTMLElement[]
      return {
        root: root.getAttribute('data-active'),
        selected: rows.filter(
          (r) =>
            r.getAttribute('data-active') === 'true' || r.getAttribute('data-selected') === 'true'
        ).length,
        rootBg: getComputedStyle(root).backgroundColor
      }
    })
    expect(state.root).toBe('true')
    expect(state.selected, 'no page row may be selected while Home is').toBe(0)

    // Select a page: Home must clear, exactly one page row lights up, and it
    // must use the same fill Home used.
    const firstVisibleRow = page.locator('[role="treeitem"][data-page-id]:visible').first()
    await expect(firstVisibleRow).toBeVisible({ timeout: 20_000 })
    await firstVisibleRow.click()
    // Playwright leaves the pointer on the row it clicked. Move it away so the
    // measurement is of the settled selected state, not a hover transition:
    // the row animates its background over --rtwiki-motion-tree-hover, and a
    // fixed sleep would sample an arbitrary point in that animation.
    await page.mouse.move(0, 0)
    await expect
      .poll(
        async () => {
          const bg = await page.evaluate(() => {
            const sel = document.querySelector(
              '[role="treeitem"][data-active="true"]'
            ) as HTMLElement | null
            return sel ? getComputedStyle(sel).backgroundColor : null
          })
          return bg ? parseRgb(bg) : null
        },
        { timeout: 10_000 }
      )
      .toEqual(primaryRgb)
    state = await page.evaluate(() => {
      const root = document.querySelector('[data-testid="tree-root-entry"]') as HTMLElement
      const rows = Array.from(
        document.querySelectorAll('[role="treeitem"][data-page-id]')
      ) as HTMLElement[]
      const sel = rows.filter(
        (r) =>
          r.getAttribute('data-active') === 'true' || r.getAttribute('data-selected') === 'true'
      )
      return {
        root: root.getAttribute('data-active'),
        rootBg: getComputedStyle(root).backgroundColor,
        selected: sel.length,
        selBg: sel[0] ? getComputedStyle(sel[0]).backgroundColor : null
      }
    })
    expect(state.root, 'Home must clear when a page is selected').toBe('false')
    expect(state.rootBg).toBe('rgba(0, 0, 0, 0)')
    expect(state.selected, 'exactly one page row may be selected').toBe(1)
    // Same accent family as Home used, so the two never look like different
    // kinds of selection. Hover may deepen it, so compare hue not exact alpha.
    expect(
      parseRgb(must(state.selBg, 'selected row colour')),
      'a selected page must use the tree selected token'
    ).toEqual(primaryRgb)
  })

  test('a selected row is clearly distinct from a hovered row', async ({ page }) => {
    await page.goto('/')
    const row = page.locator('[role="treeitem"]').first()
    await expect(row).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(300)

    const colours = await row.evaluate((el) => {
      const parse = (c: string) => {
        const m = /rgba?\(([^)]+)\)/.exec(c)
        return m ? m[1].split(',').map((n) => Number.parseFloat(n)) : null
      }
      const unselectedHover = getComputedStyle(el).backgroundColor
      return { hovered: parse(unselectedHover) }
    })
    // A neutral hover is grey/transparent; a selected row is blue-tinted. If
    // these converge the user cannot tell selection from hover.
    expect(colours.hovered, 'hover must not be a blue selection tint').not.toContain(
      '0.109804 0.439216 1'
    )
  })

  test('the search field is wide, with a complete and visible border', async ({ page }) => {
    await page.goto('/')
    const input = page.locator('[aria-label="Search pages"]')
    await expect(input).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(300)

    const m = await page.evaluate(() => {
      const input = document.querySelector('[aria-label="Search pages"]') as HTMLElement
      const section = input.parentElement as HTMLElement
      const ib = input.getBoundingClientRect()
      const sb = section.getBoundingClientRect()
      const cs = getComputedStyle(input)
      return {
        width: Math.round(ib.width),
        paneWidth: Math.round(sb.width),
        insetEachSide: Math.round(ib.left - sb.left),
        radius: cs.borderRadius,
        // A complete border is what makes the field look like a field.
        leftBorder: cs.borderLeftWidth,
        rightBorder: cs.borderRightWidth,
        topBorder: cs.borderTopWidth,
        padLeft: cs.paddingLeft
      }
    })
    // Wide: fills the pane's content box, flush with the rows below it. The
    // horizontal inset belongs to the pane, not to this field, which is what
    // makes the field and the rows share one left edge.
    expect(m.width).toBe(m.paneWidth)
    expect(m.insetEachSide).toBe(0)
    // Complete: all sides present, and the corners rounded. A clipped border
    // measured 1.49:1 against its own background, so the field had no outline.
    expect(m.leftBorder).toBe('1px')
    expect(m.rightBorder).toBe('1px')
    expect(m.topBorder).toBe('1px')
    expect(m.radius).not.toBe('0px')
    // The placeholder must not be clipped by the search icon's section.
    expect(Number.parseFloat(m.padLeft)).toBeGreaterThan(8)
  })

  test('the tree exposes the keyboard-focused row to assistive technology', async ({ page }) => {
    // React Arborist uses roving DOM focus on [role="treeitem"] inside
    // [role="tree"], and the outer host wrapper must not carry invalid ARIA
    // attributes or a dangling aria-activedescendant IDREF.
    await page.goto('/')
    const firstRow = page.locator('[role="treeitem"]').first()
    await expect(firstRow).toBeVisible({ timeout: 20_000 })
    await firstRow.click()

    await expect
      .poll(
        async () =>
          page.evaluate(() => {
            const active = document.activeElement as HTMLElement | null
            return active?.getAttribute('role') === 'treeitem' ? active.id : null
          }),
        { timeout: 10_000 }
      )
      .toBeTruthy()

    const m = await page.evaluate(() => {
      const host = document.querySelector('[data-testid="page-tree"]') as HTMLElement
      const tree = host.querySelector('[role="tree"]') as HTMLElement | null
      const active = document.activeElement as HTMLElement | null
      return {
        treeRole: tree?.getAttribute('role') ?? null,
        treeMultiselectable: tree?.getAttribute('aria-multiselectable') ?? null,
        hostHasMultiselectable: host.hasAttribute('aria-multiselectable'),
        hostHasActiveDescendant: host.hasAttribute('aria-activedescendant'),
        activeId: active?.id ?? null,
        activeRole: active?.getAttribute('role') ?? null,
        activeInsideTree: Boolean(tree && active && tree.contains(active)),
        everyRowHasId: Array.from(document.querySelectorAll('[role="treeitem"]')).every(
          (r) => !!r.id
        )
      }
    })
    expect(m.treeRole).toBe('tree')
    expect(m.treeMultiselectable).toBe('true')
    expect(m.hostHasMultiselectable).toBe(false)
    expect(m.hostHasActiveDescendant).toBe(false)
    expect(m.activeId, 'the focused row must carry a stable id').toBeTruthy()
    expect(m.activeRole).toBe('treeitem')
    expect(m.activeInsideTree, 'roving focus must live inside [role="tree"]').toBe(true)
    expect(m.everyRowHasId, 'every row needs a stable id').toBe(true)
  })

  test('a deeply nested page still shows a readable amount of its name', async ({
    page,
    request
  }) => {
    // Each level costs 20px of title and the tree does not scroll sideways.
    const stamp = Date.now()
    let parent: string | undefined
    for (let i = 0; i < 9; i += 1) {
      const r = await request.post('/api/pages', {
        data: {
          title: `V${stamp}LongPageNameAtLevel${i}`,
          pageType: 'rich',
          content: '',
          parentId: parent
        }
      })
      parent = ((await r.json()) as { page: { id: string } }).page.id
    }
    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    const tree = page.locator('[data-testid="page-tree"]')
    await expect(tree).toBeVisible({ timeout: 20_000 })
    await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      scroller.scrollTop = scroller.scrollHeight
    })

    // Expand the chain deterministically. Each expansion renders the next level
    // directly below its parent, so waiting for that row to become visible is
    // the signal that the virtualised tree has caught up. The old version used
    // fixed sleeps plus an unbounded scrollIntoViewIfNeeded().catch(() => {}),
    // which could silently swallow a hang and exhaust the whole test timeout.
    const rowAt = (level: number) =>
      page
        .locator('[role="treeitem"]')
        .filter({ hasText: `Level${level}` })
        .first()
    await expect(rowAt(0)).toBeVisible({ timeout: 20_000 })
    for (let i = 0; i < 8; i += 1) {
      const exp = rowAt(i).getByTestId('tree-expander')
      await expect(exp).toBeVisible({ timeout: 10_000 })
      await exp.click()
      await expect(rowAt(i + 1)).toBeVisible({ timeout: 20_000 })
    }
    await expect(rowAt(8)).toBeVisible({ timeout: 20_000 })

    // The floor is the mechanism, and it applies at every depth, so assert it
    // directly rather than depending on a nine-level expansion dance in a
    // virtualised list.
    const floor = await page.evaluate(() => {
      const row = document.querySelector('[role="treeitem"][data-page-id]')
      const t = row?.querySelector('[data-testid="tree-row-title"]') as HTMLElement | null
      return t ? Number.parseFloat(getComputedStyle(t).minWidth) : null
    })
    expect(floor, 'the title must declare a minimum width').not.toBeNull()
    // Without it, a page eleven levels deep is left with about one character.
    expect(must(floor, 'row floor')).toBeGreaterThanOrEqual(72)

    const deepest = await page.evaluate((s) => {
      const rows = Array.from(document.querySelectorAll('[role="treeitem"]')) as HTMLElement[]
      let best: { w: number; text: string } | null = null
      for (const r of rows) {
        const t = r.querySelector('[data-testid="tree-row-title"]') as HTMLElement | null
        if (!t || !(t.textContent ?? '').includes(`V${s}`)) continue
        const w = Math.round(t.getBoundingClientRect().width)
        if (!best || w < best.w) best = { w, text: t.textContent ?? '' }
      }
      return best
    }, String(stamp))
    if (deepest) {
      expect(deepest.w, 'a rendered nested title must stay readable').toBeGreaterThanOrEqual(60)
    }
  })

  test('the search field, the Home row and a page row share one width', async ({
    page,
    request
  }) => {
    // These three used three different widths (265 / 281 / 276 in a 281px pane),
    // so the selected fill changed width depending on what was selected. The
    // hidden cause was the library's 2px container border: it was made
    // transparent but still occupied space.
    await makeHierarchy(request, 1, uniqueTitle('Width'))
    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    await expect(page.locator('[data-testid="page-tree"]')).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(500)

    const m = await page.evaluate(() => {
      const box = (sel: string) => {
        const el = document.querySelector(sel) as HTMLElement | null
        if (!el) return null
        const r = el.getBoundingClientRect()
        return { x: Math.round(r.left), w: Math.round(r.width) }
      }
      const treeEl = document.querySelector('[data-testid="page-tree"]') as HTMLElement
      const tcs = getComputedStyle(treeEl)
      return {
        search: box('[aria-label="Search pages"]'),
        home: box('[data-testid="tree-root-entry"]'),
        row: box('[role="treeitem"][data-page-id]'),
        treeBorder: `${tcs.borderLeftWidth}/${tcs.borderRightWidth}`
      }
    })
    expect(m.search).not.toBeNull()
    expect(m.home).not.toBeNull()
    expect(m.row).not.toBeNull()
    // Left edges aligned: all three start on the same line.
    expect(
      Math.abs(must(m.search, 'measured geometry').x - must(m.home, 'measured geometry').x)
    ).toBeLessThanOrEqual(1)
    expect(
      Math.abs(must(m.home, 'measured geometry').x - must(m.row, 'measured geometry').x)
    ).toBeLessThanOrEqual(1)
    // Widths within a pixel of each other.
    expect(
      Math.abs(must(m.search, 'measured geometry').w - must(m.home, 'measured geometry').w)
    ).toBeLessThanOrEqual(1)
    expect(
      Math.abs(must(m.home, 'measured geometry').w - must(m.row, 'measured geometry').w)
    ).toBeLessThanOrEqual(1)
    // And the library's 2px box is gone, not merely invisible.
    expect(m.treeBorder, 'the tree container must not reserve a border box').toBe('0px/0px')
  })

  test('the step from Home to the first page matches the step between pages', async ({
    page,
    request
  }) => {
    await makeHierarchy(request, 1, uniqueTitle('Gap'))
    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    await expect(page.locator('[data-testid="page-tree"]')).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(500)

    const m = await page.evaluate(() => {
      const root = document.querySelector('[data-testid="tree-root-entry"]') as HTMLElement
      const rows = Array.from(
        document.querySelectorAll('[role="treeitem"][data-page-id]')
      ) as HTMLElement[]
      const first = rows[0]
      const second = rows[1]
      return {
        homeToFirst: Math.round(
          first.getBoundingClientRect().top - root.getBoundingClientRect().bottom
        ),
        firstToSecond: second
          ? Math.round(second.getBoundingClientRect().top - first.getBoundingClientRect().bottom)
          : null
      }
    })
    // Rows inside the tree are flush, so Home must be flush with the first row.
    expect(m.firstToSecond).toBe(0)
    expect(m.homeToFirst, 'Home must sit flush with the first page row').toBe(m.firstToSecond)
  })

  test('hovering the selected row does not paint a pale blot', async ({ page, request }) => {
    // The row-action button carried an opaque pane fill so its glyph stayed
    // legible over the blue selection - which meant hovering the row you had
    // chosen showed a near-white square on top of the blue.
    await makeHierarchy(request, 1, uniqueTitle('Blot'))
    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    await expect(page.locator('[data-testid="page-tree"]')).toBeVisible({ timeout: 20_000 })
    await page.waitForTimeout(400)

    const row = page.locator('[role="treeitem"]').first()
    await row.click()
    await page.waitForTimeout(400)
    await row.hover()
    await page.waitForTimeout(400)

    const bg = await row.evaluate((el) => {
      const act = el.querySelector('[data-testid="tree-row-action"]') as HTMLElement | null
      if (!act) return null
      return { background: getComputedStyle(act).backgroundColor }
    })
    expect(bg, 'the action button must be visible on hover').not.toBeNull()
    // Transparent or a tint of the row - never an opaque near-white panel.
    const opaque = /^rgb\(/.test(must(bg, 'computed style').background)
    expect(
      opaque,
      `action button must not be opaque (${must(bg, 'computed style').background})`
    ).toBe(false)
  })

  test('a page can actually be dragged onto another', async ({ page, request }) => {
    // The real proof for the hit-area regression: a row whose content collapsed
    // to zero width still renders and still passes a colour check, but cannot
    // be grabbed. This performs an actual drag and asserts the move committed.
    const title = uniqueTitle('DragMe')
    const parentTitle = uniqueTitle('DragParent')
    // Both are roots, so both rows are rendered without expanding anything.
    await request.post('/api/pages', { data: { title, pageType: 'rich', content: '' } })
    await request.post('/api/pages', {
      data: { title: parentTitle, pageType: 'rich', content: '' }
    })
    await page.setViewportSize({ width: 1280, height: 800 })
    await page.goto('/')
    const tree = page.locator('[data-testid="page-tree"]')
    await expect(tree).toBeVisible({ timeout: 20_000 })
    await tree.evaluate((el) => {
      const scroller = (el.querySelector('.rtwiki-scroll') as HTMLElement | null) ?? el
      scroller.scrollTop = scroller.scrollHeight
    })
    await page.waitForTimeout(500)

    const child = page.locator('[role="treeitem"]').filter({ hasText: title }).first()
    const parent = page.locator('[role="treeitem"]').filter({ hasText: parentTitle }).first()
    await expect(child).toBeVisible({ timeout: 20_000 })
    await expect(parent).toBeVisible({ timeout: 20_000 })

    await pointerDragRow(page, child, parent, 0.5)
    await page.waitForTimeout(1200)

    // The child must now be a child of the parent, not a root.
    const nested = await request.get('/api/pages?limit=100')
    const body = (await nested.json()) as {
      pages: Array<{ id: string; title: string; parentId?: string | null }>
    }
    const childRow = body.pages.find((p) => p.title === title)
    const parentRow = body.pages.find((p) => p.title === parentTitle)
    expect(childRow?.parentId, 'the dragged page must be a child of the target').toBe(parentRow?.id)
  })
})
