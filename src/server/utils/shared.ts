import type { Context } from 'hono'
import type { Logger } from '../logging/index.js'

/**
 * Small server-wide helpers with exactly one definition, shared by the
 * routes that previously each carried a private copy (backup/settings
 * `isRecord`, schedule/schedule-presets `errorMessage`, and the
 * client-error/client-debug-events rate limiters).
 */

/** True when `value` is a non-null, non-array object (a JSON record shape). */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** The message of an unknown thrown value, for logging and typed errors. */
export function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err)
}

/**
 * Bounded rolling-window rate limiter. Retains only timestamps inside the
 * current window, so memory use stays proportional to the configured maximum.
 */
export function createRateLimiter(maxHits: number, windowMs: number): () => boolean {
  let hits: number[] = []
  return (): boolean => {
    const now = Date.now()
    hits = hits.filter((timestamp) => now - timestamp < windowMs)
    if (hits.length >= maxHits) return false
    hits.push(now)
    return true
  }
}

/**
 * The one generic 500 answer: the detail is logged, never returned.
 *
 * Raw `err.message` text can carry SQLite/JSON fragments (including pieces
 * of user content), so a catch-all must not echo it to the client. This
 * follows the app-wide `onError` precedent in `app.ts`: log the detail
 * under a stable event name, answer with a generic message. Typed errors
 * with intentional user-facing messages are mapped by callers before
 * reaching this helper and keep their own words.
 */
export function internalErrorResponse(c: Context, err: unknown, logger?: Logger): Response {
  const message = errorMessage(err)
  if (logger) {
    logger.error('Unhandled error', { event: 'http_error', error: message })
  } else {
    console.error('Unhandled error', { event: 'http_error', error: message })
  }
  return c.json({ error: 'Internal server error' }, 500)
}
