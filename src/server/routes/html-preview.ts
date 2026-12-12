import { Hono } from 'hono'
import { MAX_HTML_BYTES } from '../../shared/schemas/html-content.js'
import { DOCUMENT_CSP_KEY } from '../app.js'
import { readJson } from '../utils/read-json.js'

/**
 * Transient authored-preview documents.
 *
 * Why this route exists: an authored HTML Note with `jsEnabled: true` must be
 * able to run its own `<script>` tags and inline event handlers *literally*.
 * A `srcdoc` frame cannot do that — its own nonce-only CSP meta (see
 * `preview-document.ts`) blocks both, and a child `<meta>` policy can only
 * tighten an inherited one, never loosen it. The main app sends no CSP
 * header (ADR-046), so that frame meta — not a parent header — is the
 * control here.
 *
 * So the client builds the complete preview document, POSTs it here, and the
 * iframe navigates to the stored copy. That response carries this route's own
 * CSP through the `DOCUMENT_CSP_KEY` override — the same mechanism the
 * attachment document routes use. The main app itself sends no
 * Content-Security-Policy header (ADR-046, pinned by
 * `tests/security-headers.test.ts`); this route's per-response policy is
 * unaffected. The iframe remains
 * `sandbox="allow-scripts"` without `allow-same-origin`, so the document
 * still runs at an opaque origin: no parent DOM, storage, cookies, or network
 * (`connect-src 'none'`), whatever its scripts do.
 *
 * Storage is deliberately boring: an in-memory map with a short TTL and a
 * small entry cap. Nothing is persisted, logged, or written to disk; a server
 * restart simply means the next preview rebuild re-POSTs. The map is pruned
 * lazily on every request, so there is no timer to leak or keep the process
 * alive.
 */

/** Allowance for the skeleton/bootstrap/theme the client wraps around the
 *  authored document before storing it. The authored source itself is capped
 *  by `MAX_HTML_BYTES` in the shared schema. */
const PREVIEW_DOCUMENT_OVERHEAD_BYTES = 64 * 1024

/** Largest stored preview document, in UTF-8 bytes. */
export const MAX_STORED_HTML_PREVIEW_BYTES = MAX_HTML_BYTES + PREVIEW_DOCUMENT_OVERHEAD_BYTES

/** JSON body ceiling: the stored document plus its `{"document": …}` wrapper. */
const MAX_HTML_PREVIEW_REQUEST_BYTES = MAX_STORED_HTML_PREVIEW_BYTES + 1024

const PREVIEW_TTL_MS = 60_000
const MAX_STORED_PREVIEWS = 16

/**
 * The preview document's own policy.
 *
 * Inline script and handlers are allowed because that is the feature. Normal
 * HTTPS resources (styles, scripts, images, fonts, media) and HTTPS API
 * requests are allowed by owner decision (2026-12-07) so copied web pages and
 * authored JavaScript can work in one preview system. The frame stays
 * opaque-origin (`sandbox allow-scripts` with no `allow-same-origin`), keeps no
 * embedding, no forms and no top-level navigation powers, and keeps
 * `unsafe-eval` out. HTTP (not HTTPS) resources stay blocked, as do WebSockets.
 *
 * Trade-off on the record: an external request is also an outbound channel. It
 * is harmless while the frame holds no RTWiki data, and any future bridge that
 * gives authored content access to notes must reconcile that explicitly.
 */
export const HTML_PREVIEW_DOCUMENT_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline' https:",
  "script-src-attr 'unsafe-inline'",
  "style-src 'unsafe-inline' https:",
  'img-src data: https:',
  'font-src https: data:',
  'media-src https: data:',
  'connect-src https:',
  "object-src 'none'",
  "frame-src 'none'",
  "worker-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
  "frame-ancestors 'self'",
  'sandbox allow-scripts'
].join('; ')

interface HtmlPreviewRouteVariables {
  [DOCUMENT_CSP_KEY]?: string
}

interface StoredPreview {
  document: string
  expiresAt: number
}

const encoder = new TextEncoder()

export function createHtmlPreviewRoutes(): Hono<{ Variables: HtmlPreviewRouteVariables }> {
  const routes = new Hono<{ Variables: HtmlPreviewRouteVariables }>()
  const store = new Map<string, StoredPreview>()

  // Same override middleware the attachment routes carry, so the preview
  // policy reaches the client whether this router is mounted on the app
  // (whose global override would also apply it) or exercised on its own.
  routes.use('*', async (c, next) => {
    await next()
    const override = c.get(DOCUMENT_CSP_KEY)
    if (typeof override === 'string') c.header('Content-Security-Policy', override)
  })

  const prune = (now: number): void => {
    for (const [id, entry] of store) {
      if (entry.expiresAt <= now) store.delete(id)
    }
  }

  routes.post('/', async (c) => {
    const bodyResult = await readJson(c, MAX_HTML_PREVIEW_REQUEST_BYTES)
    if (!bodyResult.ok) return bodyResult.response
    const body = bodyResult.body as { document?: unknown } | null
    const document = body !== null && typeof body === 'object' ? body.document : undefined
    if (typeof document !== 'string' || document.length === 0) {
      return c.json({ error: 'A preview document string is required', code: 'invalid_input' }, 400)
    }
    if (encoder.encode(document).byteLength > MAX_STORED_HTML_PREVIEW_BYTES) {
      return c.json({ error: 'Preview document is too large', code: 'too_large' }, 413)
    }

    const now = Date.now()
    prune(now)
    while (store.size >= MAX_STORED_PREVIEWS) {
      const oldest = store.keys().next().value
      if (oldest === undefined) break
      store.delete(oldest)
    }
    const id = crypto.randomUUID()
    store.set(id, { document, expiresAt: now + PREVIEW_TTL_MS })
    return c.json({ id, url: `/api/html-preview/${id}` }, 201)
  })

  routes.get('/:id', (c) => {
    prune(Date.now())
    // Defence in depth for the safe-method navigation: the only legitimate
    // loader is this app's own preview iframe, whose navigation carries
    // `Sec-Fetch-Site: same-origin`. A cross-site (or browser-initiated)
    // fetch of a stored document is refused even if its id leaked. Absent
    // header (non-browser clients) is allowed, as elsewhere.
    const fetchSite = c.req.header('sec-fetch-site')
    if (fetchSite !== undefined && fetchSite !== 'same-origin' && fetchSite !== 'same-site') {
      return c.json({ error: 'Preview not found' }, 404)
    }
    const id = c.req.param('id')
    const entry = store.get(id)
    if (!entry || entry.expiresAt <= Date.now()) {
      if (entry) store.delete(id)
      return c.json({ error: 'Preview not found' }, 404)
    }
    c.set(DOCUMENT_CSP_KEY, HTML_PREVIEW_DOCUMENT_CSP)
    c.header('Cache-Control', 'no-store')
    return c.html(entry.document)
  })

  return routes
}
