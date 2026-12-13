import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'

/**
 * Per-response preview nonce (Phase 4A Option A, as amended by ADR-046).
 *
 * The main app sends no Content-Security-Policy header (ADR-046), so there is
 * no header nonce to pair with. The per-request nonce is still generated and
 * injected into the served SPA document as a meta tag, because the sandboxed
 * preview frames carry their own nonce-only CSP meta and every script inside
 * them must carry this request's nonce. These tests prove:
 * - no Content-Security-Policy header is sent on main-app responses;
 * - the injected meta nonce is present and fresh per request;
 * - SPA fallback responses carry it identically;
 * - assets are served byte-exact without injection;
 * - the legacy security headers remain in place.
 */

function makeTempDir(): string {
  const dir = join(
    tmpdir(),
    `rtwiki-nonce-test-${Date.now()}-${Math.random().toString(36).slice(2)}`
  )
  mkdirSync(dir, { recursive: true })
  return dir
}

function cleanup(dir: string): void {
  try {
    rmSync(dir, { recursive: true, force: true })
  } catch {}
}

const INDEX_HTML =
  '<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id="root"></div>' +
  '<script type="module" src="/assets/index-test.js"></script></body></html>'

describe('per-response preview nonce', () => {
  let tempDir: string
  let distDir: string
  let deps: AppDependencies

  beforeAll(async () => {
    tempDir = makeTempDir()
    distDir = join(tempDir, 'web')
    mkdirSync(join(distDir, 'assets'), { recursive: true })
    writeFileSync(join(distDir, 'index.html'), INDEX_HTML)
    writeFileSync(join(distDir, 'assets', 'index-test.js'), 'console.log("app")')

    const db = initDatabase(tempDir)
    deps = {
      coordinator: {
        state: 'running' as const,
        completed: Promise.resolve({ ok: true, forced: false }),
        requestShutdown: () => Promise.resolve({ ok: true, forced: false })
      } as unknown as AppDependencies['coordinator'],
      token: 'test-token',
      getDb: () => db,
      logger: {
        info: () => {},
        warn: () => {},
        error: () => {},
        close: async () => {}
      } as unknown as import('../src/server/logging/index.js').Logger,
      frontendDistDir: distDir,
      debugEventSink: { append: () => {} }
    }
    await runMigrations(db)
  })

  afterAll(async () => {
    await closeDatabase()
    cleanup(tempDir)
  })

  function extractMetaNonce(html: string): string | null {
    const match = /<meta name="rtwiki-preview-nonce" content="([A-Za-z0-9+/=]+)">/.exec(html)
    return match?.[1] ?? null
  }

  it('serves the SPA with a meta-tag nonce and no CSP header', async () => {
    const app = createApp(deps)
    const res = await app.fetch(new Request('http://127.0.0.1/'))
    expect(res.status).toBe(200)
    // ADR-046: no main-app Content-Security-Policy header.
    expect(res.headers.get('content-security-policy')).toBeNull()

    const html = await res.text()
    expect(extractMetaNonce(html)).not.toBeNull()
    // Injection must not corrupt the document.
    expect(html).toContain('<title>RTWiki</title>')
    expect(html).toContain('</head>')
  })

  it('issues different nonces for separate HTML responses', async () => {
    const app = createApp(deps)
    const first = await app.fetch(new Request('http://127.0.0.1/'))
    const second = await app.fetch(new Request('http://127.0.0.1/'))

    const firstNonce = extractMetaNonce(await first.text())
    const secondNonce = extractMetaNonce(await second.text())
    expect(firstNonce).not.toBeNull()
    expect(secondNonce).not.toBeNull()
    expect(firstNonce).not.toBe(secondNonce)
  })

  it('injects the meta nonce on SPA fallback routes', async () => {
    const app = createApp(deps)
    const res = await app.fetch(new Request('http://127.0.0.1/pages/deep/route'))
    expect(res.status).toBe(200)
    expect(res.headers.get('content-security-policy')).toBeNull()

    const html = await res.text()
    expect(extractMetaNonce(html)).not.toBeNull()
  })

  it('serves HTML with no-store to prevent stale-body pairing', async () => {
    const app = createApp(deps)
    const res = await app.fetch(new Request('http://127.0.0.1/'))
    expect(res.headers.get('cache-control')).toBe('no-store')
  })

  it('leaves asset responses byte-exact and immutable without meta injection', async () => {
    const app = createApp(deps)
    const res = await app.fetch(new Request('http://127.0.0.1/assets/index-test.js'))
    expect(res.status).toBe(200)
    const body = await res.text()
    expect(body).toBe('console.log("app")')
    expect(body).not.toContain('rtwiki-preview-nonce')
    expect(res.headers.get('cache-control')).toContain('immutable')
  })

  it('keeps the legacy security headers alongside the nonce', async () => {
    const app = createApp(deps)
    const res = await app.fetch(new Request('http://127.0.0.1/health'))
    expect(res.status).toBe(200)
    expect(res.headers.get('x-content-type-options')).toBe('nosniff')
    expect(res.headers.get('x-frame-options')).toBe('DENY')
    expect(res.headers.get('referrer-policy')).toBe('no-referrer')
    expect(res.headers.get('permissions-policy')).toBe('geolocation=(), microphone=(), camera=()')
    // ADR-046: API responses carry no CSP header either.
    expect(res.headers.get('content-security-policy')).toBeNull()
  })
})
