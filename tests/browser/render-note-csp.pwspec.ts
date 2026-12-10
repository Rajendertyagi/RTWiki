import { expect, test } from '@playwright/test'

/**
 * F1 regression: Render Note compilation must work under the real shipped CSP.
 *
 * The app-wide CSP intentionally omits `wasm-unsafe-eval`. oxbox compiles JSX
 * via WebAssembly, so compilation runs in a dedicated same-origin worker whose
 * HTTP response carries a narrow CSP granting `wasm-unsafe-eval` only for that
 * worker. This test fails if the worker is blocked by CSP or if the app-wide
 * CSP is widened.
 */

test.describe('Render Note compiler CSP', () => {
  test('compiler worker response has narrow wasm CSP and app CSP stays strict', async ({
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
    const appCsp = await page.evaluate(() => {
      const meta = document.querySelector('meta[http-equiv="Content-Security-Policy"]')
      return meta?.getAttribute('content') ?? ''
    })
    // The app CSP is delivered as a response header by secureHeaders; the meta
    // tag may be absent. Check the document response header via request too.
    const docResponse = await request.get('/')
    const docCsp = docResponse.headers()['content-security-policy'] ?? ''
    expect(docCsp).toContain("script-src 'self'")
    expect(docCsp).not.toContain('wasm-unsafe-eval')
    expect(docCsp).not.toContain("'unsafe-eval'")
    // Sanity: appCsp from meta is either empty or also strict.
    if (appCsp.length > 0) {
      expect(appCsp).not.toContain('wasm-unsafe-eval')
    }
  })

  test('compiles JSX in the dedicated worker under the real app CSP', async ({ page }) => {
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
          mode: 'component'
        })
      })
    })

    expect(result.ok).toBe(true)
    expect(result.code).toContain('__rtwikiRender.mountComponent')
    expect(result.code).toContain('__rtwikiModules["react/jsx-runtime"]')
  })
})
