import { Badge, type MantineColor } from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import {
  IconAlertTriangle,
  IconBook,
  IconBulb,
  IconCalendar,
  IconCheck,
  IconCode,
  IconFile,
  IconFileText,
  IconFolder,
  IconHeart,
  IconHelp,
  IconLink,
  IconMusic,
  IconPhoto,
  IconRocket,
  IconStar
} from '@tabler/icons-react'
import type { JSX } from 'react'
import type { CSSVars } from '../style-props.js'
import classes from './page-identity-badge.module.css'
import { pageTypeLabel } from './page-type-badge.js'
import { PageTypeIcon } from './page-type-icon.js'

/**
 * The one note-icon → Tabler component mapping. No surface owns a second copy:
 * the tree host renders the same element to static markup, and every React
 * surface renders it through {@link PageIdentityBadge}.
 */
const NOTE_ICON_COMPONENTS: Record<NoteIcon, typeof IconFileText> = {
  note: IconFileText,
  book: IconBook,
  star: IconStar,
  heart: IconHeart,
  idea: IconBulb,
  question: IconHelp,
  warning: IconAlertTriangle,
  check: IconCheck,
  code: IconCode,
  file: IconFile,
  folder: IconFolder,
  calendar: IconCalendar,
  link: IconLink,
  photo: IconPhoto,
  music: IconMusic,
  rocket: IconRocket
}

/**
 * Resolves a stored colour to a Mantine theme colour token. `null` means "no
 * override": the surface keeps its existing styling, so a page with no identity
 * set looks exactly as it did before icons/colours existed.
 */
export function noteIdentityColor(color: NoteColor | null): MantineColor | undefined {
  return color ?? undefined
}

/**
 * CSS-variable form of the same token, for the imperative tree host which
 * renders the icon into static markup rather than through React.
 */
export function noteIdentityColorVar(color: NoteColor | null): string | undefined {
  return color === null ? undefined : `var(--mantine-color-${color}-filled)`
}

/**
 * The icon element for a page identity. Shared by the React badge and the
 * imperative tree host, so the "custom icon vs page-type default" decision has
 * exactly one owner.
 */
export function pageIdentityIconElement(
  pageType: PageType,
  icon: NoteIcon | null,
  size: number
): JSX.Element {
  if (icon !== null) {
    const Icon = NOTE_ICON_COMPONENTS[icon]
    return <Icon size={size} stroke={1.75} />
  }
  return <PageTypeIcon pageType={pageType} size={size} />
}

export interface PageIdentityBadgeProps {
  pageType: PageType
  icon?: NoteIcon | null
  color?: NoteColor | null
  /** Icon size in px. Defaults to 16. */
  size?: number
  /** Show the page-type label beside the icon. Defaults to false. */
  withLabel?: boolean
  className?: string
  testId?: string
}

/**
 * The single per-page identity badge used by the tree, tabs, status bar, right
 * sidebar, breadcrumb and dashboard cards. It shows the page's own icon (or the
 * page-type default when unset), tinted with its Mantine colour when set, and
 * optionally the page-type label from the one shared `pageTypeLabel` accessor —
 * never a second label or colour source.
 */
export function PageIdentityBadge({
  pageType,
  icon = null,
  color = null,
  size = 16,
  withLabel = false,
  className,
  testId
}: PageIdentityBadgeProps): JSX.Element {
  const glyph = pageIdentityIconElement(pageType, icon, size)
  const label = pageTypeLabel(pageType)

  if (!withLabel) {
    return (
      <span
        className={[classes.identityIcon, className].filter(Boolean).join(' ')}
        data-testid={testId}
        role="img"
        aria-label={label}
        style={
          {
            '--rtwiki-identity-color':
              color === null ? 'inherit' : `var(--mantine-color-${color}-filled)`
          } as CSSVars
        }
      >
        {glyph}
      </span>
    )
  }

  return (
    <Badge
      color={noteIdentityColor(color)}
      variant="light"
      size="sm"
      className={className}
      data-testid={testId}
    >
      {glyph}
      {label}
    </Badge>
  )
}
