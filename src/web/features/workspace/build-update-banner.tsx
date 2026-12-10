import { Button, Group, Paper, Text } from '@mantine/core'
import { UI_TEXT } from '../../config/index.js'
import classes from './build-update-banner.module.css'

/**
 * Non-blocking notice that the server is serving a newer build than this tab.
 *
 * Deliberately not an automatic reload: the user may be mid-edit, and the
 * autosave draft is theirs to finish. One button, one sentence, no knowledge
 * of caches or hard reloads required.
 */
export function BuildUpdateBanner({ visible }: { visible: boolean }): JSX.Element | null {
  if (!visible) return null
  return (
    <Paper
      className={classes.banner}
      shadow="md"
      p="sm"
      withBorder
      role="status"
      data-testid="build-update-banner"
    >
      <Group gap="sm" wrap="nowrap">
        <Text size="sm">{UI_TEXT.buildUpdateMessage}</Text>
        <Button size="compact-sm" onClick={() => window.location.reload()}>
          {UI_TEXT.buildUpdateReload}
        </Button>
      </Group>
    </Paper>
  )
}
