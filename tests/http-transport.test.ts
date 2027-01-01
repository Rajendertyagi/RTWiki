import { afterEach, describe, expect, it } from 'bun:test'
import {
  CLIENT_DEBUG_EVENTS_PATH,
  DEBUG_LOG_MAX_CONSECUTIVE_FAILURES,
  DOCUMENT_PARSE_TIMEOUT_MS,
  IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW
} from '@rtwiki/shared/constants'
import { PageSchema } from '@rtwiki/shared/schemas/pages'
import { z } from 'zod'
import { LAYOUT } from '../src/web/config/index.js'
import {
  __resetDebugLogForTests,
  debugLog,
  isDebugLoggingEnabled,
  setDebugLoggingEnabled
} from '../src/web/diagnostics/debug-log.js'
import {
  loadSpellChecker,
  resetSpellCheckerCache
} from '../src/web/features/rich-editor/spell/spell-checker.js'
import { requestShutdown } from '../src/web/features/shutdown/shutdown-client.js'
import {
  defaultLayoutPreferences,
  LAYOUT_PREFS_KEY,
  loadLayoutPreferences,
  resetLayoutPreferences,
  saveLayoutPreferences
} from '../src/web/features/workspace/layout-preferences.js'
import {
  defaultSchedulerPreferences,
  loadSchedulerPreferences,
  SCHEDULER_PREFS_KEY,
  saveSchedulerPreferences
} from '../src/web/features/workspace/scheduler-preferences.js'
import {
  parseWorkspaceSession,
  WORKSPACE_SESSION_VERSION
} from '../src/web/features/workspace/workspace-session.js'
import { fetchBackups, runBackup } from '../src/web/services/backup-management-api.js'
import {
  ApiError,
  BACKUP_TIMEOUT_MS,
  composeAbortSignal,
  IMPORT_PREPARE_CONCURRENCY,
  IMPORT_TIMEOUT_MS,
  importTimeoutMs,
  MAX_ERROR_BODY_BYTES,
  postBeaconJson,
  readJsonLossless,
  requestForm,
  requestJson,
  requestRaw,
  type TimerAdapter,
  UPLOAD_TIMEOUT_MS
} from '../src/web/services/http.js'
import { confirmImport, importFile, previewImport } from '../src/web/services/import-api.js'
import {
  convertPage,
  createPage,
  duplicatePage,
  listPages,
  listTrashedPages,
  movePage,
  observeServerPage,
  PageVersionConflictError,
  restorePage,
  updatePage
} from '../src/web/services/pages-api.js'
import { fetchRestoreStatus } from '../src/web/services/restore-client.js'
import { applyPreset } from '../src/web/services/schedule-api.js'
import {
  getDesktopSettings,
  updateCloseBehavior,
  updateRememberCloseChoice
} from '../src/web/services/server-settings-api.js'
import { loadRecentPages, RECENT_PAGES_MAX } from '../src/web/util/recent-pages.js'

const originalFetch = globalThis.fetch

afterEach(() => {
  globalThis.fetch = originalFetch

  resetSpellCheckerCache()
})

function makeManualTimer(): {
  adapter: TimerAdapter
  activeCount: () => number
  fireAll: () => void
} {
  let nextId = 1
  const pending = new Map<number, () => void>()
  return {
    adapter: {
      setTimeout: (fn) => {
        const id = nextId++
        pending.set(id, fn)
        return id as unknown as ReturnType<typeof globalThis.setTimeout>
      },
      clearTimeout: (id) => {
        pending.delete(id as unknown as number)
      }
    },
    activeCount: () => pending.size,
    fireAll: () => {
      const fns = [...pending.values()]
      pending.clear()
      for (const fn of fns) fn()
    }
  }
}

describe('composeAbortSignal', () => {
  it('propagates caller abort without aborting timeout signal', () => {
    const caller = new AbortController()
    const timeout = new AbortController()
    const { signal, cleanup } = composeAbortSignal(caller.signal, timeout.signal)
    expect(signal.aborted).toBe(false)
    caller.abort(new Error('user cancelled'))
    expect(signal.aborted).toBe(true)
    expect(timeout.signal.aborted).toBe(false)
    cleanup()
  })

  it('propagates timeout abort without aborting caller signal', () => {
    const caller = new AbortController()
    const timeout = new AbortController()
    const { signal, cleanup } = composeAbortSignal(caller.signal, timeout.signal)
    timeout.abort(new Error('timed out'))
    expect(signal.aborted).toBe(true)
    expect(caller.signal.aborted).toBe(false)
    cleanup()
  })
})

describe('readJsonLossless', () => {
  it('parses valid JSON and returns null on malformed JSON or aborted signal', async () => {
    const okRes = new Response(JSON.stringify({ ok: true }), { status: 200 })
    expect(await readJsonLossless(okRes)).toEqual({ ok: true })

    const badRes = new Response('not json', { status: 200 })
    expect(await readJsonLossless(badRes)).toBeNull()

    const aborted = new AbortController()
    aborted.abort()
    const untouched = new Response(JSON.stringify({ ok: true }), { status: 200 })
    expect(await readJsonLossless(untouched, aborted.signal)).toBeNull()
  })
})

describe('requestRaw', () => {
  it('keeps timeout active through body consumption and clears timer in finally', async () => {
    const timer = makeManualTimer()
    let resolveBody: (() => void) | undefined
    let cancelled = false
    globalThis.fetch = (async () => {
      return {
        ok: true,
        status: 200,
        headers: new Headers(),
        body: {
          cancel: async () => {
            cancelled = true
          }
        },
        text: () =>
          new Promise<string>((resolve) => {
            resolveBody = () => resolve('late-body')
          }),
        arrayBuffer: async () => new ArrayBuffer(0)
      } as unknown as Response
    }) as unknown as typeof fetch

    const promise = requestRaw('/api/slow', { timeoutMs: 50, timer: timer.adapter })
    // Yield so fetch resolves and body consumption starts.
    await Promise.resolve()
    await Promise.resolve()
    expect(timer.activeCount()).toBe(1)

    timer.fireAll()
    const result = await promise
    expect(result.response.status).toBe(200)
    expect(result.bodyError).toBeInstanceOf(ApiError)
    expect((result.bodyError as ApiError).code).toBe('timeout')
    expect((result.bodyError as ApiError).status).toBe(200)
    expect(timer.activeCount()).toBe(0)
    expect(cancelled).toBe(true)
    resolveBody?.()
  })

  it('rejects immediately when timeoutMs <= 0', async () => {
    await expect(requestRaw('/api/never', { timeoutMs: 0 })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'timeout',
      retryable: true
    })
  })
})

describe('requestJson', () => {
  it('serializes json option with content-type header and validates schema', async () => {
    let seenMethod = ''
    let seenContentType = ''
    let seenBody = ''
    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      seenMethod = init?.method ?? 'GET'
      seenContentType = new Headers(init?.headers).get('content-type') ?? ''
      seenBody = String(init?.body ?? '')
      return new Response(JSON.stringify({ id: 'abc', count: 3 }), {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })
    }) as unknown as typeof fetch

    const Schema = z.object({ id: z.string(), count: z.number() })
    const result = await requestJson('/api/items', {
      method: 'POST',
      json: { name: 'test' },
      schema: Schema
    })
    expect(result).toEqual({ id: 'abc', count: 3 })
    expect(seenMethod).toBe('POST')
    expect(seenContentType).toBe('application/json')
    expect(seenBody).toBe('{"name":"test"}')
  })

  it('retries GET once on 503 and succeeds', async () => {
    let calls = 0
    globalThis.fetch = (async () => {
      calls += 1
      if (calls === 1) return new Response('unavailable', { status: 503 })
      return new Response(JSON.stringify({ ok: true }), { status: 200 })
    }) as unknown as typeof fetch

    const data = await requestJson<{ ok: boolean }>('/api/flaky')
    expect(data).toEqual({ ok: true })
    expect(calls).toBe(2)
  })

  it('retries GET on network error up to maxAttempts', async () => {
    let calls = 0
    globalThis.fetch = (async () => {
      calls += 1
      throw new TypeError('connection reset')
    }) as unknown as typeof fetch

    await expect(requestJson('/api/down', { maxAttempts: 2 })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'network_error',
      retryable: true
    })
    expect(calls).toBe(2)
  })

  it('never retries mutations or caller aborts', async () => {
    let mutationCalls = 0
    globalThis.fetch = (async () => {
      mutationCalls += 1
      return new Response(JSON.stringify({ error: 'busy' }), { status: 503 })
    }) as unknown as typeof fetch

    await expect(
      requestJson('/api/mutate', { method: 'POST', json: { a: 1 } })
    ).rejects.toMatchObject({
      name: 'ApiError',
      status: 503
    })
    expect(mutationCalls).toBe(1)

    const controller = new AbortController()
    controller.abort()
    let abortCalls = 0
    globalThis.fetch = (async () => {
      abortCalls += 1
      return new Response('{}', { status: 200 })
    }) as unknown as typeof fetch

    await expect(requestJson('/api/aborted', { signal: controller.signal })).rejects.toThrow()
    expect(abortCalls).toBe(0)
  })

  it('throws invalid_response on malformed JSON or schema mismatch', async () => {
    globalThis.fetch = (async () =>
      new Response('<html>oops</html>', { status: 200 })) as unknown as typeof fetch
    await expect(requestJson('/api/html', { fallbackError: 'Bad data' })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response',
      status: 200
    })

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ wrong: true }), { status: 200 })) as unknown as typeof fetch
    await expect(
      requestJson('/api/wrong', { schema: z.object({ id: z.string() }) })
    ).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response',
      status: 200
    })
  })

  it('truncates oversized error bodies at 16,384 characters', async () => {
    const huge = 'x'.repeat(20_000)
    globalThis.fetch = (async () => new Response(huge, { status: 500 })) as unknown as typeof fetch
    try {
      await requestJson('/api/huge')
      expect.unreachable('should have thrown ApiError')
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError)
      expect((err as ApiError).rawBody?.length).toBe(16_384)
    }
  })

  it('handles 204 empty responses cleanly', async () => {
    globalThis.fetch = (async () => new Response(null, { status: 204 })) as unknown as typeof fetch
    expect(await requestJson<void>('/api/empty', { method: 'DELETE' })).toBeUndefined()
  })
})

describe('requestForm', () => {
  it('posts FormData without forcing content-type and never retries', async () => {
    let calls = 0
    let seenContentType: string | null = 'unset'
    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      calls += 1
      seenContentType = new Headers(init?.headers).get('content-type')
      return new Response('unavailable', { status: 503 })
    }) as unknown as typeof fetch

    const form = new FormData()
    form.append('file', new Blob(['hi']), 'hi.txt')
    await expect(requestForm('/api/upload', form)).rejects.toMatchObject({
      name: 'ApiError',
      status: 503
    })
    expect(calls).toBe(1)
    expect(seenContentType).toBeNull()
  })
})

describe('postBeaconJson', () => {
  it('sends keepalive POST and swallows failures', async () => {
    let seenKeepalive = false
    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      seenKeepalive = init?.keepalive === true
      throw new Error('offline')
    }) as unknown as typeof fetch

    await expect(postBeaconJson('/api/client-errors', { event: 'test' })).resolves.toBeUndefined()
    expect(seenKeepalive).toBe(true)
  })
})

describe('runBackup transport contract', () => {
  it('maps transport errors and unknown server reasons to write-failed', async () => {
    globalThis.fetch = (async () => {
      throw new TypeError('connection refused')
    }) as unknown as typeof fetch
    expect(await runBackup('daily')).toBe('write-failed')

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ reason: 'unexpected-code' }), {
        status: 500
      })) as unknown as typeof fetch
    expect(await runBackup('daily')).toBe('write-failed')

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ reason: 'insufficient-disk-space' }), {
        status: 507
      })) as unknown as typeof fetch
    expect(await runBackup('daily')).toBe('insufficient-disk-space')
  })
})

function samplePage(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    title: 'Sample',
    content: '',
    preview: '',
    pageType: 'rich',
    parentId: null,
    position: 0,
    createdAt: '2026-12-28T00:00:00.000Z',
    updatedAt: '2026-12-28T00:00:00.000Z',
    deletedAt: null,
    version: 1,
    icon: null,
    color: null,
    isTemplate: false,
    isSnippet: false,
    ...overrides
  }
}

function samplePageSummary(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  const { content: _content, ...summary } = samplePage(overrides)
  return summary
}

describe('P2-3 audit regression coverage', () => {
  it('preserves backlinkCount in PageSchema and listPages while rejecting non-positive versions', async () => {
    const valid = PageSchema.safeParse(samplePage({ backlinkCount: 7 }))
    expect(valid.success).toBe(true)
    if (valid.success) {
      expect(valid.data.backlinkCount).toBe(7)
    }

    expect(PageSchema.safeParse(samplePage({ version: 0 })).success).toBe(false)
    expect(PageSchema.safeParse(samplePage({ version: -1 })).success).toBe(false)
    expect(PageSchema.safeParse(samplePage({ version: 1.5 })).success).toBe(false)

    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          pages: [samplePageSummary({ backlinkCount: 4 })],
          total: 1
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch

    const result = await listPages(undefined)
    expect(result.pages[0]?.backlinkCount).toBe(4)
  })

  it('derives upload, multi-file import, and backup deadlines from backend workloads', () => {
    expect(UPLOAD_TIMEOUT_MS).toBeGreaterThan(DOCUMENT_PARSE_TIMEOUT_MS)
    expect(importTimeoutMs(1)).toBeGreaterThan(DOCUMENT_PARSE_TIMEOUT_MS)
    expect(importTimeoutMs(10)).toBeGreaterThan(importTimeoutMs(1))
    expect(importTimeoutMs(IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW)).toBeGreaterThanOrEqual(
      Math.ceil(IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW / IMPORT_PREPARE_CONCURRENCY) *
        DOCUMENT_PARSE_TIMEOUT_MS
    )
    expect(IMPORT_TIMEOUT_MS).toBe(importTimeoutMs(IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW))
    expect(BACKUP_TIMEOUT_MS).toBeGreaterThanOrEqual(120_000)
  })

  it('stops reading oversized error streams at MAX_ERROR_BODY_BYTES via ReadableStream', async () => {
    let chunksPulled = 0
    let cancelled = false
    const chunk = new Uint8Array(4096).fill(0x61) // 'a'
    const stream = new ReadableStream<Uint8Array>({
      pull(controller) {
        chunksPulled += 1
        if (chunksPulled > 100) {
          controller.close()
          return
        }
        controller.enqueue(chunk)
      },
      cancel() {
        cancelled = true
      }
    })

    globalThis.fetch = (async () =>
      new Response(stream, { status: 500 })) as unknown as typeof fetch

    try {
      await requestJson('/api/oversized-error')
      expect.unreachable('should have thrown ApiError')
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError)
      const apiErr = err as ApiError
      expect(apiErr.status).toBe(500)
      expect(apiErr.rawBody?.length).toBe(MAX_ERROR_BODY_BYTES)
    }
    expect(cancelled).toBe(true)
    expect(chunksPulled).toBeLessThanOrEqual(5)
  })

  it('preserves confirmed 409 conflict status even when response body reading fails', async () => {
    const id = '11111111-1111-4111-8111-111111111111'
    observeServerPage(PageSchema.parse(samplePage({ id, version: 2 })))

    const brokenStream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.error(new Error('socket reset mid-body'))
      }
    })
    globalThis.fetch = (async () =>
      new Response(brokenStream, { status: 409 })) as unknown as typeof fetch

    await expect(updatePage(id, { title: 'Edited' })).rejects.toBeInstanceOf(
      PageVersionConflictError
    )
  })

  it('preserves accepted 202 shutdown response even when server closes body stream', async () => {
    const brokenStream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.error(new Error('server closed connection during shutdown'))
      }
    })
    globalThis.fetch = (async () =>
      new Response(brokenStream, { status: 202 })) as unknown as typeof fetch

    const result = await requestShutdown('valid-token')
    expect(result).toEqual({ success: true })
  })

  it('preserves confirmed 200 status as invalid_response (never network_error) when body fails', async () => {
    const brokenStream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.error(new Error('truncated stream'))
      }
    })
    globalThis.fetch = (async () =>
      new Response(brokenStream, { status: 200 })) as unknown as typeof fetch

    await expect(requestJson('/api/broken-200', { retry: false })).rejects.toMatchObject({
      name: 'ApiError',
      status: 200,
      code: 'invalid_response'
    })
  })

  it('validates all Page-returning mutations with canonical schemas before observing versions', async () => {
    const id = '22222222-2222-4222-8222-222222222222'
    const invalidPayload = JSON.stringify({ page: samplePage({ id, version: 0 }) })
    globalThis.fetch = (async () =>
      new Response(invalidPayload, {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch

    await expect(createPage({ title: 'Bad' })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
    await expect(duplicatePage(id)).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    observeServerPage(PageSchema.parse(samplePage({ id, version: 1 })))
    await expect(updatePage(id, { title: 'Updated' })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          page: samplePage({ id, version: 0 }),
          originParentId: null,
          originSiblings: [],
          destinationParentId: null,
          destinationSiblings: []
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch
    await expect(movePage(id, { newParentId: null, newPosition: 0 })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          page: samplePage({ id, version: 0 }),
          conversion: { from: 'rich', to: 'markdown', lossy: false }
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch
    await expect(convertPage(id, 'markdown', 1)).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
  })

  it('parses restore unavailable detail and error fields independently', async () => {
    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ detail: 123, error: 'disk busy' }), {
        status: 503,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    expect(await fetchRestoreStatus()).toEqual({ kind: 'unavailable', detail: 'disk busy' })

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ detail: 'rebuilding', error: 42 }), {
        status: 503,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    expect(await fetchRestoreStatus()).toEqual({ kind: 'unavailable', detail: 'rebuilding' })

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ detail: null, error: null }), {
        status: 503,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    expect(await fetchRestoreStatus()).toEqual({ kind: 'unavailable', detail: 'http-503' })
  })

  it('loads spell-checker dictionaries through the shared HTTP transport', async () => {
    const seenUrls: string[] = []
    globalThis.fetch = (async (url: string | URL | Request) => {
      seenUrls.push(String(url))
      return new Response('dict-data', { status: 200 })
    }) as unknown as typeof fetch

    const checker = await loadSpellChecker([], () => ({
      correct: () => true,
      suggest: () => [],
      dictionary: () => {}
    }))
    expect(checker).not.toBeNull()
    expect(seenUrls).toEqual(['/dict/en.aff', '/dict/en.dic'])
  })
  it('bounds oversized binary (asBytes) error responses via ReadableStream', async () => {
    let chunksPulled = 0
    let cancelled = false
    const chunk = new Uint8Array(4096).fill(0x62) // 'b'
    const stream = new ReadableStream<Uint8Array>({
      pull(controller) {
        chunksPulled += 1
        if (chunksPulled > 100) {
          controller.close()
          return
        }
        controller.enqueue(chunk)
      },
      cancel() {
        cancelled = true
      }
    })

    globalThis.fetch = (async () =>
      new Response(stream, { status: 502 })) as unknown as typeof fetch

    const res = await requestRaw('/api/attachments/bad/download', { asBytes: true })
    expect(res.response.ok).toBe(false)
    expect(res.response.status).toBe(502)
    expect(res.text.length).toBe(MAX_ERROR_BODY_BYTES)
    expect(cancelled).toBe(true)
    expect(chunksPulled).toBeLessThanOrEqual(5)
  })

  it('scales previewImport deadline with file count and uses backup deadline for confirmImport and replace preset', async () => {
    const recordedDelays: number[] = []
    const origSetTimeout = globalThis.setTimeout
    globalThis.setTimeout = ((fn: () => void, ms?: number) => {
      if (typeof ms === 'number' && ms >= 10_000) recordedDelays.push(ms)
      return origSetTimeout(fn, 60_000)
    }) as unknown as typeof globalThis.setTimeout

    try {
      const files = Array.from({ length: 10 }, (_, i) => new File(['hello'], `doc-${i}.md`))
      globalThis.fetch = (async () =>
        new Response(
          JSON.stringify({
            previewId: '55555555-5555-4555-8555-555555555555',
            pages: [
              {
                title: 'doc-0',
                pageType: 'markdown',
                byteSize: 5,
                originalName: 'doc-0.md',
                mimeType: 'text/markdown',
                warnings: []
              }
            ]
          }),
          { status: 200, headers: { 'content-type': 'application/json' } }
        )) as unknown as typeof fetch
      await previewImport(files)
      expect(recordedDelays.at(-1)).toBe(importTimeoutMs(10))

      globalThis.fetch = (async () =>
        new Response(JSON.stringify({ pages: [], warnings: [] }), {
          status: 200,
          headers: { 'content-type': 'application/json' }
        })) as unknown as typeof fetch
      await confirmImport('prev-1')
      expect(recordedDelays.at(-1)).toBe(BACKUP_TIMEOUT_MS)

      globalThis.fetch = (async () =>
        new Response(
          JSON.stringify({
            tasks: [],
            events: [],
            preset: 'standard',
            mode: 'replace',
            created: 0
          }),
          { status: 200, headers: { 'content-type': 'application/json' } }
        )) as unknown as typeof fetch
      await applyPreset({ type: 'builtin', key: 'standard' }, 'replace')
      expect(recordedDelays.at(-1)).toBe(BACKUP_TIMEOUT_MS)
    } finally {
      globalThis.setTimeout = origSetTimeout
    }
  })

  it('preserves cancellation and zero retries on replace preset and import mutations', async () => {
    let calls = 0
    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      calls += 1
      if (init?.signal?.aborted) {
        throw new DOMException('aborted', 'AbortError')
      }
      return new Response(JSON.stringify({ error: 'busy' }), {
        status: 503,
        headers: { 'content-type': 'application/json' }
      })
    }) as unknown as typeof fetch

    await expect(
      applyPreset({ type: 'builtin', key: 'standard' }, 'replace')
    ).rejects.toBeInstanceOf(ApiError)
    expect(calls).toBe(1)

    const ac = new AbortController()
    ac.abort()
    await expect(
      applyPreset({ type: 'builtin', key: 'standard' }, 'replace', ac.signal)
    ).rejects.toMatchObject({
      name: 'AbortError'
    })
  })

  it('validates import responses with canonical PageSchema while preserving partial post-commit fallback', async () => {
    const validId = '33333333-3333-4333-8333-333333333333'
    const file = new File(['# hi'], 'note.md', { type: 'text/markdown' })

    // 1. Intentional partial post-commit fallback ({ id } only) is accepted.
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          page: { id: validId },
          attachment: { id: 'att-1', mimeType: 'text/markdown', byteSize: 4 },
          provenance: {
            pageId: validId,
            attachmentId: 'att-1',
            sourceKind: 'markdown',
            originalName: 'note.md'
          },
          warnings: [{ code: 'readback_missed', message: 'post-commit readback fallback' }]
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch
    const partial = await importFile(file, { intent: 'convert' })
    expect(partial.page).toEqual({ id: validId })

    // 2. Malformed full Page (version: 0) is rejected.
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          page: samplePage({ id: validId, version: 0 }),
          attachment: { id: 'att-1', mimeType: 'text/markdown', byteSize: 4 },
          provenance: null,
          warnings: []
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch
    await expect(importFile(file, { intent: 'convert' })).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    // 3. confirmImport rejects invalid Page entries.
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({ pages: [samplePage({ id: validId, version: 0 })], warnings: [] }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch
    await expect(confirmImport('prev-1')).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
  })

  it('validates trash list and restore responses with canonical Page schemas', async () => {
    const id = '44444444-4444-4444-8444-444444444444'

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ pages: [samplePageSummary({ id, version: 0 })], total: 1 }), {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    await expect(listTrashedPages()).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ page: samplePage({ id, version: 0 }) }), {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    await expect(restorePage(id)).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ page: samplePage({ id, version: 3, backlinkCount: 2 }) }), {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    const restored = await restorePage(id)
    expect(restored.version).toBe(3)
    expect(restored.backlinkCount).toBe(2)
  })
  it('normalizes unknown generic error codes to request_failed while preserving known ApiErrorCodes', async () => {
    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ code: 'rate_limited', error: 'slow down' }), {
        status: 429,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    await expect(requestJson('/api/known-code', { retry: false })).rejects.toMatchObject({
      name: 'ApiError',
      status: 429,
      code: 'rate_limited',
      message: 'slow down'
    })

    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ code: 'custom_unregistered_code', error: 'generic boom' }), {
        status: 500,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    await expect(requestJson('/api/unknown-code', { retry: false })).rejects.toMatchObject({
      name: 'ApiError',
      status: 500,
      code: 'request_failed',
      message: 'generic boom'
    })
  })

  it('routes debug-log flushes through requestRaw with keepalive and tracks consecutive HTTP failures', async () => {
    __resetDebugLogForTests()
    const seenInits: Array<{ url: string; keepalive?: boolean }> = []
    globalThis.fetch = (async (url: string | URL | Request, init?: RequestInit) => {
      seenInits.push({ url: String(url), keepalive: init?.keepalive })
      return new Response(JSON.stringify({ error: 'ingest unavailable' }), {
        status: 503,
        headers: { 'content-type': 'application/json' }
      })
    }) as unknown as typeof fetch

    try {
      setDebugLoggingEnabled(true)
      expect(isDebugLoggingEnabled()).toBe(true)

      // Trigger consecutive failed flushes (each batch of 25 events flushes immediately).
      for (let attempt = 0; attempt < DEBUG_LOG_MAX_CONSECUTIVE_FAILURES; attempt++) {
        for (let i = 0; i < 25; i++) {
          debugLog('navigation', 'nav_tab_opened', { pageId: `p-${attempt}-${i}` })
        }
        await Bun.sleep(10)
      }

      expect(seenInits.length).toBeGreaterThanOrEqual(DEBUG_LOG_MAX_CONSECUTIVE_FAILURES)
      expect(seenInits[0]?.url).toBe(CLIENT_DEBUG_EVENTS_PATH)
      expect(seenInits[0]?.keepalive).toBe(true)
      expect(isDebugLoggingEnabled()).toBe(false)
    } finally {
      __resetDebugLogForTests()
    }
  })

  it('rejects malformed BackupOverview payloads with ApiError', async () => {
    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ backups: 'not-an-array', settings: {}, due: [] }), {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch
    await expect(fetchBackups()).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })

    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          backups: [
            {
              slot: 'bogus-slot',
              filename: 'x.db',
              path: '/x.db',
              byteSize: 10,
              modifiedAt: null
            }
          ],
          settings: { slots: {} },
          due: [],
          filenames: {}
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )) as unknown as typeof fetch
    await expect(fetchBackups()).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
  })

  it('rejects malformed DesktopSettings responses on read and update endpoints', async () => {
    globalThis.fetch = (async () =>
      new Response(JSON.stringify({ closeBehavior: 'invalid-mode', rememberCloseChoice: 'yes' }), {
        status: 200,
        headers: { 'content-type': 'application/json' }
      })) as unknown as typeof fetch

    await expect(getDesktopSettings()).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
    await expect(updateCloseBehavior('minimize')).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
    await expect(updateRememberCloseChoice(true)).rejects.toMatchObject({
      name: 'ApiError',
      code: 'invalid_response'
    })
  })

  it('handles malformed and out-of-bounds payloads across all five preference stores', async () => {
    const store = new Map<string, string>()
    const mockLocalStorage = {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => void store.set(key, value),
      removeItem: (key: string) => void store.delete(key)
    }
    const prevWindow = globalThis.window
    Object.defineProperty(globalThis, 'window', {
      value: { localStorage: mockLocalStorage },
      configurable: true,
      writable: true
    })

    try {
      // 1. editor-preferences.ts (corrupt JSON + malformed fields + word normalization)
      store.set(
        'rtwiki.editor.preferences.v1',
        JSON.stringify({
          wordWrap: 'not-bool',
          spellCheck: 123,
          personalWords: ['  hello   world  ', '', 42, 'x'.repeat(80), 'valid']
        })
      )
      const editorMod = await import(
        `../src/web/features/workspace/editor-preferences.js?audit=${Date.now()}`
      )
      expect(editorMod.loadEditorPreferences()).toEqual({
        wordWrap: true,
        spellCheck: true,
        personalWords: ['hello world', 'valid']
      })

      // 2. layout-preferences.ts (corrupt JSON + out-of-range widths + invalid enums)
      store.set(LAYOUT_PREFS_KEY, '{corrupt json')
      expect(loadLayoutPreferences()).toEqual(defaultLayoutPreferences())

      store.set(
        LAYOUT_PREFS_KEY,
        JSON.stringify({
          treeWidth: 99_999,
          rightSidebarWidth: -50,
          treeCollapsed: 'nope',
          themePreset: 'unknown-theme',
          treeDensity: 'huge',
          treeSort: 'random'
        })
      )
      const layout = loadLayoutPreferences()
      expect(layout.treeWidth).toBe(LAYOUT.treePaneMaxWidth)
      expect(layout.rightSidebarWidth).toBe(LAYOUT.rightSidebarMinWidth)
      expect(layout.treeCollapsed).toBe(false)
      expect(layout.themePreset).toBe('catppuccin')
      expect(layout.treeDensity).toBe('relaxed')
      expect(layout.treeSort).toBe('manual')
      saveLayoutPreferences({ ...layout, treeDensity: 'dense' })
      expect(loadLayoutPreferences().treeDensity).toBe('dense')
      expect(resetLayoutPreferences()).toEqual(defaultLayoutPreferences())

      // 3. scheduler-preferences.ts (corrupt JSON + invalid times + valid round-trip)
      store.set(SCHEDULER_PREFS_KEY, '{bad')
      expect(loadSchedulerPreferences()).toEqual(defaultSchedulerPreferences())

      store.set(
        SCHEDULER_PREFS_KEY,
        JSON.stringify({
          inAppEnabled: 'yes',
          browserEnabled: 1,
          quietStart: '99:99',
          quietEnd: 'invalid'
        })
      )
      expect(loadSchedulerPreferences()).toEqual(defaultSchedulerPreferences())
      saveSchedulerPreferences({
        inAppEnabled: false,
        browserEnabled: true,
        quietStart: '22:00',
        quietEnd: '07:30'
      })
      expect(loadSchedulerPreferences()).toEqual({
        inAppEnabled: false,
        browserEnabled: true,
        quietStart: '22:00',
        quietEnd: '07:30'
      })

      // 4. workspace-session.ts (corrupt JSON + foreign version + non-UUID filtering)
      expect(parseWorkspaceSession('{bad')).toBeNull()
      expect(parseWorkspaceSession(JSON.stringify({ version: 999 }))).toBeNull()
      const validUuid = '66666666-6666-4666-8666-666666666666'
      const session = parseWorkspaceSession(
        JSON.stringify({
          version: WORKSPACE_SESSION_VERSION,
          openPageIds: [validUuid, 'not-a-uuid', 42],
          activePageId: 'not-a-uuid',
          expandedTreeIds: [null, validUuid]
        })
      )
      expect(session).toEqual({
        version: WORKSPACE_SESSION_VERSION,
        openPageIds: [validUuid],
        activePageId: null,
        expandedTreeIds: [validUuid]
      })

      // 5. recent-pages.ts (corrupt JSON + non-array + mixed invalid/valid + cap)
      store.set('rtwiki.recent-pages', '{bad')
      expect(loadRecentPages()).toEqual([])
      store.set('rtwiki.recent-pages', JSON.stringify({ not: 'an-array' }))
      expect(loadRecentPages()).toEqual([])

      const mixed = [
        { id: 123, openedAt: 10 },
        { id: 'bad-ts', openedAt: 'now' },
        ...Array.from({ length: RECENT_PAGES_MAX + 5 }, (_, i) => ({
          id: `page-${i}`,
          openedAt: 1000 + i
        }))
      ]
      store.set('rtwiki.recent-pages', JSON.stringify(mixed))
      const recents = loadRecentPages()
      expect(recents).toHaveLength(RECENT_PAGES_MAX)
      expect(recents[0]?.id).toBe(`page-${RECENT_PAGES_MAX + 4}`)
    } finally {
      Object.defineProperty(globalThis, 'window', {
        value: prevWindow,
        configurable: true,
        writable: true
      })
    }
  })
})
