import {
  ActionIcon,
  ColorSwatch,
  Divider,
  Group,
  Popover,
  SimpleGrid,
  Stack,
  Text,
  UnstyledButton
} from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import {
  NOTE_COLORS,
  NOTE_ICONS,
  type NoteColor,
  type NoteIcon
} from '@rtwiki/shared/schemas/note-identity'
import { IconCheck } from '@tabler/icons-react'
import { type JSX, useState } from 'react'
import { NOTE_COLOR_LABELS, NOTE_ICON_LABELS, UI_TEXT } from '../config/index.js'
import { PageIdentityBadge, pageIdentityIconElement } from './page-identity-badge.js'

export interface PageIdentityPickerProps {
  pageType: PageType
  icon: NoteIcon | null
  color: NoteColor | null
  /**
   * Persists the chosen identity through the versioned page-save path. Resolves
   * to true only when the server accepted the write. The picker is controlled:
   * it never renders a value as saved until its owner re-renders with the
   * server page, so a rejected write (including a 409) leaves the last
   * server-known values on screen instead of a local optimistic guess.
   */
  onChange: (icon: NoteIcon | null, color: NoteColor | null) => Promise<boolean>
}

/**
 * The one user-facing control for a page's icon and colour.
 *
 * The target is the same {@link PageIdentityBadge} every other surface uses, so
 * the glyph a user sees in the header is exactly the one they edit here. The
 * icon grid reuses the shared `pageIdentityIconElement` mapping — no second
 * icon table — and the swatches are Mantine theme colour tokens, never raw hex.
 *
 * Selecting an icon keeps the current colour and vice versa; Clear sets both
 * to `null`, which the server stores as "unset" (the page-type default).
 */
export function PageIdentityPicker({
  pageType,
  icon,
  color,
  onChange
}: PageIdentityPickerProps): JSX.Element {
  const [opened, setOpened] = useState(false)

  const apply = async (nextIcon: NoteIcon | null, nextColor: NoteColor | null): Promise<void> => {
    const saved = await onChange(nextIcon, nextColor)
    if (saved) setOpened(false)
  }

  return (
    <Popover
      opened={opened}
      onChange={setOpened}
      position="bottom-start"
      withArrow
      shadow="md"
      withinPortal
    >
      <Popover.Target>
        <ActionIcon
          variant="subtle"
          aria-label={UI_TEXT.pageIdentityPickerLabel}
          title={UI_TEXT.pageIdentityPickerLabel}
          // A controlled Mantine Popover does not wire its own target click;
          // the owner must toggle `opened` (see use-popover.mjs).
          onClick={() => setOpened((value) => !value)}
          data-testid="page-identity-picker-target"
        >
          <PageIdentityBadge pageType={pageType} icon={icon} color={color} size={16} />
        </ActionIcon>
      </Popover.Target>
      <Popover.Dropdown
        data-testid="page-identity-picker-dropdown"
        styles={{ dropdown: { maxWidth: 'calc(100vw - 16px)' } }}
      >
        <Stack gap="xs">
          <Text size="xs" fw={600} c="dimmed">
            {UI_TEXT.pageIdentityIconSection}
          </Text>
          <SimpleGrid cols={8} spacing="xs">
            {NOTE_ICONS.map((candidate) => (
              <ActionIcon
                key={candidate}
                variant={candidate === icon ? 'filled' : 'subtle'}
                color={color ?? 'gray'}
                aria-label={NOTE_ICON_LABELS[candidate]}
                data-testid={`page-identity-icon-${candidate}`}
                onClick={() => void apply(candidate, color)}
              >
                {pageIdentityIconElement(pageType, candidate, 16)}
              </ActionIcon>
            ))}
          </SimpleGrid>

          <Divider />

          <Text size="xs" fw={600} c="dimmed">
            {UI_TEXT.pageIdentityColorSection}
          </Text>
          <Group gap="xs" wrap="wrap">
            {NOTE_COLORS.map((candidate) => (
              <ColorSwatch
                key={candidate}
                component="button"
                type="button"
                color={`var(--mantine-color-${candidate}-filled)`}
                size={26}
                aria-label={NOTE_COLOR_LABELS[candidate]}
                aria-pressed={candidate === color}
                data-testid={`page-identity-color-${candidate}`}
                onClick={() => void apply(icon, candidate)}
              >
                {candidate === color ? (
                  <IconCheck size={12} color="var(--mantine-color-white)" />
                ) : null}
              </ColorSwatch>
            ))}
          </Group>

          <Divider />

          <UnstyledButton
            onClick={() => void apply(null, null)}
            aria-label={UI_TEXT.pageIdentityClear}
            data-testid="page-identity-clear"
          >
            <Text size="xs" c="dimmed">
              {UI_TEXT.pageIdentityClear}
            </Text>
          </UnstyledButton>
        </Stack>
      </Popover.Dropdown>
    </Popover>
  )
}
