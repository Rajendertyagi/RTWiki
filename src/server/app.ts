import { join } from 'node:path'
import {
  APP_NAME,
  APP_VERSION,
  DEFAULT_HOST,
  DEFAULT_PORT,
  HEALTH_PATH,
  RENDER_COMPILER_WORKER_PATH,
  RENDER_FRAME_RUNTIME_PATH
} from '@rtwiki/shared/constants'
import { Hono } from 'hono'
import { NONCE, type SecureHeadersVariables, secureHeaders } from 'hono/secure-headers'
import { generateSpecs } from 'hono-openapi'
import { createAttachmentRoutes } from './attachments/attachment-routes.js'
import { checkIntegrity, getDb } from './database/index.js'
import { createConsoleLogger, type Logger } from './logging/index.js'
import { deriveAiTools, OPENAPI_DOCUMENTATION, type OpenApiSpec } from './openapi/index.js'
import { createBackupRoutes } from './routes/backup.js'
import { createClientDebugEventRoutes, type DebugEventSink } from './routes/client-debug-events.js'
import { createClientErrorRoutes } from './routes/client-errors.js'
import { createHtmlPreviewRoutes } from './routes/html-preview.js'
import { createImportRoutes } from './routes/import.js'
import { createPageRoutes } from './routes/pages.js'
import { createRecoveryRoutes } from './routes/recovery.js'
import { createScheduleRoutes } from './routes/schedule.js'
import { createSchedulePresetRoutes } from './routes/schedule-presets.js'
import { createSettingsRoutes } from './routes/settings.js'
import { createShutdownRoutes } from './routes/shutdown.js'
import { readAiToolsSettings, readAppearanceSettings } from './settings/index.js'
import type { ShutdownCoordinator } from './shutdown-coordinator.js'
import { serveStatic } from './static.js'
import { isAllowedHost, isUnsafeMethod } from './utils/request-host.js'
import { isSameOrigin } from './utils/request-origin.js'

/**
 * Context key a route uses to ask for a stricter Content-Security-Policy than the
 * app-wide one. Declared here, where the middleware that reads it lives, and
 * imported by the attachment routes that need it — so the key has one owner.
 */
export const DOCUMENT_CSP_KEY = 'rtwikiDocumentCsp' as const

export type AppVariables = SecureHeadersVariables & {
  /**
   * A per-response Content-Security-Policy for a route that needs one — the
   * main app sends none (ADR-046). Currently document downloads, which must not
   * be able to run anything even if a browser renders them despite the disposition.
   *
   * Set by the route; applied by a middleware registered *before*
   * `securityHeaders`, so it wins. See the note where that middleware is added.
   */
  [DOCUMENT_CSP_KEY]?: string
  db: ReturnType<typeof getDb>
}

/**
 * The main app sends no Content-Security-Policy header (ADR-046, owner
 * decision 2026-12-12 — the Trilium `contentSecurityPolicy: false` posture
 * for a local desktop app). Per-route policies still exist where a response
 * needs one (document downloads, the authored HTML preview route, the Render
 * Note compiler worker) and are applied through DOCUMENT_CSP_KEY below.
 *
 * The per-request nonce is still generated (see the nonce middleware in
 * createApp) because the sandboxed preview frames carry their own nonce-only
 * CSP meta and their scripts must carry that nonce; it is no longer paired
 * with a main-app CSP header. The later sandbox phase retires it with the
 * frames.
 */

/**
 * Narrow CSP for the dedicated Render Note compiler worker.
 *
 * The worker runs oxbox (WASM) to compile JSX off the main thread. WASM
 * compilation requires `wasm-unsafe-eval` in CSP3; granting it here, on this
 * one same-origin worker response only, keeps it off every other response.
 * The worker has no DOM, no network, and no access to app state.
 */
export const RENDER_COMPILER_WORKER_CSP = [
  "default-src 'none'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "connect-src 'none'",
  "worker-src 'none'"
].join('; ')

/**
 * Security headers via Hono's official secureHeaders middleware. No
 * `contentSecurityPolicy` option is passed — Hono adds the header only when
 * one is given, so omitting it is the `contentSecurityPolicy: false`
 * equivalent (ADR-046). The other headers are Hono's defaults plus the
 * overrides below.
 */
const securityHeaders = secureHeaders({
  xFrameOptions: 'DENY',
  referrerPolicy: 'no-referrer',
  permissionsPolicy: {
    geolocation: [],
    microphone: [],
    camera: []
  }
})

export interface AppDependencies {
  coordinator: ShutdownCoordinator
  token: string
  getDb: () => ReturnType<typeof getDb>
  logger: Logger
  frontendDistDir: string
  /** Directory containing theme JSON files, resolved from the web root. */
  themesDir?: string
  /**
   * Runtime data directory backing /api/settings (data/server.json,
   * data/desktop.json). Empty in the default test instance, where mutations
   * report unavailability instead of writing.
   */
  dataDir?: string
  /** Currently bound listening port (for settings restart detection). */
  getCurrentPort?: () => number
  /**
   * Persistence for opt-in client debug events (Debug Mode). Production
   * injects the rotating logs/rtwiki-debug.jsonl sink; tests may collect
   * in memory or drop events entirely.
   */
  debugEventSink: DebugEventSink
  /**
   * Host the server is bound to, added to the Host allowlist so an authorised LAN
   * phase keeps working without revisiting the check. Optional so existing tests
   * that build a dependency bag need no change; it defaults to loopback, which is
   * the only value a default installation can produce.
   */
  host?: string
}

/**
 * Creates a fresh Hono app with all routes mounted.
 * Each bootstrap() invocation must call this to get an isolated app instance.
 */
export function createApp(deps: AppDependencies): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>()

  // A route that must serve its own Content-Security-Policy (the main app
  // sends none — ADR-046) cannot set the header itself: `secureHeaders` calls
  // `setHeaders` after `await next()`, so it overwrites whatever a handler
  // wrote. That is not theoretical — a document response asking for
  // `default-src 'none'` was silently replaced by the then app-wide policy,
  // leaving `script-src 'self'` in force while serving a PDF.
  //
  // The ordering below is therefore load-bearing, and was established by
  // measurement rather than by reading Hono's source: of the four arrangements
  // tried, only *this* one lets the route's policy reach the client. Hono unwinds
  // middleware in reverse registration order, so registering this first makes its
  // post-handler code run after `secureHeaders`, and the route's policy is the
  // one that survives. The route records what it needs in the context; nothing
  // outside this module knows the key.
  app.use('*', async (c, next) => {
    await next()
    const override = c.get(DOCUMENT_CSP_KEY)
    if (typeof override === 'string') c.header('Content-Security-Policy', override)
  })

  // The Render Note frame runtime is loaded by an opaque-origin sandboxed iframe
  // (sandbox without allow-same-origin). From that origin, a same-origin script
  // fetch is cross-origin and would be blocked without CORS. The runtime is a
  // public, inert JS asset; allowing any origin is safe. Registered before
  // securityHeaders so its post-next header wins over secureHeaders' CORP default.
  app.use(RENDER_FRAME_RUNTIME_PATH, async (c, next) => {
    await next()
    c.header('Access-Control-Allow-Origin', '*')
    c.header('Cross-Origin-Resource-Policy', 'cross-origin')
  })

  // Per-request nonce for the sandboxed preview frames (ADR-046): the main
  // app sends no CSP header, but the frames' own nonce-only CSP meta still
  // requires every frame script to carry this request's nonce, which
  // static.ts injects into the served document as a meta tag. Hono's NONCE
  // generator sets `secureHeadersNonce` in context as a side effect; its
  // quoted return value was the CSP header fragment and is discarded.
  // Registered before all routes so the nonce exists in context by the time
  // HTML-serving handlers execute.
  app.use('*', async (c, next) => {
    NONCE(c, 'scriptSrc')
    await next()
  })

  app.use('*', securityHeaders)

  // `Cache-Control` for the JSON API, which otherwise set none at all.
  //
  // `secureHeaders` sets five headers but not this one, and `AGENTS.md` §9 lists
  // `Cache-Control` among the mandatory security headers — so the whole API
  // surface was an uncovered part of a requirement, not a missing feature.
  //
  // Scoped to `/api/*` rather than `*` on purpose:
  //
  //  - The SPA document and hashed assets set their own policy in `static.ts`
  //    (`no-store` for the document, `immutable` for assets). Those are correct and
  //    opposite, so a blanket rule would either break asset caching or be silently
  //    undone by it.
  //  - The API has no such per-resource reasoning. Every response is either page
  //    content, page metadata, or an error derived from page content, and all of it
  //    is private to one user on one machine. A browser or intermediary cache that
  //    stored a `GET /api/pages` response could show it after the user deleted the
  //    note, or after a failed write, and nothing in the app can correct it.
  //
  // Applied *after* `next()` and only when the handler set nothing, so a route with
  // a deliberate policy keeps it: the attachment routes answer `private, no-cache`
  // because their content is addressed by an immutable id and revalidation is
  // meaningful. `c.res.headers.has` is the check, rather than an unconditional set,
  // so this fills the gap instead of overriding a decision a route already made.
  //
  // Registered **before** the Host guard below, not after. That guard answers
  // without calling `next()`, so anything registered beneath it never runs for a
  // refused request — and a cached 403 is its own small problem: a browser
  // holding one would keep rejecting a legitimate request after the user fixed
  // their hosts file.
  app.use('/api/*', async (c, next) => {
    await next()
    if (!c.res.headers.has('Cache-Control')) {
      c.header('Cache-Control', 'no-store')
    }
  })

  // Cross-origin request rejection, for every request. Two independent checks,
  // because they stop two different attacks and neither substitutes for the other:
  //
  //  1. Host allowlist, on EVERY request. This is the only check that stops DNS
  //     rebinding, where the browser considers the request same-origin and so
  //     sends no Origin and no Sec-Fetch-Site -- which is exactly the case
  //     `isSameOrigin` accepts for the benefit of command-line clients.
  //  2. `isSameOrigin`, on state-changing methods only. This stops the ordinary
  //     case: a form or `fetch` POST from a page on another site. GET is left
  //     alone so the health check and the desktop shell keep working.
  //
  // `isSameOrigin` already returns true when no browser headers are present, so
  // the compiled-executable E2E script and any local automation keep working
  // unchanged. That is deliberate, and it is also why check 1 cannot be skipped.
  //
  // Registered after `secureHeaders` so a rejection still carries the full set of
  // security headers. See `src/server/utils/request-host.ts` for why each part is
  // as permissive as it is, and `request-origin.ts` for the origin half.
  app.use('*', async (c, next) => {
    const allowedHost = deps.host ?? DEFAULT_HOST
    if (!isAllowedHost(c.req.header('host') ?? null, allowedHost)) {
      deps.logger.warn('Rejected request with an unrecognised Host header', {
        event: 'request_host_rejected',
        method: c.req.method,
        host: c.req.header('host') ?? null
      })
      return c.json({ error: 'Forbidden', code: 'forbidden' }, 403)
    }
    if (isUnsafeMethod(c.req.method) && !isSameOrigin(c.req.raw)) {
      return c.json({ error: 'Forbidden', code: 'forbidden' }, 403)
    }
    await next()
  })

  app.get(HEALTH_PATH, (c) => {
    const timestamp = new Date().toISOString()
    try {
      const db = deps.getDb()
      db.query('SELECT 1').get()
      if (!checkIntegrity()) {
        return c.json(
          {
            status: 'error',
            app: APP_NAME,
            version: APP_VERSION,
            db: { ready: false },
            time: timestamp
          },
          503
        )
      }
      return c.json({
        status: 'ok',
        app: APP_NAME,
        version: APP_VERSION,
        db: { ready: true },
        time: timestamp
      })
    } catch {
      return c.json(
        {
          status: 'error',
          app: APP_NAME,
          version: APP_VERSION,
          db: { ready: false },
          time: timestamp
        },
        503
      )
    }
  })

  app.route('/api/pages', createPageRoutes(deps.getDb))
  // Transient authored-preview documents (Phase 2): served under their own
  // CSP via the DOCUMENT_CSP_KEY override (the main app sends none — ADR-046).
  app.route('/api/html-preview', createHtmlPreviewRoutes())
  app.route('/api/recovery', createRecoveryRoutes(deps.getDb))
  // Full ingest: page + attachment + provenance in one transaction (ADR-024).
  // The attachment route below is the other consumer of the same ingest core.
  app.route('/api/import', createImportRoutes(deps.getDb))
  app.route('/api/schedule', createScheduleRoutes(deps.getDb))
  app.route('/api/schedule/presets', createSchedulePresetRoutes(deps.getDb))
  // Uploaded images. The bytes live in the `attachments` table (ADR-014), so the
  // routes need no directory. With no data directory (the default test instance)
  // they report unavailability rather than writing anywhere.
  app.route(
    '/api/attachments',
    createAttachmentRoutes({
      getDb: deps.getDb,
      logger: deps.logger,
      available: Boolean(deps.dataDir)
    })
  )
  // Backup and restore. Behind the same cross-origin guard as everything else;
  // `POST /restore` additionally requires the shutdown token, because it
  // replaces the database and stops the process. Reports unavailability rather
  // than writing anywhere when there is no data directory, as with attachments.
  app.route(
    '/api/backup',
    createBackupRoutes({
      getDb: deps.getDb,
      dataDir: deps.dataDir ?? '',
      token: deps.token,
      logger: deps.logger,
      coordinator: deps.coordinator
    })
  )
  app.route(
    '/api/shutdown',
    createShutdownRoutes({
      coordinator: deps.coordinator,
      token: deps.token
    })
  )
  app.route(
    '/api/settings',
    createSettingsRoutes({
      getDb: deps.getDb,
      dataDir: deps.dataDir ?? '',
      getCurrentPort: deps.getCurrentPort ?? (() => DEFAULT_PORT),
      themesDir: deps.themesDir ?? join(deps.frontendDistDir, 'themes')
    })
  )
  // Sanitized frontend-error reports. The shutdown token is scrubbed from any
  // accepted field before the report reaches the log file.
  app.route(
    '/api/client-errors',
    createClientErrorRoutes({ logger: deps.logger, scrubValues: [deps.token] })
  )
  // Opt-in structured client debug events (Debug Mode). Same scrubbing rule:
  // the shutdown token never reaches the debug log file.
  app.route(
    '/api/client-debug-events',
    createClientDebugEventRoutes({ sink: deps.debugEventSink, scrubValues: [deps.token] })
  )

  // OpenAPI document and the AI tool manifest derived from it.
  //
  // The document is generated once, lazily, on the first request — by then every
  // `app.route()` child above is mounted. Caching the Promise (not just the
  // resolved value) makes concurrent first requests share one generation, so two
  // reads are byte-identical. `generateSpecs` skips routes with no OpenAPI
  // metadata entirely, which is what makes the tool manifest fail-safe: a new
  // dangerous route added without a tag cannot appear in it.
  let cachedSpecJson: Promise<string> | undefined
  const getSpecJson = (): Promise<string> => {
    cachedSpecJson ??= generateSpecs(app, {
      documentation: OPENAPI_DOCUMENTATION
    }).then((spec) => JSON.stringify(spec))
    return cachedSpecJson
  }

  app.get('/openapi.json', async (c) => {
    const specJson = await getSpecJson()
    return c.newResponse(specJson, 200, { 'content-type': 'application/json' })
  })

  app.get('/api/ai/tools', async (c) => {
    const spec = JSON.parse(await getSpecJson()) as OpenApiSpec
    const allTools = deriveAiTools(spec)
    let aiToolsSettings: { enabled: boolean; groups: Record<string, boolean> }
    try {
      aiToolsSettings = readAiToolsSettings(deps.getDb)
    } catch {
      aiToolsSettings = { enabled: false, groups: {} }
    }
    if (!aiToolsSettings.enabled) {
      return c.json({ tools: [], enabled: false, groups: aiToolsSettings.groups })
    }
    const tools = allTools.filter((tool) => {
      const match = /^\/api\/([^/]+)/.exec(tool.path)
      const group = match?.[1] ?? ''
      return aiToolsSettings.groups[group] === true
    })
    return c.json({ tools, enabled: true, groups: aiToolsSettings.groups })
  })

  // The Render Note compiler worker needs `wasm-unsafe-eval` for oxbox WASM
  // compilation. Serve it with a narrow CSP on this response only; the main
  // app sends no CSP (ADR-046), so this per-response policy is the only one on
  // this route. The DOCUMENT_CSP_KEY post-middleware above applies it after
  // the handler runs.
  app.use(RENDER_COMPILER_WORKER_PATH, async (c, next) => {
    c.set(DOCUMENT_CSP_KEY, RENDER_COMPILER_WORKER_CSP)
    await next()
  })

  app.use(
    '/*',
    serveStatic({
      root: deps.frontendDistDir,
      logger: deps.logger,
      themesDir: deps.themesDir ?? join(deps.frontendDistDir, 'themes'),
      getAppearance: () => readAppearanceSettings(deps.getDb)
    })
  )

  app.onError((err, c) => {
    deps.logger.error('Unhandled error', { event: 'http_error', error: err.message })
    return c.json({ error: 'Internal server error' }, 500)
  })

  app.notFound((c) => c.json({ error: 'Not found' }, 404))

  return app
}

/**
 * Default app instance for tests and legacy access. Uses an explicitly
 * injected console-only logger and a dropping debug-event sink so importing
 * this module never creates files.
 */
export const app = createApp({
  coordinator: {
    state: 'running' as const,
    completed: Promise.resolve({
      ok: true,
      forced: false
    } as import('./shutdown-coordinator.js').ShutdownResult),
    requestShutdown: () =>
      Promise.resolve({
        ok: true,
        forced: false
      } as import('./shutdown-coordinator.js').ShutdownResult)
  } as unknown as import('./shutdown-coordinator.js').ShutdownCoordinator,
  token: '',
  getDb: getDb,
  logger: createConsoleLogger(),
  frontendDistDir: '',
  dataDir: '',
  getCurrentPort: () => DEFAULT_PORT,
  debugEventSink: { append: () => {} }
})
