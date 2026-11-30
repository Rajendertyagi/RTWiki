import { readdirSync } from 'node:fs'
import {
  AI_TOOL_GROUPS,
  CONTRAST_MAX,
  CONTRAST_MIN,
  DEFAULT_PORT,
  GLASS_OPACITY_MAX,
  GLASS_OPACITY_MIN
} from '@rtwiki/shared/constants'
import type { Context } from 'hono'
import { Hono } from 'hono'
import { describeRoute } from 'hono-openapi'
import type { Database } from '../database/index.js'
import { AI_SAFE_TAG } from '../openapi/index.js'
import {
  isCloseBehavior,
  isValidColorScheme,
  isValidThemeId,
  isValidUserPort,
  readAiToolsSettings,
  readAppearanceSettings,
  readDesktopSettings,
  readServerPort,
  writeAiToolsSettings,
  writeAppearanceSettings,
  writeDesktopSettings,
  writeServerPort
} from '../settings/index.js'
import { isSameOrigin } from '../utils/request-origin.js'

// Small bodies only: a port number and a close-behavior string never need
// more than a few bytes; anything larger is rejected before parsing.
const MAX_SETTINGS_BODY_BYTES = 4096

export interface SettingsRouteOptions {
  getDb: () => Database
  /** Data directory, used only for the IPC flag files (not settings). */
  dataDir: string
  /** Running port; compared against the saved port for restartRequired. */
  getCurrentPort: () => number
  /** Directory containing theme JSON files, for the appearance picker. */
  themesDir: string
}

/**
 * Server and desktop-shell settings (SQLite `settings` table).
 *
 * - GET  /server          → running port, configured port, default port
 * - PUT  /server          → validates + persists { port }; changing the port
 *                           takes effect on restart (restartRequired: true)
 * - POST /server/restart  → records a restart request for the desktop shell,
 *                           which respawns the sidecar after shutdown
 * - GET  /desktop         → desktop shell preferences { closeBehavior }
 * - PUT  /desktop         → validates + persists { closeBehavior }
 *
 * Mutations require same-origin (fetch-metadata check, mirroring the
 * shutdown routes); reads are harmless on loopback and stay open for the
 * CLI/automation path.
 */
export function createSettingsRoutes(opts: SettingsRouteOptions): Hono {
  const routes = new Hono()

  async function readBody(c: Context): Promise<unknown> {
    const contentLength = Number(c.req.header('content-length') ?? '0')
    if (Number.isFinite(contentLength) && contentLength > MAX_SETTINGS_BODY_BYTES) {
      return { tooLarge: true }
    }
    try {
      return await c.req.json()
    } catch {
      return { invalid: true }
    }
  }

  routes.get(
    '/server',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Read server settings',
      responses: { 200: { description: 'Server settings' } }
    }),
    (c) => {
      try {
        return c.json({
          port: opts.getCurrentPort(),
          configuredPort: readServerPort(opts.getDb),
          defaultPort: DEFAULT_PORT,
          restartRequired: false
        })
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err)
        return c.json({ error: message }, 500)
      }
    }
  )

  routes.put('/server', async (c) => {
    if (!isSameOrigin(c.req.raw)) return c.json({ error: 'Forbidden' }, 403)
    const body = (await readBody(c)) as
      | Record<string, unknown>
      | { tooLarge: boolean }
      | { invalid: boolean }
    if ('tooLarge' in body) return c.json({ error: 'Request body too large' }, 413)
    if ('invalid' in body || typeof body !== 'object' || body === null) {
      return c.json({ error: 'Invalid JSON' }, 400)
    }
    const port = (body as Record<string, unknown>).port
    if (!isValidUserPort(port)) {
      return c.json({ error: 'Port must be an integer between 1024 and 65535' }, 400)
    }
    try {
      const saved = writeServerPort(opts.getDb, port)
      return c.json({ port: saved.port, restartRequired: saved.port !== opts.getCurrentPort() })
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      return c.json({ error: message }, 500)
    }
  })

  routes.get(
    '/desktop',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Read desktop settings',
      responses: { 200: { description: 'Desktop settings' } }
    }),
    (c) => {
      try {
        return c.json(readDesktopSettings(opts.getDb))
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err)
        return c.json({ error: message }, 500)
      }
    }
  )

  routes.put('/desktop', async (c) => {
    if (!isSameOrigin(c.req.raw)) return c.json({ error: 'Forbidden' }, 403)
    const body = (await readBody(c)) as
      | Record<string, unknown>
      | { tooLarge: boolean }
      | { invalid: boolean }
    if ('tooLarge' in body) return c.json({ error: 'Request body too large' }, 413)
    if ('invalid' in body || typeof body !== 'object' || body === null) {
      return c.json({ error: 'Invalid JSON' }, 400)
    }
    const closeBehavior = (body as Record<string, unknown>).closeBehavior
    if (closeBehavior !== undefined && !isCloseBehavior(closeBehavior)) {
      return c.json({ error: 'closeBehavior must be one of: ask, minimize, quit' }, 400)
    }
    const rememberCloseChoice = (body as Record<string, unknown>).rememberCloseChoice
    if (rememberCloseChoice !== undefined && typeof rememberCloseChoice !== 'boolean') {
      return c.json({ error: 'rememberCloseChoice must be a boolean' }, 400)
    }
    try {
      // Merge with the stored values so a partial update (e.g. only the
      // remember checkbox) cannot silently reset the close behavior.
      const current = readDesktopSettings(opts.getDb)
      return c.json(
        writeDesktopSettings(opts.getDb, {
          closeBehavior: closeBehavior ?? current.closeBehavior,
          rememberCloseChoice: rememberCloseChoice ?? current.rememberCloseChoice
        })
      )
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      return c.json({ error: message }, 500)
    }
  })

  /** Available themes are the JSON files in the resolved themes directory. */
  function listThemes(): Array<{ id: string; name: string }> {
    try {
      return readdirSync(opts.themesDir)
        .filter((name) => name.endsWith('.json'))
        .map((name) => {
          const id = name.replace(/\.json$/, '')
          return {
            id,
            name: id.replace(/(^|-)(\w)/g, (_, dash: string, letter: string) =>
              dash ? ` ${letter.toUpperCase()}` : letter.toUpperCase()
            )
          }
        })
        .sort((a, b) => a.id.localeCompare(b.id))
    } catch {
      return []
    }
  }

  routes.get(
    '/appearance',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Read appearance settings and available themes',
      responses: { 200: { description: 'Appearance settings' } }
    }),
    (c) => {
      try {
        const themes = listThemes()
        return c.json({
          ...readAppearanceSettings(opts.getDb, new Set(themes.map((t) => t.id))),
          themes
        })
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err)
        return c.json({ error: message }, 500)
      }
    }
  )

  routes.put('/appearance', async (c) => {
    if (!isSameOrigin(c.req.raw)) return c.json({ error: 'Forbidden' }, 403)
    const body = (await readBody(c)) as
      | Record<string, unknown>
      | { tooLarge: boolean }
      | { invalid: boolean }
    if ('tooLarge' in body) return c.json({ error: 'Request body too large' }, 413)
    if ('invalid' in body || typeof body !== 'object' || body === null) {
      return c.json({ error: 'Invalid JSON' }, 400)
    }
    const input = body as Record<string, unknown>
    if (input.themeId !== undefined && !isValidThemeId(input.themeId)) {
      return c.json({ error: 'Invalid theme id' }, 400)
    }
    if (input.colorScheme !== undefined && !isValidColorScheme(input.colorScheme)) {
      return c.json({ error: 'colorScheme must be one of: auto, light, dark' }, 400)
    }
    if (input.themeId !== undefined && !listThemes().some((t) => t.id === input.themeId)) {
      return c.json({ error: 'Unknown theme' }, 400)
    }
    for (const [key, min, max] of [
      ['contrast', CONTRAST_MIN, CONTRAST_MAX],
      ['glassOpacity', GLASS_OPACITY_MIN, GLASS_OPACITY_MAX]
    ] as const) {
      const value = input[key]
      if (value !== undefined && (typeof value !== 'number' || value < min || value > max)) {
        return c.json({ error: `${key} must be between ${min} and ${max}` }, 400)
      }
    }
    try {
      const current = readAppearanceSettings(opts.getDb)
      return c.json(
        writeAppearanceSettings(opts.getDb, {
          themeId: (input.themeId as string | undefined) ?? current.themeId,
          colorScheme:
            (input.colorScheme as 'auto' | 'light' | 'dark' | undefined) ?? current.colorScheme,
          contrast: (input.contrast as number | undefined) ?? current.contrast,
          glassOpacity: (input.glassOpacity as number | undefined) ?? current.glassOpacity
        })
      )
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      return c.json({ error: message }, 500)
    }
  })

  routes.get(
    '/ai-tools',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Read AI tool exposure settings',
      responses: { 200: { description: 'AI tool exposure settings' } }
    }),
    (c) => {
      try {
        return c.json(readAiToolsSettings(opts.getDb))
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err)
        return c.json({ error: message }, 500)
      }
    }
  )

  routes.put('/ai-tools', async (c) => {
    if (!isSameOrigin(c.req.raw)) return c.json({ error: 'Forbidden' }, 403)
    const body = (await readBody(c)) as
      | Record<string, unknown>
      | { tooLarge: boolean }
      | { invalid: boolean }
    if ('tooLarge' in body) return c.json({ error: 'Request body too large' }, 413)
    if ('invalid' in body || typeof body !== 'object' || body === null) {
      return c.json({ error: 'Invalid JSON' }, 400)
    }
    const input = body as Record<string, unknown>
    const current = readAiToolsSettings(opts.getDb)
    const enabled = input.enabled ?? current.enabled
    if (typeof enabled !== 'boolean') {
      return c.json({ error: 'enabled must be a boolean' }, 400)
    }
    const rawGroups = input.groups
    if (rawGroups !== undefined && (typeof rawGroups !== 'object' || rawGroups === null)) {
      return c.json({ error: 'groups must be an object' }, 400)
    }
    const groups = { ...current.groups }
    if (rawGroups !== undefined) {
      for (const [key, value] of Object.entries(rawGroups as Record<string, unknown>)) {
        if (!(AI_TOOL_GROUPS as readonly string[]).includes(key)) {
          return c.json({ error: `Unknown AI tool group: ${key}` }, 400)
        }
        if (typeof value !== 'boolean') {
          return c.json({ error: `AI tool group ${key} must be a boolean` }, 400)
        }
        groups[key as (typeof AI_TOOL_GROUPS)[number]] = value
      }
    }
    try {
      return c.json(writeAiToolsSettings(opts.getDb, { enabled, groups }))
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      return c.json({ error: message }, 500)
    }
  })

  return routes
}
