import { expect, type Page } from '@playwright/test'

/** One distinct `.tok-*` class and its computed colour. */
export interface TokenColour {
  cls: string
  color: string
  base: string
}

/** Collects every token class the editor emitted, with its computed colour. */
export async function tokenColours(page: Page, editorTestId: string): Promise<TokenColour[]> {
  return page.evaluate((testId) => {
    const host = document.querySelector(`[data-testid="${testId}"]`)
    if (!host) return []
    const content = host.querySelector('.cm-content') as HTMLElement | null
    const base = content ? getComputedStyle(content).color : ''
    const seen = new Map<string, { cls: string; color: string; base: string }>()
    for (const span of Array.from(host.querySelectorAll('.cm-content span'))) {
      for (const cls of Array.from(span.classList)) {
        if (!cls.startsWith('tok-') || seen.has(cls)) continue
        seen.set(cls, { cls, color: getComputedStyle(span).color, base })
      }
    }
    return Array.from(seen.values()).sort((a, b) => a.cls.localeCompare(b.cls))
  }, editorTestId)
}

/** Asserts token spans exist and none inherits the base text colour. */
export async function expectAllTokensColoured(
  page: Page,
  editorTestId: string,
  label: string
): Promise<void> {
  await expect
    .poll(async () => (await tokenColours(page, editorTestId)).length, {
      timeout: 10_000,
      message: `${label}: the editor must emit token spans`
    })
    .toBeGreaterThan(0)
  const tokens = await tokenColours(page, editorTestId)
  const uncoloured = tokens.filter((t) => t.color === t.base).map((t) => t.cls)
  expect(uncoloured, `${label}: token classes still in the base text colour`).toEqual([])
}
