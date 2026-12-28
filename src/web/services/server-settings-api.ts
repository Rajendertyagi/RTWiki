/**
 * Client for the server-managed settings API (/api/settings) plus the
 * desktop restart flow (ADR-011).
 *
 * The listening port and the shell close behavior live in the SQLite settings
 * table so the workspace stays portable. Changing the port takes effect on
 * restart: in the desktop app the shell restarts the server it owns directly
 * through the `restart_server` Tauri command; in a browser there is no shell,
 * so the user is told to close and reopen RTWiki.
 */

import {
  AI_TOOL_GROUPS,
  type AiToolGroup,
  CLOSE_BEHAVIORS,
  type CloseBehavior
} from '@rtwiki/shared/constants'
import { invoke } from '@tauri-apps/api/core'
import { z } from 'zod'
import { requestJson } from './http.js'
import { isNativeMode } from './native-bridge.js'

const SETTINGS_BASE = '/api/settings'

export interface ServerPortSettings {
  port: number
  configuredPort: number
  defaultPort: number
  restartRequired: boolean
}

export interface DesktopSettings {
  closeBehavior: CloseBehavior
  rememberCloseChoice: boolean
}

const DesktopSettingsSchema = z.object({
  closeBehavior: z.enum(CLOSE_BEHAVIORS),
  rememberCloseChoice: z.boolean()
})

export interface AppearanceSettings {
  themeId: string
  colorScheme: 'auto' | 'light' | 'dark'
  themes: Array<{ id: string; name: string }>
}

export async function getAppearanceSettings(signal?: AbortSignal): Promise<AppearanceSettings> {
  return requestJson<AppearanceSettings>(`${SETTINGS_BASE}/appearance`, {
    signal,
    fallbackError: 'Could not load appearance settings'
  })
}

export async function updateAppearance(input: {
  themeId?: string
  colorScheme?: 'auto' | 'light' | 'dark'
}): Promise<AppearanceSettings> {
  return requestJson<AppearanceSettings>(`${SETTINGS_BASE}/appearance`, {
    method: 'PUT',
    json: input,
    fallbackError: 'Could not save appearance settings'
  })
}

export async function updateColorScheme(
  colorScheme: 'auto' | 'light' | 'dark'
): Promise<AppearanceSettings> {
  return updateAppearance({ colorScheme })
}

export async function getServerSettings(signal?: AbortSignal): Promise<ServerPortSettings> {
  return requestJson<ServerPortSettings>(`${SETTINGS_BASE}/server`, {
    signal,
    fallbackError: 'Could not load server settings'
  })
}

export async function updateServerPort(port: number): Promise<ServerPortSettings> {
  return requestJson<ServerPortSettings>(`${SETTINGS_BASE}/server`, {
    method: 'PUT',
    json: { port },
    fallbackError: 'Could not save port'
  })
}

export async function getDesktopSettings(signal?: AbortSignal): Promise<DesktopSettings> {
  return requestJson<DesktopSettings>(`${SETTINGS_BASE}/desktop`, {
    signal,
    schema: DesktopSettingsSchema,
    fallbackError: 'Could not load desktop settings'
  })
}

export async function updateCloseBehavior(closeBehavior: CloseBehavior): Promise<DesktopSettings> {
  return requestJson<DesktopSettings>(`${SETTINGS_BASE}/desktop`, {
    method: 'PUT',
    json: { closeBehavior },
    schema: DesktopSettingsSchema,
    fallbackError: 'Could not save close behavior'
  })
}

export async function updateRememberCloseChoice(
  rememberCloseChoice: boolean
): Promise<DesktopSettings> {
  return requestJson<DesktopSettings>(`${SETTINGS_BASE}/desktop`, {
    method: 'PUT',
    json: { rememberCloseChoice },
    schema: DesktopSettingsSchema,
    fallbackError: 'Could not save the close-dialog preference'
  })
}

/**
 * Restarts the server onto a new port (desktop app only).
 *
 * The shell owns the backend, performs the bounded async loopback `/health`
 * probe before swapping listeners, and navigates the WebView on success.
 * Throws a human-readable message on failure (including the borrowed-server
 * case or a refused restart while the old port remains live).
 */
export async function restartServerOnPort(port: number): Promise<void> {
  if (!isNativeMode()) {
    // Browser mode has no shell to restart the server. The UI shows the
    // relaunch message instead; this is a defensive no-op.
    return
  }
  await invoke('restart_server', { port })
}

export interface AiToolsSettings {
  enabled: boolean
  groups: Record<AiToolGroup, boolean>
}

export async function getAiToolsSettings(signal?: AbortSignal): Promise<AiToolsSettings> {
  return requestJson<AiToolsSettings>(`${SETTINGS_BASE}/ai-tools`, {
    signal,
    fallbackError: 'Could not load AI tool settings'
  })
}

export async function updateAiToolsSettings(input: AiToolsSettings): Promise<AiToolsSettings> {
  return requestJson<AiToolsSettings>(`${SETTINGS_BASE}/ai-tools`, {
    method: 'PUT',
    json: input,
    fallbackError: 'Could not save AI tool settings'
  })
}

export { AI_TOOL_GROUPS, type AiToolGroup }
