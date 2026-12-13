import { expect, test } from '@playwright/test'

/**
 * Render Note compiler worker CSP (ADR-048 keeps the worker pipeline).
 *
 * The main app sends no CSP header (ADR-046). oxbox compiles JSX via
 * WebAssembly in a dedicated same-origin worker whose HTTP response carries
 * a narrow CSP granting `wasm-unsafe-eval` only for that worker. This test
 * fails if the worker is blocked by CSP or if the narrow grant leaks onto
 * the main document.
 */

test.describe('Render Note compiler CSP', () => {
  test('compiler worker response has narrow wasm CSP and main app sends none', async ({
    page,
    request
  }) => {
    const workerResponse = await request.get('/render-compiler-worker.js')
    expect(workerResponse.status()).toBe(200)
    const workerCsp = workerResponse.headers()['content-security-policy'] ?? ''
    expect(workerCsp).toContain("script-src 'self' 'wasm-unsafe-eval'")
    expect(workerCsp).toContain("default-src 'none'")
    expect(workerCsp).not.toContain("'unsafe-inline'")

    await page.goto('/')
    const docResponse = await request.get('/')
    expect(docResponse.headers()['content-security-policy']).toBeUndefined()
  })

  test('compiles JSX in the dedicated worker', async ({ page }) => {
    await page.goto('/')
    await page.waitForLoadState('domcontentloaded')

    const result = await page.evaluate(async () => {
      return await new Promise<{ ok: boolean; code?: string; error?: string }>((resolve) => {
        const worker = new Worker('/render-compiler-worker.js', { type: 'module' })
        const timeout = setTimeout(() => {
          worker.terminate()
          resolve({ ok: false, error: 'timeout' })
        }, 15000)
        worker.onmessage = (event: MessageEvent) => {
          clearTimeout(timeout)
          worker.terminate()
          resolve(event.data as { ok: boolean; code?: string; error?: string })
        }
        worker.onerror = () => {
          clearTimeout(timeout)
          worker.terminate()
          resolve({ ok: false, error: 'worker-error' })
        }
        worker.postMessage({
          id: 1,
          source:
            'export default function Note(){ return <div data-testid="render-ok">Hello</div>; }',
          mode: 'component',
          language: 'jsx'
        })
      })
    })

    expect(result.ok).toBe(true)
    expect(result.code).toContain('__rtwikiRender.mountComponent')
    expect(result.code).toContain('__rtwikiModules["react/jsx-runtime"]')
  })
})
