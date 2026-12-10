import type { PageType } from '@rtwiki/shared/contracts/pages'
import {
  IconFileCode,
  IconFileText,
  IconLetterM,
  IconNetwork,
  IconWorld
} from '@tabler/icons-react'
import type { JSX } from 'react'
import { PAGE_TYPE_REGISTRY, type PageTypeIconKey } from '../features/pages/page-type-registry.js'

const ICONS: Record<PageTypeIconKey, typeof IconFileText> = {
  document: IconFileText,
  html: IconWorld,
  markdown: IconLetterM,
  diagram: IconNetwork,
  code: IconFileCode,
  file: IconFileText,
  render: IconNetwork
}

/** Single React source of truth for the small page-type icon in chrome. */
export function PageTypeIcon({
  pageType,
  size = 16
}: {
  pageType: PageType
  size?: number
}): JSX.Element {
  const Icon = ICONS[PAGE_TYPE_REGISTRY[pageType].iconKey]
  return <Icon size={size} />
}
