import { afterEach, describe, expect, it } from 'bun:test'
import { z } from 'zod'
import { runBackup } from '../src/web/services/backup-management-api.js'
import {
  ApiError,
  composeAbortSignal,
  postBeaconJson,
  readJsonLossless,
  requestForm,
  requestJson,
  requestRaw,
  type TimerAdapter
} from '../src/web/services/http.js'

const originalFetch = globalThis.fetch

afterEach(() => {
  globalThis.fetch = originalFetch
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
    await expect(promise).rejects.toThrow(ApiError)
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
