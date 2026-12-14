import { describe, expect, it } from 'bun:test'
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Hono } from 'hono'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { createSettingsRoutes } from '../src/server/routes/settings.js'
import {
  isValidColorScheme,
  isValidThemeId,
  readAppearanceSettings,
  writeAppearanceSettings
} from '../src/server/settings/index.js'
import { buildThemeBootstrap } from '../src/server/theme/bootstrap.js'

const THEMES_DIR = join(import.meta.dir, '..', 'src', 'web', 'themes')

function tempDir(): string {
  return mkdtempSync(join(tmpdir(), 'rtwiki-stage-d-'))
}

describe('appearance settings validation', () => {
  it('accepts only safe theme ids', () => {
    expect(isValidThemeId('default')).toBe(true)
    expect(isValidThemeId('high-contrast')).toBe(true)
    expect(isValidThemeId('../evil')).toBe(false)
    expect(isValidThemeId('has space')).toBe(false)
    expect(isValidThemeId('UPPER')).toBe(false)
  })

  it('accepts only the three color schemes', () => {
    expect(isValidColorScheme('auto')).toBe(true)
    expect(isValidColorScheme('light')).toBe(true)
    expect(isValidColorScheme('dark')).toBe(true)
    expect(isValidColorScheme('system')).toBe(false)
  })
})

describe('appearance settings storage', () => {
  it('round-trips through the settings table', async () => {
    const dir = tempDir()
    try {
      const db = initDatabase(dir)
      await runMigrations(db)
      const getDb = () => db
      expect(readAppearanceSettings(getDb)).toEqual({
        themeId: 'default',
        colorScheme: 'auto'
      })
      writeAppearanceSettings(getDb, {
        themeId: 'high-contrast',
        colorScheme: 'dark'
      })
      expect(readAppearanceSettings(getDb)).toEqual({
        themeId: 'high-contrast',
        colorScheme: 'dark'
      })
    } finally {
      await closeDatabase()
      rmSync(dir, { recursive: true, force: true })
    }
  })

  it('retired contrast/glass keys are ignored on read', async () => {
    const dir = tempDir()
    try {
      const db = initDatabase(dir)
      await runMigrations(db)
      const getDb = () => db
      writeAppearanceSettings(getDb, {
        themeId: 'default',
        colorScheme: 'auto'
      })
      const read = readAppearanceSettings(getDb)
      expect(read).toEqual({ themeId: 'default', colorScheme: 'auto' })
      expect('contrast' in read).toBe(false)
      expect('glassOpacity' in read).toBe(false)
    } finally {
      await closeDatabase()
      rmSync(dir, { recursive: true, force: true })
    }
  })

  it('normalises a saved theme id whose file was removed', async () => {
    const dir = tempDir()
    try {
      const db = initDatabase(dir)
      await runMigrations(db)
      const getDb = () => db
      writeAppearanceSettings(getDb, {
        themeId: 'high-contrast',
        colorScheme: 'dark'
      })
      const available = new Set(['default'])
      expect(readAppearanceSettings(getDb, available).themeId).toBe('default')
      expect(readAppearanceSettings(getDb).themeId).toBe('high-contrast')
    } finally {
      await closeDatabase()
      rmSync(dir, { recursive: true, force: true })
    }
  })
})

describe('pre-paint bootstrap', () => {
  it('emits Mantine-compatible selectors for both schemes', () => {
    const result = buildThemeBootstrap({
      themesDir: THEMES_DIR,
      themeId: 'default',
      colorScheme: 'auto'
    })
    expect(result.style).toContain(':root,:host{')
    expect(result.style).toContain(
      ':root[data-mantine-color-scheme="light"],:host([data-mantine-color-scheme="light"]){'
    )
    expect(result.style).toContain(
      ':root[data-mantine-color-scheme="dark"],:host([data-mantine-color-scheme="dark"]){'
    )
    expect(result.style).toContain('--mantine-color-body:')
    expect(result.style).toContain('--rtwiki-rail-width:')
  })

  it('escapes script values and resolves auto via matchMedia', () => {
    const result = buildThemeBootstrap({
      themesDir: THEMES_DIR,
      themeId: 'default',
      colorScheme: 'auto'
    })
    expect(result.script).toContain('matchMedia')
    expect(result.script).toContain('dataset.mantineColorScheme')
    expect(result.script).toContain('dataset.rtwikiColorSchemeChoice')
    expect(result.script).not.toContain('</script>')
  })

  it('falls back to default for a missing theme with a warning', () => {
    const warnings: string[] = []
    const result = buildThemeBootstrap({
      themesDir: THEMES_DIR,
      themeId: 'does-not-exist',
      colorScheme: 'light',
      warn: (message) => warnings.push(message)
    })
    expect(result.themeId).toBe('default')
    expect(warnings).toHaveLength(1)
    expect(warnings[0]).toContain('does-not-exist')
  })

  it('rejects a theme with an unsafe CSS value and uses default', () => {
    const dir = tempDir()
    try {
      const bad = JSON.parse(readFileSync(join(THEMES_DIR, 'default.json'), 'utf8')) as {
        colors: { gray: string[] }
      }
      bad.colors.gray[0] = '</style><script>alert(1)</script>'
      writeFileSync(join(dir, 'bad.json'), JSON.stringify(bad))
      writeFileSync(join(dir, 'default.json'), readFileSync(join(THEMES_DIR, 'default.json')))
      const warnings: string[] = []
      const result = buildThemeBootstrap({
        themesDir: dir,
        themeId: 'bad',
        colorScheme: 'light',
        warn: (message) => warnings.push(message)
      })
      expect(result.themeId).toBe('default')
      expect(result.style).not.toContain('<script>')
      expect(warnings.length).toBeGreaterThan(0)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})

describe('listThemes JSON name', () => {
  it('reads the declared JSON name, with filename fallback on read error', async () => {
    const dir = tempDir()
    const themesDir = tempDir()
    try {
      const db = initDatabase(dir)
      await runMigrations(db)
      writeFileSync(join(themesDir, 'default.json'), readFileSync(join(THEMES_DIR, 'default.json')))
      writeFileSync(join(themesDir, 'broken.json'), '{not json')
      const app = new Hono()
      app.route(
        '/api/settings',
        createSettingsRoutes({
          getDb: () => db,
          dataDir: dir,
          getCurrentPort: () => 8080,
          themesDir
        })
      )
      const res = await app.request('/api/settings/appearance')
      expect(res.status).toBe(200)
      const body = (await res.json()) as { themes: Array<{ id: string; name: string }> }
      const byId = new Map(body.themes.map((t) => [t.id, t.name]))
      expect(byId.get('default')).toBe('Studio Blue')
      expect(byId.get('broken')).toBe('Broken')
    } finally {
      await closeDatabase()
      rmSync(dir, { recursive: true, force: true })
      rmSync(themesDir, { recursive: true, force: true })
    }
  })
})

const BUILD_THEMES_DIR = join(import.meta.dir, '..', 'build', 'web', 'themes')
const buildThemesPresent =
  existsSync(BUILD_THEMES_DIR) && readdirSyncSafe(BUILD_THEMES_DIR).length > 0

if (!buildThemesPresent) {
  // Explicit, not silent: on a fresh checkout `build:web` has not run, so
  // there is nothing to compare. CI builds first; locally this says why the
  // parity check did not run instead of failing against an empty directory.
  console.warn(
    '[theme-stage-d] skipping theme file parity: build/web/themes is absent or empty — run `bun run build:web` first'
  )
}

describe.skipIf(!buildThemesPresent)('theme file parity', () => {
  it('build output matches authored themes byte for byte', () => {
    const buildDir = BUILD_THEMES_DIR
    const authored = readdirSyncSafe(THEMES_DIR)
    const built = readdirSyncSafe(buildDir)
    expect(built).toEqual(authored)
    for (const file of authored) {
      expect(readFileSync(join(buildDir, file), 'utf8')).toBe(
        readFileSync(join(THEMES_DIR, file), 'utf8')
      )
    }
  })
})

function readdirSyncSafe(dir: string): string[] {
  try {
    return readdirSync(dir)
      .filter((name) => name.endsWith('.json'))
      .sort()
  } catch {
    return []
  }
}
