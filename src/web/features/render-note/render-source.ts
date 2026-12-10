import type { PageType } from '@rtwiki/shared/contracts/pages'
import { parseCodeContent } from '@rtwiki/shared/schemas/code-content'

/**
 * Pure resolution of a Render Note's linked source record.
 *
 * Only a living Code Note is accepted. A missing, deleted or retyped target
 * resolves to null so the caller reports it instead of executing stale bytes.
 * Kept out of the React component so the rule is testable without a DOM.
 */
export interface LinkablePage {
  id: string
  title: string
  pageType: PageType
  content: string
}

export interface ResolvedRenderSource {
  title: string
  source: string
}

export function resolveLinkedSource(
  sourceId: string,
  linkablePages: readonly LinkablePage[]
): ResolvedRenderSource | null {
  if (sourceId.length === 0) return null
  const page = linkablePages.find((entry) => entry.id === sourceId)
  if (page?.pageType !== 'code') return null
  const parsed = parseCodeContent(page.content)
  return parsed.ok ? { title: page.title, source: parsed.content.source } : null
}
