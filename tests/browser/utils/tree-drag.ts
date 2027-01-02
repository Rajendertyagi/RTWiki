import type { Locator, Page } from '@playwright/test'

/**
 * Performs a real pointer drag between two tree rows for `@dnd-kit/core`
 * (`PointerSensor`). Unlike Playwright's `locator.dragTo()` which dispatches
 * HTML5 DnD events, `@dnd-kit` tracks pointerdown/pointermove/pointerup.
 *
 * `fractionY` selects the vertical landing point inside `target`:
 *   ~0.1 = before (top edge), 0.5 = inside (centre), ~0.9 = after (bottom edge).
 */
export async function pointerDragRow(
  page: Page,
  source: Locator,
  target: Locator,
  fractionY = 0.5
): Promise<void> {
  await target.scrollIntoViewIfNeeded()
  await source.scrollIntoViewIfNeeded()
  // Wait for react-window's isScrolling debounce (which sets pointer-events: none
  // on ListInnerElement after a programmatic scroll) so mouse.down() hits the
  // row's dragHandle rather than Arborist's background DropContainer.
  await source.evaluate(
    (el) =>
      new Promise<void>((resolve) => {
        const deadline = performance.now() + 1000
        const check = (): void => {
          if (getComputedStyle(el).pointerEvents !== 'none' || performance.now() >= deadline) {
            resolve()
            return
          }
          requestAnimationFrame(check)
        }
        // Wait two frames so any async scroll event from scrollIntoViewIfNeeded
        // has already triggered react-window's isScrolling state before we poll.
        requestAnimationFrame(() => requestAnimationFrame(check))
      })
  )
  const srcBox = await source.boundingBox()
  if (!srcBox) throw new Error('source row is not visible')
  const initialDstBox = await target.boundingBox()
  if (!initialDstBox) throw new Error('target row is not visible')

  const srcX = srcBox.x + Math.round(srcBox.width / 2)
  const srcY = srcBox.y + Math.round(srcBox.height / 2)
  const nudgeY = srcY + (initialDstBox.y < srcBox.y ? -10 : 10)

  await page.mouse.move(srcX, srcY)
  await page.mouse.down()
  // Initial move past @dnd-kit MouseSensor 5px activation threshold.
  await page.mouse.move(srcX, nudgeY, { steps: 4 })
  await page.waitForTimeout(40)

  // Re-measure target after drag activation in case @dnd-kit auto-scroll shifted the list.
  const dstBox = (await target.boundingBox()) ?? initialDstBox
  const dstX = dstBox.x + Math.round(dstBox.width / 2)
  const dstY =
    dstBox.y + Math.max(4, Math.min(dstBox.height - 4, Math.round(dstBox.height * fractionY)))

  await page.mouse.move(dstX, dstY, { steps: 14 })
  await page.waitForTimeout(60)
  // Re-confirm final pointer coordinates right before drop.
  const finalDstBox = (await target.boundingBox()) ?? dstBox
  const finalDstY =
    finalDstBox.y +
    Math.max(4, Math.min(finalDstBox.height - 4, Math.round(finalDstBox.height * fractionY)))
  await page.mouse.move(dstX + 1, finalDstY, { steps: 2 })
  await page.waitForTimeout(60)
  await page.mouse.up()
}
