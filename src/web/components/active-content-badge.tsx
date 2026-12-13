import { Badge, Menu } from '@mantine/core'
import { IconCheck } from '@tabler/icons-react'
import { UI_TEXT } from '../config/index.js'
import classes from './active-content-badge.module.css'

/**
 * One kind of active content the badge reports and controls.
 *
 * The owning editor supplies the state and the toggle; this component holds no
 * state of its own. That is deliberate: the HTML page's JavaScript gate lives
 * in `content.jsEnabled` / `toggleJs`, and a Render Note's gate lives in its
 * content `enabled` flag. A second copy of either flag here would drift from
 * the one the preview actually reads.
 */
export interface ActiveContentEntry {
  /** Stable id, used as the React key and as a test-id suffix. */
  id: string
  /** Human-readable label, from UI_TEXT. */
  label: string
  /** Whether this kind of active content is currently enabled. */
  enabled: boolean
  /** Enables or disables this kind of active content. */
  onToggle: () => void
}

export interface ActiveContentBadgeProps {
  entries: ActiveContentEntry[]
  /** Short state summary shown on the badge itself, from UI_TEXT. */
  summary: string
  /** Accessible label and menu heading, from UI_TEXT. */
  label: string
  /** Test id for the badge target; each entry appends `-${id}`. */
  testId?: string
}

/**
 * Pure state derivation shared by the badge and its tests.
 *
 * `active` is true when at least one kind of active content is enabled. It is
 * exported so the colour decision can be asserted without mounting Mantine's
 * portal-based Menu in a DOM harness.
 */
export function deriveActiveContentState(entries: ActiveContentEntry[]): { active: boolean } {
  return { active: entries.some((entry) => entry.enabled) }
}

/**
 * Visible status/control for active content on a page.
 *
 * The badge reports the current state at a glance and the menu lets the user
 * change it. It is a user-facing surface only: the owning editor's flag is
 * what actually gates execution (ADR-048), and this component never touches
 * either preview.
 */
export function ActiveContentBadge({
  entries,
  summary,
  label,
  testId = 'active-content-badge'
}: ActiveContentBadgeProps): JSX.Element {
  const { active } = deriveActiveContentState(entries)

  return (
    <Menu shadow="md" position="bottom-end" width={260} withinPortal>
      <Menu.Target>
        <Badge
          component="button"
          className={classes.target}
          color={active ? 'orange' : 'gray'}
          variant="light"
          size="sm"
          aria-label={label}
          title={label}
          data-testid={testId}
          data-active={active ? 'true' : 'false'}
        >
          {summary}
        </Badge>
      </Menu.Target>
      <Menu.Dropdown>
        <Menu.Label>{label}</Menu.Label>
        {entries.map((entry) => (
          <Menu.Item
            key={entry.id}
            onClick={entry.onToggle}
            rightSection={
              <span className={classes.state}>
                {entry.enabled ? UI_TEXT.activeContentOn : UI_TEXT.activeContentOff}
                {entry.enabled ? <IconCheck size={12} aria-hidden="true" /> : null}
              </span>
            }
            data-testid={`${testId}-${entry.id}`}
          >
            {entry.label}
          </Menu.Item>
        ))}
        <Menu.Divider />
        <Menu.Label className={classes.note}>{UI_TEXT.jsSandboxHint}</Menu.Label>
      </Menu.Dropdown>
    </Menu>
  )
}
