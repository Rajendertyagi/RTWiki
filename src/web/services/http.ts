import {
  DOCUMENT_PARSE_TIMEOUT_MS,
  IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW
} from '@rtwiki/shared/constants'
import { isApiErrorCode } from '@rtwiki/shared/contracts/errors'
import { ApiError } from './api-error.js'
import {
  assertCloseReadsAllowed,
  assertRestoreFenceOpen,
  getLifecycleGeneration,
  isRestoreBlocked,
  isRestoreExemptUrl
} from './lifecycle-fence.js'

export { ApiError }

export interface TimerAdapter {
  setTimeout: (fn: () => void, ms: number) => ReturnType<typeof globalThis.setTimeout>
  clearTimeout: (id: ReturnType<typeof globalThis.setTimeout>) => void
}

const defaultTimerAdapter: TimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id)
}

export const READ_TIMEOUT_MS = 10_000
export const MUTATION_TIMEOUT_MS = 15_000
export const IMPORT_PREPARE_CONCURRENCY = 2
export const UPLOAD_TIMEOUT_MS = DOCUMENT_PARSE_TIMEOUT_MS + 15_000
export function importTimeoutMs(fileCount = 1): number {
  const bounded = Math.min(IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW, Math.max(1, Math.trunc(fileCount)))
  return Math.ceil(bounded / IMPORT_PREPARE_CONCURRENCY) * DOCUMENT_PARSE_TIMEOUT_MS + 15_000
}
export const IMPORT_TIMEOUT_MS = importTimeoutMs(IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW)
export const BACKUP_TIMEOUT_MS = 120_000
export const GET_RETRY_ATTEMPTS = 2
export const GET_RETRY_DEADLINE_MS = 12_000
export const MAX_ERROR_BODY_BYTES = 16_384
const RETRYABLE_STATUSES = new Set([502, 503, 504])

export interface SafeParseLike<T> {
  safeParse(input: unknown): { success: true; data: T } | { success: false }
}

export interface RequestOptions extends RequestInit {
  timeoutMs?: number
  timer?: TimerAdapter
  fallbackError?: string
  json?: unknown
}

export interface RequestJsonOptions<T> extends RequestOptions {
  schema?: SafeParseLike<T>
  retry?: boolean
  maxAttempts?: number
  retryDeadlineMs?: number
}

export interface RawHttpResult {
  response: Response
  text: string
  bytes?: Uint8Array
  /** Set when headers were confirmed but body reading failed (`response.status` is preserved). */
  bodyError?: unknown
}
export interface RawRequestOptions extends RequestOptions {
  asBytes?: boolean
}

function nowMs(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now()
}

function truncateText(text: string): string {
  return text.length > MAX_ERROR_BODY_BYTES ? text.slice(0, MAX_ERROR_BODY_BYTES) : text
}

function isAbortError(error: unknown): boolean {
  return (
    (error instanceof DOMException && error.name === 'AbortError') ||
    (error instanceof Error && error.name === 'AbortError')
  )
}

/** Composes caller and timeout AbortSignals without aborting the caller signal on timeout. */
export function composeAbortSignal(
  callerSignal: AbortSignal | null | undefined,
  timeoutSignal: AbortSignal
): { signal: AbortSignal; cleanup: () => void } {
  if (!callerSignal) {
    return { signal: timeoutSignal, cleanup: () => {} }
  }
  if (typeof AbortSignal !== 'undefined' && typeof AbortSignal.any === 'function') {
    return {
      signal: AbortSignal.any([callerSignal, timeoutSignal]),
      cleanup: () => {}
    }
  }
  const combined = new AbortController()
  const onCallerAbort = () => combined.abort(callerSignal.reason)
  const onTimeoutAbort = () => combined.abort(timeoutSignal.reason)
  if (callerSignal.aborted || timeoutSignal.aborted) {
    combined.abort(callerSignal.aborted ? callerSignal.reason : timeoutSignal.reason)
    return { signal: combined.signal, cleanup: () => {} }
  }
  callerSignal.addEventListener('abort', onCallerAbort, { once: true })
  timeoutSignal.addEventListener('abort', onTimeoutAbort, { once: true })
  return {
    signal: combined.signal,
    cleanup: () => {
      callerSignal.removeEventListener('abort', onCallerAbort)
      timeoutSignal.removeEventListener('abort', onTimeoutAbort)
    }
  }
}

/**
 * Minimal lossless JSON body reader shared with `restore-client.ts` without
 * introducing any error-wrapping or retry coupling.
 */
export async function readJsonLossless(res: Response, signal?: AbortSignal): Promise<unknown> {
  if (signal?.aborted) return null
  try {
    const jsonPromise = res.json() as Promise<unknown>
    if (!signal) return await jsonPromise
    if (signal.aborted) return null
    return await new Promise<unknown>((resolve) => {
      const onAbort = () => resolve(null)
      signal.addEventListener('abort', onAbort, { once: true })
      jsonPromise.then(
        (value) => {
          signal.removeEventListener('abort', onAbort)
          resolve(value)
        },
        () => {
          signal.removeEventListener('abort', onAbort)
          resolve(null)
        }
      )
    })
  } catch {
    return null
  }
}

function tryParseJson(text: string): { ok: true; value: unknown } | { ok: false } {
  if (text.trim().length === 0) return { ok: true, value: null }
  try {
    return { ok: true, value: JSON.parse(text) as unknown }
  } catch {
    return { ok: false }
  }
}

export function errorFromRaw(
  response: Response,
  rawText: string,
  fallbackError?: string
): ApiError {
  const status = response.status
  const truncated = truncateText(rawText)
  const parsed = tryParseJson(truncated)
  let code = 'request_failed'
  let message = fallbackError ? `${fallbackError} (${status})` : `Request failed (${status})`
  if (parsed.ok && parsed.value && typeof parsed.value === 'object') {
    const record = parsed.value as { code?: unknown; error?: unknown; detail?: unknown }
    if (isApiErrorCode(record.code)) {
      code = record.code
    }
    if (typeof record.error === 'string' && record.error.length > 0) message = record.error
    else if (typeof record.detail === 'string' && record.detail.length > 0) message = record.detail
  }
  return new ApiError({
    status,
    code,
    message,
    retryable: RETRYABLE_STATUSES.has(status),
    rawBody: truncated || undefined
  })
}

function isIdempotentMethod(method: string): boolean {
  const upper = method.toUpperCase()
  return upper === 'GET' || upper === 'HEAD'
}

function defaultTimeoutForMethod(method: string): number {
  return isIdempotentMethod(method) ? READ_TIMEOUT_MS : MUTATION_TIMEOUT_MS
}

function timeoutError(method: string, status?: number): ApiError {
  return new ApiError({
    status,
    code: 'timeout',
    message: 'Request timed out',
    retryable: isIdempotentMethod(method)
  })
}

function invalidResponseError(
  status: number,
  reason: string,
  fallbackError?: string,
  rawBody?: string
): ApiError {
  return new ApiError({
    status,
    code: 'invalid_response',
    message: fallbackError ? `${fallbackError} (${reason})` : `Server returned ${reason}`,
    retryable: false,
    rawBody
  })
}

function parseWithSchema<T>(
  value: unknown,
  schema: SafeParseLike<T> | undefined,
  status: number,
  fallbackError?: string,
  rawBody?: string
): T {
  if (!schema) return value as T
  const checked = schema.safeParse(value)
  if (!checked.success)
    throw invalidResponseError(status, 'invalid response', fallbackError, rawBody)
  return checked.data
}

async function consumeBodyWithTimeout(
  response: Response,
  asBytes: boolean,
  signal: AbortSignal
): Promise<{ text: string; bytes?: Uint8Array }> {
  if (signal.aborted) {
    throw new DOMException('The operation was aborted.', 'AbortError')
  }
  const bodyPromise = asBytes
    ? response.arrayBuffer().then((buf) => ({ text: '', bytes: new Uint8Array(buf) }))
    : response.text().then((text) => ({ text }))
  return await new Promise<{ text: string; bytes?: Uint8Array }>((resolve, reject) => {
    const onAbort = () => {
      void response.body?.cancel().catch(() => {})
      reject(new DOMException('The operation was aborted.', 'AbortError'))
    }
    signal.addEventListener('abort', onAbort, { once: true })
    bodyPromise.then(
      (result) => {
        signal.removeEventListener('abort', onAbort)
        resolve(result)
      },
      (err) => {
        signal.removeEventListener('abort', onAbort)
        reject(err)
      }
    )
  })
}

/** Reads at most `maxBytes` via native `ReadableStream` and cancels the remainder immediately. */
async function readBoundedText(
  response: Response,
  maxBytes: number,
  signal: AbortSignal
): Promise<string> {
  if (signal.aborted) throw new DOMException('The operation was aborted.', 'AbortError')
  if (!response.body || typeof response.body.getReader !== 'function') {
    const { text } = await consumeBodyWithTimeout(response, false, signal)
    return truncateText(text)
  }
  const reader = response.body.getReader()
  const decoder = new TextDecoder('utf-8', { fatal: false })
  let bytesRead = 0
  let out = ''
  const onAbort = () => void reader.cancel().catch(() => {})
  signal.addEventListener('abort', onAbort, { once: true })
  try {
    while (bytesRead < maxBytes) {
      if (signal.aborted) throw new DOMException('The operation was aborted.', 'AbortError')
      const { done, value } = await reader.read()
      if (done) break
      if (!value || value.byteLength === 0) continue
      const remaining = maxBytes - bytesRead
      if (value.byteLength < remaining) {
        out += decoder.decode(value, { stream: true })
        bytesRead += value.byteLength
      } else {
        out += decoder.decode(
          value.byteLength === remaining ? value : value.subarray(0, remaining),
          { stream: true }
        )
        bytesRead = maxBytes
        void reader.cancel().catch(() => {})
        break
      }
    }
    out += decoder.decode()
    if (signal.aborted) {
      throw new DOMException('The operation was aborted.', 'AbortError')
    }
    return out
  } finally {
    signal.removeEventListener('abort', onAbort)
    try {
      reader.releaseLock()
    } catch {
      // Lock may already be released after cancel.
    }
  }
}

/**
 * Low-level HTTP primitive keeping a single timeout active across both header
 * arrival and response-body consumption, clearing the timer only in `finally`.
 *
 * Once HTTP headers arrive, `response` (and its confirmed `status`) is always
 * preserved: non-2xx error bodies are read with a bounded `ReadableStream` cap,
 * and post-header body-read failures are reported on `bodyError` instead of
 * turning a confirmed response into an ambiguous pre-response `network_error`.
 */
export async function requestRaw(
  input: string,
  options: RawRequestOptions = {}
): Promise<RawHttpResult> {
  const {
    timeoutMs,
    timer = defaultTimerAdapter,
    fallbackError: _fallbackError,
    json,
    asBytes = false,
    signal: callerSignal,
    ...init
  } = options
  const headers = new Headers(init.headers)
  let body = init.body
  if (json !== undefined) {
    if (!headers.has('content-type')) {
      headers.set('content-type', 'application/json')
    }
    body = JSON.stringify(json)
  }
  const method = (init.method ?? 'GET').toUpperCase()
  const effectiveTimeout = timeoutMs ?? defaultTimeoutForMethod(method)
  if (effectiveTimeout <= 0) throw timeoutError(method)
  const timeoutController = new AbortController()
  let timedOut = false
  const { signal, cleanup } = composeAbortSignal(callerSignal, timeoutController.signal)
  const timerId = timer.setTimeout(() => {
    timedOut = true
    timeoutController.abort()
  }, effectiveTimeout)
  try {
    let response: Response
    try {
      response = await fetch(input, { ...init, headers, body, signal })
    } catch (error) {
      if (timedOut) throw timeoutError(method)
      if (error instanceof ApiError || callerSignal?.aborted || isAbortError(error)) throw error
      throw new ApiError({
        code: 'network_error',
        message: error instanceof Error ? error.message : 'Network request failed',
        retryable: isIdempotentMethod(method)
      })
    }

    // Headers are confirmed. Consume body without ever discarding `response.status`.
    try {
      let text = ''
      let bytes: Uint8Array | undefined
      if (!response.ok) {
        text = await readBoundedText(response, MAX_ERROR_BODY_BYTES, signal)
      } else {
        const consumed = await consumeBodyWithTimeout(response, asBytes, signal)
        text = consumed.text
        bytes = consumed.bytes
      }
      if (timedOut) {
        return { response, text, bytes, bodyError: timeoutError(method, response.status) }
      }
      return { response, text, bytes }
    } catch (error) {
      if (callerSignal?.aborted) throw error
      const bodyError = timedOut ? timeoutError(method, response.status) : error
      return { response, text: '', bodyError }
    }
  } finally {
    timer.clearTimeout(timerId)
    cleanup()
  }
}
/**
 * JSON HTTP primitive with safe body parsing (JSON -> text -> empty), optional
 * Zod validation (`invalid_response` on mismatch), and bounded idempotent
 * `GET`/`HEAD` retries under a fixed monotonic deadline.
 */
export async function requestJson<T>(
  input: string,
  options: RequestJsonOptions<T> = {}
): Promise<T> {
  const {
    schema,
    retry,
    maxAttempts,
    retryDeadlineMs = GET_RETRY_DEADLINE_MS,
    fallbackError,
    timer = defaultTimerAdapter,
    timeoutMs,
    signal: callerSignal,
    ...init
  } = options
  const method = (init.method ?? 'GET').toUpperCase()
  const isIdempotent = method === 'GET' || method === 'HEAD'
  const shouldRetry = isIdempotent && (retry ?? true)
  const attemptCap = shouldRetry ? Math.max(1, maxAttempts ?? GET_RETRY_ATTEMPTS) : 1
  const deadline = nowMs() + retryDeadlineMs
  const perAttemptTimeout = timeoutMs ?? defaultTimeoutForMethod(method)

  const exemptFromRestoreFence = isRestoreExemptUrl(input)
  if (!exemptFromRestoreFence) assertRestoreFenceOpen()
  if (isIdempotent && !exemptFromRestoreFence) assertCloseReadsAllowed()
  const startLifecycleGen = getLifecycleGeneration()

  let lastError: unknown
  for (let attempt = 1; attempt <= attemptCap; attempt += 1) {
    if (callerSignal?.aborted) {
      throw new DOMException('The operation was aborted.', 'AbortError')
    }
    if (!exemptFromRestoreFence) assertRestoreFenceOpen(startLifecycleGen)
    if (isIdempotent && !exemptFromRestoreFence) assertCloseReadsAllowed()
    let remaining = perAttemptTimeout
    if (shouldRetry) {
      const budget = deadline - nowMs()
      if (attempt > 1 && budget <= 0) break
      remaining = Math.min(perAttemptTimeout, Math.max(1, budget))
    }
    try {
      const { response, text, bodyError } = await requestRaw(input, {
        ...init,
        method,
        signal: callerSignal,
        timer,
        timeoutMs: remaining,
        fallbackError
      })
      if (!exemptFromRestoreFence && getLifecycleGeneration() !== startLifecycleGen) {
        assertRestoreFenceOpen(startLifecycleGen)
      }
      if (!response.ok) throw errorFromRaw(response, text, fallbackError)
      if (bodyError !== undefined && response.status !== 204) {
        throw bodyError instanceof ApiError
          ? bodyError
          : invalidResponseError(response.status, 'unreadable response', fallbackError)
      }
      if (response.status === 204 || text.trim().length === 0) {
        return parseWithSchema<T>(undefined, schema, response.status, fallbackError)
      }
      const parsed = tryParseJson(text)
      if (!parsed.ok) {
        throw invalidResponseError(
          response.status,
          'invalid JSON',
          fallbackError,
          truncateText(text)
        )
      }
      return parseWithSchema<T>(
        parsed.value,
        schema,
        response.status,
        fallbackError,
        truncateText(text)
      )
    } catch (error) {
      if (callerSignal?.aborted || isAbortError(error)) throw error
      const isRetryableError =
        error instanceof ApiError && error.retryable && attempt < attemptCap && nowMs() < deadline
      if (
        shouldRetry &&
        isRetryableError &&
        (exemptFromRestoreFence ||
          (!isRestoreBlocked() && getLifecycleGeneration() === startLifecycleGen))
      ) {
        lastError = error
        continue
      }
      throw error
    }
  }
  throw lastError instanceof Error
    ? lastError
    : new ApiError({
        code: 'request_failed',
        message: fallbackError ?? 'Request failed',
        retryable: false
      })
}

/** Multipart/FormData HTTP primitive (never retried; uses upload-sized deadline by default). */
export async function requestForm<T>(
  input: string,
  form: FormData,
  options: Omit<RequestJsonOptions<T>, 'body' | 'retry' | 'maxAttempts'> = {}
): Promise<T> {
  return requestJson<T>(input, {
    ...options,
    method: options.method ?? 'POST',
    timeoutMs: options.timeoutMs ?? UPLOAD_TIMEOUT_MS,
    body: form,
    retry: false,
    maxAttempts: 1
  })
}

/** Explicit no-throw `keepalive: true` JSON POST for best-effort diagnostics. */
export async function postBeaconJson(input: string, payload: unknown): Promise<void> {
  try {
    await fetch(input, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(payload),
      keepalive: true
    })
  } catch {
    // Best-effort diagnostics must never disturb the application.
  }
}
