import {
  ActionIcon,
  Divider,
  Popover,
  SegmentedControl,
  Select,
  Stack,
  Switch,
  Text,
  Tooltip,
  UnstyledButton
} from '@mantine/core'
import { IconDotsVertical, IconFocusCentered, IconFoldDown, IconFoldUp } from '@tabler/icons-react'
import { type JSX, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import { TREE_SORT_KEYS, TREE_SORT_LABELS } from '../features/sidebar/tree-model.js'
import type {
  TreeDensity,
  TreeFilterMode,
  TreeSort
} from '../features/workspace/layout-preferences.js'
import classes from './sidebar.module.css'

const TREE_SORT_OPTIONS = TREE_SORT_KEYS.map((key) => ({
  value: key,
  label: TREE_SORT_LABELS[key]
}))

const TREE_DENSITY_OPTIONS = [
  { value: 'relaxed', label: UI_TEXT.treeDensityRelaxed },
  { value: 'dense', label: UI_TEXT.treeDensityDense }
]

const TREE_FILTER_MODE_OPTIONS = [
  { value: 'hide', label: UI_TEXT.treeFilterModeHide },
  { value: 'dim', label: UI_TEXT.treeFilterModeDim }
]

interface SidebarSettingsPopoverProps {
  hasPages: boolean
  selectedId: string | null
  followActive: boolean
  showBacklinkCounts: boolean
  showTreeGuides: boolean
  treeSort: TreeSort
  treeDensity: TreeDensity
  treeFilterMode: TreeFilterMode
  onLocateActive: () => void
  onExpandAll: () => void
  onCollapseAll: () => void
  onFollowActiveChange?: (next: boolean) => void
  onShowBacklinkCountsChange?: (next: boolean) => void
  onShowTreeGuidesChange?: (next: boolean) => void
  onTreeSortChange?: (next: TreeSort) => void
  onTreeDensityChange?: (next: TreeDensity) => void
  onTreeFilterModeChange?: (next: TreeFilterMode) => void
}

/**
 * Floating bottom-right tree settings trigger (⋮) and grouped popover.
 *
 * Groups: Actions (Locate active, Expand all, Collapse all),
 * Behavior (Follow active, Backlink counts, Tree guide lines),
 * View (Sort order, Row density, Filter mode).
 */
export function SidebarSettingsPopover({
  hasPages,
  selectedId,
  followActive,
  showBacklinkCounts,
  showTreeGuides,
  treeSort,
  treeDensity,
  treeFilterMode,
  onLocateActive,
  onExpandAll,
  onCollapseAll,
  onFollowActiveChange,
  onShowBacklinkCountsChange,
  onShowTreeGuidesChange,
  onTreeSortChange,
  onTreeDensityChange,
  onTreeFilterModeChange
}: SidebarSettingsPopoverProps): JSX.Element {
  const [opened, setOpened] = useState(false)

  return (
    <div className={classes.floatingSettings}>
      <Popover
        opened={opened}
        onChange={setOpened}
        position="top-end"
        withArrow
        shadow="md"
        withinPortal
        width={236}
      >
        <Popover.Target>
          <Tooltip label={UI_TEXT.treeSettings} position="left" openDelay={350}>
            <ActionIcon
              variant="default"
              size="md"
              radius="xl"
              className={classes.floatingSettingsBtn}
              aria-label={UI_TEXT.treeSettings}
              data-testid="tree-settings"
              onClick={() => setOpened((prev) => !prev)}
            >
              <IconDotsVertical size={16} stroke={1.8} />
            </ActionIcon>
          </Tooltip>
        </Popover.Target>
        <Popover.Dropdown>
          <Stack gap="xs">
            <Text size="xs" fw={600} c="dimmed" tt="uppercase">
              {UI_TEXT.treeSettingsActionsGroup}
            </Text>
            <Stack gap={2}>
              <UnstyledButton
                type="button"
                className={classes.settingsActionBtn}
                disabled={selectedId === null || !hasPages}
                data-testid="tree-locate-active"
                onClick={() => {
                  onLocateActive()
                  setOpened(false)
                }}
              >
                <IconFocusCentered size={15} stroke={1.7} />
                <span>{UI_TEXT.treeLocateActive}</span>
              </UnstyledButton>
              <UnstyledButton
                type="button"
                className={classes.settingsActionBtn}
                disabled={!hasPages}
                data-testid="tree-expand-all"
                onClick={() => {
                  onExpandAll()
                  setOpened(false)
                }}
              >
                <IconFoldUp size={15} stroke={1.7} />
                <span>{UI_TEXT.treeExpandAll}</span>
              </UnstyledButton>
              <UnstyledButton
                type="button"
                className={classes.settingsActionBtn}
                disabled={!hasPages}
                data-testid="tree-collapse-all"
                onClick={() => {
                  onCollapseAll()
                  setOpened(false)
                }}
              >
                <IconFoldDown size={15} stroke={1.7} />
                <span>{UI_TEXT.treeCollapseAll}</span>
              </UnstyledButton>
            </Stack>

            <Divider />

            <Text size="xs" fw={600} c="dimmed" tt="uppercase">
              {UI_TEXT.treeSettingsBehaviorGroup}
            </Text>
            <Switch
              size="xs"
              label={UI_TEXT.treeFollowActive}
              data-testid="tree-follow-active"
              checked={followActive}
              onChange={(event) => onFollowActiveChange?.(event.currentTarget.checked)}
            />
            <Switch
              size="xs"
              label={UI_TEXT.treeShowBacklinkCounts}
              data-testid="tree-backlink-counts-toggle"
              checked={showBacklinkCounts}
              onChange={(event) => onShowBacklinkCountsChange?.(event.currentTarget.checked)}
            />
            <Switch
              size="xs"
              label={UI_TEXT.treeShowGuideLines}
              data-testid="tree-guides-toggle"
              checked={showTreeGuides}
              onChange={(event) => onShowTreeGuidesChange?.(event.currentTarget.checked)}
            />

            <Divider />

            <Text size="xs" fw={600} c="dimmed" tt="uppercase">
              {UI_TEXT.treeSettingsViewGroup}
            </Text>
            <Select
              size="xs"
              label={UI_TEXT.treeSortLabel}
              data-testid="tree-sort-select"
              value={treeSort}
              onChange={(value) => {
                if (value !== null) onTreeSortChange?.(value as TreeSort)
              }}
              data={TREE_SORT_OPTIONS}
            />
            {treeSort !== 'manual' ? (
              <Text size="xs" c="dimmed">
                {UI_TEXT.treeSortManualHint}
              </Text>
            ) : null}
            <Text size="xs" fw={500}>
              {UI_TEXT.treeDensityLabel}
            </Text>
            <SegmentedControl
              size="xs"
              fullWidth
              aria-label={UI_TEXT.treeDensityLabel}
              data-testid="tree-density-control"
              value={treeDensity}
              onChange={(value) => {
                if (value === 'relaxed' || value === 'dense') {
                  onTreeDensityChange?.(value)
                }
              }}
              data={TREE_DENSITY_OPTIONS}
            />
            <Text size="xs" fw={500}>
              {UI_TEXT.treeFilterModeLabel}
            </Text>
            <SegmentedControl
              size="xs"
              fullWidth
              aria-label={UI_TEXT.treeFilterModeLabel}
              data-testid="tree-filter-mode-control"
              value={treeFilterMode}
              onChange={(value) => {
                if (value === 'hide' || value === 'dim') {
                  onTreeFilterModeChange?.(value)
                }
              }}
              data={TREE_FILTER_MODE_OPTIONS}
            />
          </Stack>
        </Popover.Dropdown>
      </Popover>
    </div>
  )
}
