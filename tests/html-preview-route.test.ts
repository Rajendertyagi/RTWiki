import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import {
  HTML_PREVIEW_DOCUMENT_CSP,
  MAX_STORED_HTML_PREVIEW_BYTES
} from '../src/server/routes/html-preview.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'

const PORT = 8080
const ORIGIN = `http://127.0.0.1:${PORT}`

/**
 * The transient authored-preview route.
 *
 * Authored documents may only execute inside their own sandboxed preview
 * document, whose response carries this route's CSP — never the app CSP.
 * These tests pin the storage/serving contract and the policy string itself;
 * real-Chromium execution is proven by the browser spec.
 */
describe('authored HTML preview route', () => {
  let tempDir: string
  let app: ReturnType<typeof createApp>
  let db: ReturnType<typeof initDatabase>

  beforeAll(async () => {
    tempDir = join(tmpdir(), `rtwiki-htmlpreview-${Date.now()}-${randomUUID().slice(0, 8)}`)
    mkdirSync(tempDir, { recursive: true })
    db = initDatabase(tempDir)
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
      debugEventSink: { append: () => {} },
      host: '127.0.0.1'
    }
    app = createApp(deps)
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  async function store(document: string): Promise<Response> {
    return app.fetch(
      new Request(`${ORIGIN}/api/html-preview`, {
        method: 'POST',
        headers: { Origin: ORIGIN, 'Content-Type': 'application/json' },
        body: JSON.stringify({ document })
      })
    )
  }

  it('stores a document and serves it back under the preview CSP only', async () => {
    const document = '<!DOCTYPE html><html><body><p>authored</p></body></html>'
    const stored = await store(document)
    expect(stored.status).toBe(201)
    const body = (await stored.json()) as { id: string; url: string }
    expect(body.id.length).toBeGreaterThanOrEqual(32)
    expect(body.url).toBe(`/api/html-preview/${body.id}`)

    const res = await app.fetch(new Request(`${ORIGIN}${body.url}`))
    expect(res.status).toBe(200)
    expect(res.headers.get('content-type')).toContain('text/html')
    expect(res.headers.get('content-security-policy')).toBe(HTML_PREVIEW_DOCUMENT_CSP)
    expect(await res.text()).toBe(document)
  })

  it('pins a preview CSP that allows inline script/handlers and HTTPS resources but keeps the sandbox', () => {
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain("script-src 'unsafe-inline' https:")
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain("script-src-attr 'unsafe-inline'")
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain("style-src 'unsafe-inline' https:")
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain('img-src data: https:')
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain('font-src https: data:')
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain('connect-src https:')
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain("default-src 'none'")
    expect(HTML_PREVIEW_DOCUMENT_CSP).toContain('sandbox allow-scripts')
    expect(HTML_PREVIEW_DOCUMENT_CSP).not.toContain('unsafe-eval')
    expect(HTML_PREVIEW_DOCUMENT_CSP).not.toContain('allow-same-origin')
    expect(HTML_PREVIEW_DOCUMENT_CSP).not.toContain("connect-src 'none'")
  })

  it('answers 404 for unknown preview ids', async () => {
    const res = await app.fetch(new Request(`${ORIGIN}/api/html-preview/${randomUUID()}`))
    expect(res.status).toBe(404)
  })

  it('refuses a non-JSON media type', async () => {
    const res = await app.fetch(
      new Request(`${ORIGIN}/api/html-preview`, {
        method: 'POST',
        headers: { Origin: ORIGIN, 'Content-Type': 'text/plain' },
        body: '<html></html>'
      })
    )
    expect(res.status).toBe(415)
  })

  it('refuses cross-origin stores', async () => {
    const res = await app.fetch(
      new Request(`${ORIGIN}/api/html-preview`, {
        method: 'POST',
        headers: { Origin: 'http://evil.example', 'Content-Type': 'application/json' },
        body: JSON.stringify({ document: '<html></html>' })
      })
    )
    expect(res.status).toBe(403)
  })

  it('refuses documents over the stored-preview ceiling', async () => {
    const res = await store('a'.repeat(MAX_STORED_HTML_PREVIEW_BYTES + 1))
    expect(res.status).toBe(413)
  })

  it('refuses empty, missing, or wrong-type documents', async () => {
    for (const body of [{ document: '' }, {}, { document: 42 }, { document: null }]) {
      const res = await app.fetch(
        new Request(`${ORIGIN}/api/html-preview`, {
          method: 'POST',
          headers: { Origin: ORIGIN, 'Content-Type': 'application/json' },
          body: JSON.stringify(body)
        })
      )
      expect(res.status).toBe(400)
    }
  })

  it('evicts the oldest stored document beyond the capacity cap', async () => {
    const ids: string[] = []
    for (let i = 0; i < 17; i += 1) {
      const res = await store(`<html><body>doc ${i}</body></html>`)
      expect(res.status).toBe(201)
      ids.push(((await res.json()) as { id: string }).id)
    }
    const evicted = await app.fetch(new Request(`${ORIGIN}/api/html-preview/${ids[0]}`))
    expect(evicted.status).toBe(404)
    const kept = await app.fetch(new Request(`${ORIGIN}/api/html-preview/${ids[16]}`))
    expect(kept.status).toBe(200)
  })

  it('refuses cross-site fetches of a stored document', async () => {
    const stored = await store('<html><body>guarded</body></html>')
    const { url } = (await stored.json()) as { url: string }
    const crossSite = await app.fetch(
      new Request(`${ORIGIN}${url}`, { headers: { 'Sec-Fetch-Site': 'cross-site' } })
    )
    expect(crossSite.status).toBe(404)
    const sameOrigin = await app.fetch(
      new Request(`${ORIGIN}${url}`, { headers: { 'Sec-Fetch-Site': 'same-origin' } })
    )
    expect(sameOrigin.status).toBe(200)
  })
})
