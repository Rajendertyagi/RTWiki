import {
  Alert,
  Box,
  Button,
  Divider,
  Group,
  ScrollArea,
  SegmentedControl,
  Stack,
  Switch,
  Text,
  TextInput,
  Title,
  UnstyledButton,
  useComputedColorScheme,
  useMantineColorScheme
} from '@mantine/core'
import { TimeInput } from '@mantine/dates'
import '@mantine/dates/styles.layer.css'
import { MAX_USER_PORT, MIN_USER_PORT } from '@rtwiki/shared/constants'
import {
  IconAlertCircle,
  IconAppWindow,
  IconCalendarEvent,
  IconDeviceFloppy,
  IconFileAnalytics,
  IconLayoutSidebar,
  IconPalette,
  IconRobot,
  IconSearch,
  IconTextCaption,
  IconX
} from '@tabler/icons-react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect, useMemo, useRef, useState } from 'react'
import { ThemePreviewSwatch } from '../../components/theme-preview-swatch.js'
import { AI_TOOLS_GROUP_LABELS, LAYOUT, UI_TEXT } from '../../config/index.js'
import {
  debugLog,
  isDebugLoggingEnabled,
  setDebugLoggingEnabled
} from '../../diagnostics/debug-log.js'
import { useMediaQueryBelow } from '../../hooks/use-media-query.js'
import {
  type BrowserPermission,
  browserNotificationPermission,
  requestBrowserNotificationPermission
} from '../../services/browser-notify.js'
import {
  type AutostartState,
  getAutostartState,
  isNativeMode,
  setAutostartEnabled
} from '../../services/native-bridge.js'
import { useAppQueryClient } from '../../services/query-client.js'
import { settingsQueries, settingsQueryKeys } from '../../services/query-options.js'
import { scheduleNotifier } from '../../services/schedule-notifier.js'
import {
  AI_TOOL_GROUPS,
  type AiToolsSettings,
  type AppearanceSettings,
  restartServerOnPort,
  updateAiToolsSettings,
  updateAppearance,
  updateCloseBehavior,
  updateRememberCloseChoice,
  updateServerPort
} from '../../services/server-settings-api.js'
import { getTheme } from '../../theme/registry.js'
import { requestThemeChange } from '../../theme/theme-provider.js'
import { setWordWrap, useEditorPreferences } from '../workspace/editor-preferences.js'
import type { LayoutPreferences } from '../workspace/layout-preferences.js'
import {
  loadSchedulerPreferences,
  type SchedulerPreferences,
  saveSchedulerPreferences
} from '../workspace/scheduler-preferences.js'
import { BackupPanel } from './backup-panel.js'
import { DebugLogViewer } from './debug-log-viewer.js'
import { DesktopSettingsSection } from './desktop-settings-section.js'
import classes from './settings.module.css'

type Section =
  | 'appearance'
  | 'layout'
  | 'editor'
  | 'debugLogs'
  | 'scheduler'
  | 'desktop'
  | 'backup'
  | 'aiTools'

/**
 * The two independently-failing server-side reads, and one failed load of each.
 *
 * `getServerSettings` and `getDesktopSettings` are separate endpoints over
 * separate files (`data/server.json`, `data/desktop.json`), so one failing says
 * nothing about the other. They are tracked apart for that reason: a shared
 * error flag would let a desktop-read failure blank the port the server read
 * already returned, which is the failure mode this replaced.
 */
type SettingsSource = 'server' | 'desktop'

interface SettingsLoadFailure {
  source: SettingsSource
  /** What is on screen instead of the real value, stated in user terms. */
  message: string
  /** The raw read error, for diagnosis. Never the only thing shown. */
  detail: string | null
}

interface SettingsWorkspaceProps {
  layoutPrefs: LayoutPreferences
  onLayoutReset: () => void
  onClose: () => void
}

/**
 * The section list, each with an icon.
 *
 * Icons because this list is a *list*, and every other list in the app (the
 * page tree, the tab strip, the utility rail) leads with a small type icon.
 * Trilium's settings navigation does the same and, more usefully, styles itself
 * from the left-pane item tokens so it is visually indistinguishable from the
 * note tree. One idiom for "a list you can pick from" is the point; a second
 * look for the same action is what makes an app feel assembled rather than
 * designed.
 */
const SECTIONS: { id: Section; label: string; icon: React.ComponentType<{ size?: number }> }[] = [
  { id: 'appearance', label: UI_TEXT.settingsAppearance, icon: IconPalette },
  { id: 'layout', label: UI_TEXT.settingsLayout, icon: IconLayoutSidebar },
  { id: 'editor', label: UI_TEXT.settingsEditor, icon: IconTextCaption },
  { id: 'scheduler', label: UI_TEXT.settingsScheduler, icon: IconCalendarEvent },
  { id: 'desktop', label: UI_TEXT.settingsDesktop, icon: IconAppWindow },
  { id: 'backup', label: UI_TEXT.settingsBackup, icon: IconDeviceFloppy },
  { id: 'aiTools', label: UI_TEXT.settingsAiTools, icon: IconRobot },
  { id: 'debugLogs', label: UI_TEXT.settingsDebugLogs, icon: IconFileAnalytics }
]

/**
 * Below this viewport width the nav plus a minimum-width content pane cannot
 * fit beside the shell's rail and tree, so the nav stacks above the content and
 * the content takes the full width. Derived from the same named layout values
 * the shell and the stylesheet use, so it cannot drift from the panes it
 * protects.
 */
const SETTINGS_STACK_MAX_WIDTH_PX =
  LAYOUT.railWidth + LAYOUT.treePaneWidth + LAYOUT.settingsNavWidth + LAYOUT.workspaceMinWidth - 1

function browserPermissionText(permission: BrowserPermission): string {
  switch (permission) {
    case 'granted':
      return UI_TEXT.schedulerBrowserAllowed
    case 'denied':
      return UI_TEXT.schedulerBrowserBlocked
    case 'unsupported':
      return UI_TEXT.schedulerBrowserUnsupported
    default:
      return UI_TEXT.schedulerBrowserDefault
  }
}

export function SettingsWorkspace({
  layoutPrefs,
  onLayoutReset,
  onClose
}: SettingsWorkspaceProps): JSX.Element {
  const [section, setSection] = useState<Section>('appearance')
  const stacked = useMediaQueryBelow(SETTINGS_STACK_MAX_WIDTH_PX)
  // Filters the section list. Trilium ships a settings search for the same
  // reason: a settings pane is a long list of short rows, and finding one by
  // scrolling is worse than typing three letters.
  const [query, setQuery] = useState('')
  const visibleSections = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (q.length === 0) return SECTIONS
    return SECTIONS.filter((s) => s.label.toLowerCase().includes(q))
  }, [query])
  // `colorScheme` is the user's *choice* and may be 'auto'; `computedColorScheme`
  // is what is actually rendering. The control edits the choice, so "System"
  // can be selected and shown as chosen rather than being flattened into whichever
  // side of it the OS currently happens to be on.
  const { colorScheme, setColorScheme } = useMantineColorScheme()
  const computedColorScheme = useComputedColorScheme('light')
  const themeCardRefs = useRef<Array<HTMLButtonElement | null>>([])
  const editorPrefs = useEditorPreferences()
  const [debugEnabled, setDebugEnabled] = useState<boolean>(() => isDebugLoggingEnabled())
  const [schedPrefs, setSchedPrefs] = useState<SchedulerPreferences>(() =>
    loadSchedulerPreferences()
  )
  const [browserPerm, setBrowserPerm] = useState<BrowserPermission>(() =>
    browserNotificationPermission()
  )
  const [nativeMode] = useState<boolean>(() => isNativeMode())
  const [autostart, setAutostart] = useState<AutostartState>({ available: false, enabled: false })
  const [autostartError, setAutostartError] = useState<string | null>(null)
  const queryClient = useAppQueryClient()
  const [portField, setPortField] = useState<string>('')
  const [portMessage, setPortMessage] = useState<string | null>(null)
  const [restarting, setRestarting] = useState<boolean>(false)
  const [closeMessage, setCloseMessage] = useState<string | null>(null)

  const serverQuery = useQuery(settingsQueries.server(), queryClient)
  const desktopQuery = useQuery(settingsQueries.desktop(), queryClient)
  const appearanceQuery = useQuery(settingsQueries.appearance(), queryClient)
  const aiToolsQuery = useQuery(settingsQueries.aiTools(), queryClient)

  const serverSettings = serverQuery.data ?? null
  const desktopSettings = desktopQuery.data ?? null
  const appearance = appearanceQuery.data ?? null
  const aiToolsSettings = aiToolsQuery.data ?? null

  useEffect(() => {
    if (serverSettings !== null) {
      setPortField(String(serverSettings.configuredPort))
    }
  }, [serverSettings])

  useEffect(() => {
    if (serverQuery.isError && serverQuery.errorUpdatedAt > 0) {
      debugLog('error', 'error_api_failure', { code: 'get_server_settings' })
    }
  }, [serverQuery.isError, serverQuery.errorUpdatedAt])

  useEffect(() => {
    if (desktopQuery.isError && desktopQuery.errorUpdatedAt > 0) {
      debugLog('error', 'error_api_failure', { code: 'get_desktop_settings' })
    }
  }, [desktopQuery.isError, desktopQuery.errorUpdatedAt])

  useEffect(() => {
    if (appearanceQuery.isError && appearanceQuery.errorUpdatedAt > 0) {
      debugLog('error', 'error_api_failure', { code: 'get_appearance_settings' })
    }
  }, [appearanceQuery.isError, appearanceQuery.errorUpdatedAt])

  useEffect(() => {
    if (aiToolsQuery.isError && aiToolsQuery.errorUpdatedAt > 0) {
      debugLog('error', 'error_api_failure', { code: 'get_ai_tools_settings' })
    }
  }, [aiToolsQuery.isError, aiToolsQuery.errorUpdatedAt])

  useEffect(() => {
    if (!nativeMode) return
    let cancelled = false
    void getAutostartState().then((state) => {
      if (cancelled) return
      setAutostart(state)
      if (!state.available && state.reason === 'failed' && state.message) {
        setAutostartError(state.message)
      } else if (state.available) {
        setAutostartError(null)
      }
    })
    return () => {
      cancelled = true
    }
  }, [nativeMode])

  const portMutation = useMutation(
    {
      mutationFn: (port: number) => updateServerPort(port),
      onSuccess: (saved) => {
        queryClient.setQueryData(settingsQueryKeys.server(), saved)
        setPortMessage(
          saved.restartRequired ? UI_TEXT.desktopPortRestartNeeded : UI_TEXT.desktopPortSaved
        )
      },
      onError: (err: unknown) => {
        setPortMessage(err instanceof Error ? err.message : UI_TEXT.desktopPortInvalid)
      }
    },
    queryClient
  )

  const closeBehaviorMutation = useMutation(
    {
      mutationFn: (value: 'ask' | 'minimize' | 'quit') => updateCloseBehavior(value),
      onSuccess: (saved) => {
        queryClient.setQueryData(settingsQueryKeys.desktop(), saved)
        setCloseMessage(null)
      },
      onError: (err: unknown) => {
        debugLog('error', 'error_api_failure', { code: 'update_close_behavior' })
        setCloseMessage(err instanceof Error ? err.message : UI_TEXT.desktopCloseSaveFailed)
      }
    },
    queryClient
  )

  const rememberCloseMutation = useMutation(
    {
      mutationFn: (checked: boolean) => updateRememberCloseChoice(checked),
      onSuccess: (saved) => {
        queryClient.setQueryData(settingsQueryKeys.desktop(), saved)
        setCloseMessage(null)
      },
      onError: (err: unknown) => {
        debugLog('error', 'error_api_failure', { code: 'update_remember_close_choice' })
        setCloseMessage(err instanceof Error ? err.message : UI_TEXT.desktopRememberCloseSaveFailed)
      }
    },
    queryClient
  )

  const aiToolsMutation = useMutation(
    {
      mutationFn: (next: AiToolsSettings) => updateAiToolsSettings(next),
      onSuccess: (saved) => {
        queryClient.setQueryData(settingsQueryKeys.aiTools(), saved)
      },
      onError: () => {
        debugLog('error', 'error_api_failure', { code: 'update_ai_tools_settings' })
      }
    },
    queryClient
  )

  const appearanceMutation = useMutation(
    {
      mutationFn: (themeId: string) => updateAppearance({ themeId }),
      onSuccess: (_res, themeId) => {
        queryClient.setQueryData<AppearanceSettings>(settingsQueryKeys.appearance(), (current) =>
          current ? { ...current, themeId } : current
        )
        requestThemeChange(themeId)
      }
    },
    queryClient
  )

  const appearanceError = appearanceMutation.isError
    ? appearanceMutation.error instanceof Error
      ? appearanceMutation.error.message
      : UI_TEXT.appearanceSaveError
    : appearanceQuery.isError
      ? appearanceQuery.error instanceof Error
        ? appearanceQuery.error.message
        : null
      : null

  const aiToolsError = aiToolsMutation.isError
    ? aiToolsMutation.error instanceof Error
      ? aiToolsMutation.error.message
      : UI_TEXT.aiToolsSaveError
    : aiToolsQuery.isError
      ? aiToolsQuery.error instanceof Error
        ? aiToolsQuery.error.message
        : null
      : null

  /**
   * A failed read is not a dismissed notice, so the way out is to try again
   * rather than to close it — the same affordance the connection error uses.
   */
  const retrySettingsLoad = (): void => {
    appearanceMutation.reset()
    aiToolsMutation.reset()
    void queryClient
      .cancelQueries({ queryKey: settingsQueryKeys.all, fetchStatus: 'fetching' }, { silent: true })
      .then(() =>
        Promise.all([
          serverQuery.refetch({ cancelRefetch: true }),
          desktopQuery.refetch({ cancelRefetch: true }),
          appearanceQuery.refetch({ cancelRefetch: true }),
          aiToolsQuery.refetch({ cancelRefetch: true })
        ])
      )
  }

  const loadFailures: SettingsLoadFailure[] = useMemo(() => {
    const failures: SettingsLoadFailure[] = []
    if (
      serverQuery.isError ||
      (serverQuery.isFetching && serverQuery.errorUpdatedAt > serverQuery.dataUpdatedAt)
    ) {
      failures.push({
        source: 'server',
        message: UI_TEXT.settingsLoadFailedServer,
        detail: serverQuery.error instanceof Error ? serverQuery.error.message : null
      })
    }
    if (
      desktopQuery.isError ||
      (desktopQuery.isFetching && desktopQuery.errorUpdatedAt > desktopQuery.dataUpdatedAt)
    ) {
      failures.push({
        source: 'desktop',
        message: UI_TEXT.settingsLoadFailedDesktop,
        detail: desktopQuery.error instanceof Error ? desktopQuery.error.message : null
      })
    }
    return failures
  }, [
    serverQuery.isError,
    serverQuery.isFetching,
    serverQuery.errorUpdatedAt,
    serverQuery.dataUpdatedAt,
    serverQuery.error,
    desktopQuery.isError,
    desktopQuery.isFetching,
    desktopQuery.errorUpdatedAt,
    desktopQuery.dataUpdatedAt,
    desktopQuery.error
  ])

  const handleDebugToggle = (checked: boolean): void => {
    setDebugLoggingEnabled(checked)
    setDebugEnabled(checked)
  }

  const updateScheduler = (patch: Partial<SchedulerPreferences>): void => {
    const next = { ...schedPrefs, ...patch }
    setSchedPrefs(next)
    saveSchedulerPreferences(next)
    scheduleNotifier.applyPreferences(next)
  }

  const handleBrowserToggle = async (checked: boolean): Promise<void> => {
    if (!checked) {
      updateScheduler({ browserEnabled: false })
      return
    }
    const result = await requestBrowserNotificationPermission()
    setBrowserPerm(result)
    updateScheduler({ browserEnabled: result === 'granted' })
  }

  const handleAutostartToggle = (checked: boolean): void => {
    void setAutostartEnabled(checked).then((result) => {
      if (!result.ok) {
        setAutostartError(result.message)
        return
      }
      setAutostartError(null)
      setAutostart((prev) => ({ ...prev, enabled: result.enabled }))
    })
  }

  const handlePortSave = (): void => {
    const parsed = Number(portField.trim())
    if (!Number.isInteger(parsed) || parsed < MIN_USER_PORT || parsed > MAX_USER_PORT) {
      setPortMessage(UI_TEXT.desktopPortInvalid)
      return
    }
    portMutation.mutate(parsed)
  }

  const handleRestart = (): void => {
    if (!serverSettings || restarting) return
    const targetPort = serverSettings.port
    setRestarting(true)
    setPortMessage(null)
    void restartServerOnPort(targetPort).catch((err: unknown) => {
      setRestarting(false)
      setPortMessage(err instanceof Error ? err.message : UI_TEXT.desktopRestartFailed)
    })
  }

  const handleCloseBehavior = (value: string): void => {
    if (value !== 'ask' && value !== 'minimize' && value !== 'quit') return
    setCloseMessage(null)
    closeBehaviorMutation.mutate(value)
  }

  const handleRememberCloseChoice = (checked: boolean): void => {
    setCloseMessage(null)
    rememberCloseMutation.mutate(checked)
  }

  const persistAiToolsSettings = (next: AiToolsSettings): void => {
    queryClient.setQueryData(settingsQueryKeys.aiTools(), next)
    aiToolsMutation.mutate(next)
  }

  const selectTheme = async (value: string): Promise<void> => {
    if (!value || value === appearance?.themeId) return
    try {
      await appearanceMutation.mutateAsync(value)
    } catch {
      // Error surfaced via appearanceMutation.error
    }
  }

  const onThemeCardKeyDown = (
    event: React.KeyboardEvent<HTMLButtonElement>,
    index: number
  ): void => {
    const themes = appearance?.themes ?? []
    if (themes.length === 0) return
    let nextIndex: number | null = null
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      nextIndex = (index + 1) % themes.length
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      nextIndex = (index - 1 + themes.length) % themes.length
    } else if (event.key === 'Home') {
      nextIndex = 0
    } else if (event.key === 'End') {
      nextIndex = themes.length - 1
    } else {
      // Space/Enter activate the focused button natively (click -> selectTheme).
      return
    }
    event.preventDefault()
    const nextTheme = themes[nextIndex]
    if (!nextTheme) return
    themeCardRefs.current[nextIndex]?.focus()
    void selectTheme(nextTheme.id)
  }

  return (
    <div
      className={stacked ? `${classes.workspace} ${classes.workspaceStacked}` : classes.workspace}
      data-testid="settings-workspace"
    >
      <nav className={classes.nav} aria-label={UI_TEXT.settingsLabel}>
        <TextInput
          size="xs"
          className={classes.navSearch}
          placeholder={UI_TEXT.settingsSearchPlaceholder}
          aria-label={UI_TEXT.settingsSearchPlaceholder}
          leftSection={<IconSearch size={13} />}
          value={query}
          onChange={(event) => setQuery(event.currentTarget.value)}
        />
        <ScrollArea
          className={classes.navScroll}
          type={stacked ? 'never' : 'always'}
          scrollbars="y"
        >
          <div className={classes.navList}>
            {visibleSections.map((item) => {
              const active = section === item.id
              return (
                <UnstyledButton
                  key={item.id}
                  type="button"
                  className={
                    active ? `${classes.navItem} ${classes.navItemActive}` : classes.navItem
                  }
                  aria-current={active ? 'page' : undefined}
                  onClick={() => setSection(item.id)}
                >
                  <item.icon size={15} />
                  <span className={classes.navItemLabel}>{item.label}</span>
                </UnstyledButton>
              )
            })}
            {visibleSections.length === 0 && (
              <Text size="xs" c="dimmed" className={classes.navEmpty}>
                {UI_TEXT.settingsNoMatches}
              </Text>
            )}
          </div>
        </ScrollArea>
      </nav>

      <div className={classes.content}>
        <Group justify="flex-end" className={classes.header}>
          <Button
            variant="subtle"
            size="compact-sm"
            leftSection={<IconX size={14} />}
            onClick={onClose}
            aria-label={UI_TEXT.settingsCloseLabel}
          >
            {UI_TEXT.settingsCloseLabel}
          </Button>
        </Group>

        {/*
          Above the scroll area, not inside a section: the reads behind the
          notice happen once on mount, and a failure is worth seeing from any
          section rather than only after finding the Desktop tab. The error
          states are cleared by a successful read, so Retry doubles as the
          "still broken" signal — a failed retry re-raises the same notice.
        */}
        {loadFailures.length > 0 ? (
          <Alert
            color="red"
            variant="light"
            icon={<IconAlertCircle size={16} />}
            title={UI_TEXT.settingsLoadFailedTitle}
            m="sm"
            data-testid="settings-load-error"
          >
            <Stack gap={4}>
              {loadFailures.map((failure) => (
                <Text
                  key={failure.source}
                  size="xs"
                  data-testid={`settings-load-error-${failure.source}`}
                >
                  {failure.message}
                  {failure.detail === null ? null : ` (${failure.detail})`}
                </Text>
              ))}
              <Button
                size="compact-xs"
                variant="light"
                color="red"
                onClick={retrySettingsLoad}
                data-testid="settings-load-retry"
              >
                {UI_TEXT.retry}
              </Button>
            </Stack>
          </Alert>
        ) : null}

        <ScrollArea className={classes.scroll} type="never">
          {section === 'appearance' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsAppearance}</Title>
              <Text size="sm" c="dimmed">
                {UI_TEXT.appearanceThemeHint}
              </Text>
              <Text size="sm" w={500}>
                {UI_TEXT.appearanceThemeNameLabel}
              </Text>
              <div
                role="radiogroup"
                aria-label={UI_TEXT.appearanceThemeGroupLabel}
                className={classes.themeCards}
                data-testid="appearance-theme-group"
              >
                {(appearance?.themes ?? []).map((theme, index) => {
                  const checked = appearance?.themeId === theme.id
                  const checkedIndex = (appearance?.themes ?? []).findIndex(
                    (candidate) => candidate.id === appearance?.themeId
                  )
                  const tabIndex = checked || (checkedIndex === -1 && index === 0) ? 0 : -1
                  return (
                    <UnstyledButton
                      key={theme.id}
                      ref={(element) => {
                        themeCardRefs.current[index] = element
                      }}
                      type="button"
                      role="radio"
                      aria-checked={checked}
                      tabIndex={tabIndex}
                      disabled={appearance === null}
                      className={
                        checked
                          ? `${classes.themeCard} ${classes.themeCardChecked}`
                          : classes.themeCard
                      }
                      data-testid={`appearance-theme-${theme.id}`}
                      onClick={() => void selectTheme(theme.id)}
                      onKeyDown={(event) => onThemeCardKeyDown(event, index)}
                    >
                      <ThemePreviewSwatch
                        definition={getTheme(theme.id).definition}
                        scheme={computedColorScheme}
                        label={theme.name}
                      />
                    </UnstyledButton>
                  )
                })}
              </div>
              {appearanceError ? (
                <Text size="sm" c="red">
                  {appearanceError}
                </Text>
              ) : null}
              <Group gap="xs">
                <Text size="sm" w={500}>
                  {UI_TEXT.appearanceThemeLabel}
                </Text>
                <SegmentedControl
                  value={colorScheme ?? 'auto'}
                  data-testid="appearance-control"
                  onChange={(value) => setColorScheme(value as 'auto' | 'light' | 'dark')}
                  data={[
                    { value: 'auto', label: UI_TEXT.appearanceThemeAuto },
                    { value: 'light', label: UI_TEXT.appearanceThemeLight },
                    { value: 'dark', label: UI_TEXT.appearanceThemeDark }
                  ]}
                />
              </Group>
            </Stack>
          ) : null}

          {section === 'layout' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsLayout}</Title>
              <Box className={classes.kv}>
                <Text size="sm">{UI_TEXT.layoutTreeWidthLabel}</Text>
                <Text size="sm" c="dimmed">
                  {layoutPrefs.treeWidth}px
                </Text>
              </Box>
              <Box className={classes.kv}>
                <Text size="sm">{UI_TEXT.layoutTreeCollapsedLabel}</Text>
                <Text size="sm" c="dimmed">
                  {layoutPrefs.treeCollapsed ? UI_TEXT.yesLabel : UI_TEXT.noLabel}
                </Text>
              </Box>
              <Box className={classes.kv}>
                <Text size="sm">{UI_TEXT.layoutInspectorWidthLabel}</Text>
                <Text size="sm" c="dimmed">
                  {layoutPrefs.rightSidebarWidth}px
                </Text>
              </Box>
              <Button variant="light" onClick={onLayoutReset} data-testid="settings-reset-layout">
                {UI_TEXT.layoutResetLabel}
              </Button>
              <Text size="xs" c="dimmed">
                {UI_TEXT.layoutResetHint}
              </Text>
            </Stack>
          ) : null}

          {section === 'editor' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsEditor}</Title>
              <Group justify="space-between" wrap="nowrap">
                <div>
                  <Text size="sm" w={500}>
                    {UI_TEXT.ideWordWrapLabel}
                  </Text>
                  <Text size="xs" c="dimmed">
                    {UI_TEXT.editorWordWrapHint}
                  </Text>
                </div>
                <Switch
                  checked={editorPrefs.wordWrap}
                  onChange={(event) => setWordWrap(event.currentTarget.checked)}
                  aria-label={UI_TEXT.ideWordWrapLabel}
                  data-testid="settings-word-wrap"
                />
              </Group>
            </Stack>
          ) : null}

          {section === 'scheduler' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsScheduler}</Title>

              <Group justify="space-between" wrap="nowrap">
                <div>
                  <Text size="sm" w={500}>
                    {UI_TEXT.schedulerInApp}
                  </Text>
                  <Text size="xs" c="dimmed">
                    {UI_TEXT.schedulerInAppHint}
                  </Text>
                </div>
                <Switch
                  checked={schedPrefs.inAppEnabled}
                  onChange={(event) =>
                    updateScheduler({ inAppEnabled: event.currentTarget.checked })
                  }
                  aria-label={UI_TEXT.schedulerInApp}
                  data-testid="scheduler-inapp"
                />
              </Group>

              <Group justify="space-between" wrap="nowrap">
                <div>
                  <Text size="sm" w={500}>
                    {UI_TEXT.schedulerBrowser}
                  </Text>
                  <Text size="xs" c="dimmed">
                    {UI_TEXT.schedulerBrowserHint}
                  </Text>
                  <Text size="xs" c="dimmed">
                    {browserPermissionText(browserPerm)}
                  </Text>
                </div>
                <Switch
                  checked={schedPrefs.browserEnabled}
                  onChange={(event) => void handleBrowserToggle(event.currentTarget.checked)}
                  aria-label={UI_TEXT.schedulerBrowser}
                  data-testid="scheduler-browser"
                />
              </Group>

              <Title order={6}>{UI_TEXT.schedulerQuietHours}</Title>
              <Group gap="sm">
                <TimeInput
                  label={UI_TEXT.schedulerQuietStart}
                  value={schedPrefs.quietStart ?? ''}
                  onChange={(event) =>
                    updateScheduler({ quietStart: event.currentTarget.value || null })
                  }
                  data-testid="scheduler-quiet-start"
                />
                <TimeInput
                  label={UI_TEXT.schedulerQuietEnd}
                  value={schedPrefs.quietEnd ?? ''}
                  onChange={(event) =>
                    updateScheduler({ quietEnd: event.currentTarget.value || null })
                  }
                  data-testid="scheduler-quiet-end"
                />
              </Group>

              <Button
                variant="light"
                onClick={() => scheduleNotifier.fireTest()}
                data-testid="scheduler-test"
              >
                {UI_TEXT.schedulerTest}
              </Button>
            </Stack>
          ) : null}

          {section === 'backup' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsBackup}</Title>
              {/* Mounted only while the section is open, exactly as
                  DebugLogViewer is below: the panel fetches on mount, so keeping
                  it always mounted would poll /api/backup on every settings
                  visit. */}
              <BackupPanel />
            </Stack>
          ) : null}

          {section === 'aiTools' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsAiTools}</Title>
              <Text size="sm" c="dimmed">
                {UI_TEXT.aiToolsHint}
              </Text>
              <Group justify="space-between" wrap="nowrap">
                <div>
                  <Text size="sm" w={500}>
                    {UI_TEXT.aiToolsEnabledLabel}
                  </Text>
                  <Text size="xs" c="dimmed">
                    {UI_TEXT.aiToolsEnabledHint}
                  </Text>
                </div>
                <Switch
                  checked={aiToolsSettings?.enabled ?? false}
                  disabled={aiToolsSettings === null}
                  onChange={(event) => {
                    if (!aiToolsSettings) return
                    persistAiToolsSettings({
                      ...aiToolsSettings,
                      enabled: event.currentTarget.checked
                    })
                  }}
                  aria-label={UI_TEXT.aiToolsEnabledLabel}
                  data-testid="ai-tools-enabled"
                />
              </Group>
              <Divider />
              <Text size="sm" w={500}>
                {UI_TEXT.aiToolsGroupsLabel}
              </Text>
              <Stack gap={6}>
                {AI_TOOL_GROUPS.map((group) => (
                  <Switch
                    key={group}
                    checked={aiToolsSettings?.groups[group] ?? true}
                    disabled={aiToolsSettings === null || !aiToolsSettings.enabled}
                    onChange={(event) => {
                      if (!aiToolsSettings) return
                      persistAiToolsSettings({
                        ...aiToolsSettings,
                        groups: { ...aiToolsSettings.groups, [group]: event.currentTarget.checked }
                      })
                    }}
                    label={AI_TOOLS_GROUP_LABELS[group]}
                    data-testid={`ai-tools-group-${group}`}
                  />
                ))}
              </Stack>
              <Alert color="yellow" variant="light" data-testid="ai-tools-disclosure">
                <Text size="xs">{UI_TEXT.aiToolsDisclosure}</Text>
              </Alert>
              {aiToolsError ? (
                <Text size="sm" c="red">
                  {aiToolsError}
                </Text>
              ) : null}
            </Stack>
          ) : null}

          {section === 'desktop' ? (
            <DesktopSettingsSection
              className={classes.section}
              nativeMode={nativeMode}
              autostart={autostart}
              autostartError={autostartError}
              onAutostartToggle={handleAutostartToggle}
              portField={portField}
              onPortFieldChange={setPortField}
              onPortSave={handlePortSave}
              portMessage={portMessage}
              restarting={restarting}
              serverSettings={serverSettings}
              onRestart={handleRestart}
              desktopSettings={desktopSettings}
              onCloseBehaviorChange={handleCloseBehavior}
              onRememberCloseChoiceChange={handleRememberCloseChoice}
              closeMessage={closeMessage}
            />
          ) : null}

          {section === 'debugLogs' ? (
            <Stack gap="sm" className={classes.section}>
              <Title order={5}>{UI_TEXT.settingsDebugLogs}</Title>
              <Group justify="space-between" wrap="nowrap">
                <div>
                  <Text size="sm" w={500}>
                    {UI_TEXT.debugToggleLabel}
                  </Text>
                  <Text size="xs" c="dimmed">
                    {UI_TEXT.debugToggleDescription}
                  </Text>
                </div>
                <Switch
                  checked={debugEnabled}
                  onChange={(event) => handleDebugToggle(event.currentTarget.checked)}
                  aria-label={UI_TEXT.debugToggleLabel}
                  data-testid="debug-logging-switch"
                />
              </Group>
              <Text size="xs" c="dimmed" fw={600}>
                {UI_TEXT.debugLogsLiveLabel}
              </Text>
              <DebugLogViewer enabled={debugEnabled} />
            </Stack>
          ) : null}
        </ScrollArea>
      </div>
    </div>
  )
}
