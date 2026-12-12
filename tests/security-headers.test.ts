import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'

/**
 * Main-app security headers (ADR-046).
 *
 * The main app sends no Content-Security-Policy header — owner decision
 * 2026-12-12, the Trilium `contentSecurityPolicy: false` posture for a local
 * desktop app. This file pins that absence explicitly so a CSP cannot creep
 * back unnoticed, and pins the headers that remain: Hono's `secureHeaders`
 * defaults plus the `/api/*` `Cache-Control: no-store` gap-filler. Per-route
 * CSPs (document downloads, the authored HTML preview route, the Render Note
 * compiler worker) are asserted in their own suites and are unaffected.
 */
describe('main-app security headers', () => {
  let tempDir: string
  let app: ReturnType<typeof createApp>

  beforeAll(async () => {
    tempDir = join(tmpdir(), `rtwiki-security-headers-${Date.now()}-${randomUUID().slice(0, 8)}`)
    mkdirSync(tempDir, { recursive: true })
    const db = initDatabase(tempDir)
    await runMigrations(db)

    const deps: AppDependencies = {
      coordinator: new ShutdownCoordinator({
        stopGracefully: async () => {},
        closeDatabase: async () => {},
        logInfo: () => {},
        logWarn: () => {},
        logError: () => {},
        closeLogger: async () => {}
      }),
      token: randomUUID(),
      getDb: () => db,
      logger: {
        info: () => {},
        warn: () => {},
        error: () => {},
        close: async () => {}
      } as unknown as import('../src/server/logging/index.js').Logger,
      frontendDistDir: '',
      debugEventSink: { append: () => {} }
    }
    app = createApp(deps)
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  it('sends no Content-Security-Policy on the health response', async () => {
    const res = await app.fetch(new Request('http://127.0.0.1:8080/health'))
    expect(res.status).toBe(200)
    expect(res.headers.get('Content-Security-Policy')).toBeNull()
  })

  it('sends no Content-Security-Policy on API responses', async () => {
    const res = await app.fetch(new Request('http://127.0.0.1:8080/api/pages'))
    expect(res.status).toBe(200)
    expect(res.headers.get('Content-Security-Policy')).toBeNull()
  })

  it('sends no Content-Security-Policy on error responses', async () => {
    const res = await app.fetch(new Request('http://127.0.0.1:8080/api/pages/does-not-exist'))
    expect(res.status).toBe(404)
    expect(res.headers.get('Content-Security-Policy')).toBeNull()
  })

  it('keeps the retained security headers on every response', async () => {
    const res = await app.fetch(new Request('http://127.0.0.1:8080/health'))
    expect(res.headers.get('X-Content-Type-Options')).toBe('nosniff')
    expect(res.headers.get('X-Frame-Options')).toBe('DENY')
    expect(res.headers.get('Referrer-Policy')).toBe('no-referrer')
    expect(res.headers.get('Permissions-Policy')).toContain('geolocation=()')
    expect(res.headers.get('Permissions-Policy')).toContain('microphone=()')
    expect(res.headers.get('Permissions-Policy')).toContain('camera=()')
  })

  it('keeps the /api/* Cache-Control no-store gap-filler', async () => {
    const res = await app.fetch(new Request('http://127.0.0.1:8080/api/pages'))
    expect(res.headers.get('Cache-Control')).toBe('no-store')
  })
})
