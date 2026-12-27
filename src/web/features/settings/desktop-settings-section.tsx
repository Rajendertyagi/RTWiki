import {
  Button,
  Checkbox,
  Group,
  Radio,
  Stack,
  Switch,
  Text,
  TextInput,
  Title
} from '@mantine/core'
import { UI_TEXT } from '../../config/index.js'
import type { AutostartState } from '../../services/native-bridge.js'
import type { DesktopSettings, ServerPortSettings } from '../../services/server-settings-api.js'

export interface DesktopSettingsSectionProps {
  className?: string
  nativeMode: boolean
  autostart: AutostartState
  autostartError: string | null
  onAutostartToggle: (checked: boolean) => void
  portField: string
  onPortFieldChange: (value: string) => void
  onPortSave: () => void
  portMessage: string | null
  restarting: boolean
  serverSettings: ServerPortSettings | null
  onRestart: () => void
  desktopSettings: DesktopSettings | null
  onCloseBehaviorChange: (value: string) => void
  onRememberCloseChoiceChange: (checked: boolean) => void
  closeMessage: string | null
}

export function DesktopSettingsSection({
  className,
  nativeMode,
  autostart,
  autostartError,
  onAutostartToggle,
  portField,
  onPortFieldChange,
  onPortSave,
  portMessage,
  restarting,
  serverSettings,
  onRestart,
  desktopSettings,
  onCloseBehaviorChange,
  onRememberCloseChoiceChange,
  closeMessage
}: DesktopSettingsSectionProps) {
  return (
    <Stack gap="sm" className={className}>
      <Title order={5}>{UI_TEXT.settingsDesktop}</Title>
      <Text size="xs" c="dimmed">
        {nativeMode ? UI_TEXT.desktopModeLabel : UI_TEXT.desktopBrowserModeLabel}
      </Text>
      <Group justify="space-between" wrap="nowrap">
        <div>
          <Text size="sm" w={500}>
            {UI_TEXT.desktopAutostart}
          </Text>
          <Text size="xs" c="dimmed">
            {autostart.available
              ? UI_TEXT.desktopAutostartHint
              : UI_TEXT.desktopAutostartUnavailable}
          </Text>
          {autostartError !== null ? (
            <Text size="xs" c="red" data-testid="desktop-autostart-error">
              {autostartError}
            </Text>
          ) : null}
        </div>
        <Switch
          checked={autostart.enabled}
          disabled={!autostart.available}
          onChange={(event) => onAutostartToggle(event.currentTarget.checked)}
          aria-label={UI_TEXT.desktopAutostart}
          data-testid="desktop-autostart"
        />
      </Group>

      <Title order={6}>{UI_TEXT.desktopPort}</Title>
      <Group gap="xs" align="end">
        <TextInput
          label={UI_TEXT.desktopPort}
          value={portField}
          inputMode="numeric"
          disabled={restarting}
          onChange={(event) => onPortFieldChange(event.currentTarget.value)}
          data-testid="desktop-port"
        />
        <Button
          variant="light"
          onClick={onPortSave}
          disabled={restarting}
          data-testid="desktop-port-save"
        >
          {UI_TEXT.desktopPortSave}
        </Button>
      </Group>
      <Text size="xs" c="dimmed">
        {UI_TEXT.desktopPortHint}
      </Text>
      {portMessage ? (
        <Text size="xs" data-testid="desktop-port-message">
          {portMessage}
        </Text>
      ) : null}
      {restarting && serverSettings ? (
        <Text size="xs" data-testid="desktop-restarting">
          {UI_TEXT.desktopRestarting.replace('{port}', String(serverSettings.port))}
        </Text>
      ) : null}
      {serverSettings?.restartRequired && !restarting ? (
        nativeMode ? (
          <Button variant="light" onClick={onRestart} data-testid="desktop-restart">
            {UI_TEXT.desktopRestartNow}
          </Button>
        ) : (
          <Text size="xs" c="dimmed">
            {UI_TEXT.desktopRestartBrowserHint}
          </Text>
        )
      ) : null}

      <Title order={6}>{UI_TEXT.desktopCloseBehavior}</Title>
      <Radio.Group
        value={desktopSettings?.closeBehavior ?? 'ask'}
        onChange={onCloseBehaviorChange}
        aria-label={UI_TEXT.desktopCloseBehavior}
        data-testid="desktop-close-behavior"
      >
        <Stack gap={4}>
          <Radio value="ask" label={UI_TEXT.desktopCloseAsk} disabled={!nativeMode} />
          <Radio value="minimize" label={UI_TEXT.desktopCloseMinimize} disabled={!nativeMode} />
          <Radio value="quit" label={UI_TEXT.desktopCloseQuit} disabled={!nativeMode} />
        </Stack>
      </Radio.Group>
      <Text size="xs" c="dimmed">
        {nativeMode ? UI_TEXT.desktopCloseHint : UI_TEXT.desktopCloseUnavailable}
      </Text>
      <Checkbox
        checked={desktopSettings?.rememberCloseChoice ?? false}
        onChange={(event) => onRememberCloseChoiceChange(event.currentTarget.checked)}
        label={UI_TEXT.desktopRememberCloseChoice}
        description={UI_TEXT.desktopRememberCloseChoiceHint}
        disabled={!nativeMode}
      />
      {closeMessage ? (
        <Text size="xs" c="red" data-testid="desktop-close-message">
          {closeMessage}
        </Text>
      ) : null}
    </Stack>
  )
}
