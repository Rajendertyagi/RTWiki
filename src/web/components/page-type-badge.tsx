import { Badge } from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import { UI_TEXT } from '../config/index.js'
import { PAGE_TYPE_REGISTRY } from '../features/pages/page-type-registry.js'

const COLORS: Record<PageType, string> = {
  rich: 'blue',
  html: 'teal',
  markdown: 'cyan',
  diagram: 'violet',
  code: 'gray',
  file: 'orange',
  render: 'grape'
}

interface PageTypeBadgeProps {
  pageType: PageType
}

/**
 * Single readable label source for every page type. The registry owns the
 * type → UI_TEXT key mapping; this function is the only accessor that turns it
 * into a string, so no consumer needs a second label table.
 */
export function pageTypeLabel(pageType: PageType): string {
  return UI_TEXT[PAGE_TYPE_REGISTRY[pageType].labelKey]
}

export function PageTypeBadge({ pageType }: PageTypeBadgeProps): JSX.Element {
  return (
    <Badge color={COLORS[pageType]} variant="light" size="sm">
      {pageTypeLabel(pageType)}
    </Badge>
  )
}
