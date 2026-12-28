import { describe, expect, it } from 'bun:test'
import React from 'react'
import { indexAssetFromHtml, isNewerBuild } from '../src/web/features/workspace/build-update.js'
import { useBuildUpdate } from '../src/web/features/workspace/use-build-update.js'

function BuildUpdateHarness({ onObserved }: { onObserved: (value: boolean) => void }): JSX.Element {
  onObserved(useBuildUpdate())
  return React.createElement('div')
}

const SERVED =
  '<!doctype html><html><head><script type="module" crossorigin src="/assets/index-ABC123.js"></script></head></html>'

describe('build update detection', () => {
  it('finds the hashed entry asset in a served index document', () => {
    expect(indexAssetFromHtml(SERVED)).toBe('/assets/index-ABC123.js')
  })

  it('normalizes absolute and relative script sources to the same path', () => {
    const absolute = SERVED.replace(
      '/assets/index-ABC123.js',
      'http://127.0.0.1:8080/assets/index-ABC123.js'
    )
    expect(indexAssetFromHtml(absolute)).toBe('/assets/index-ABC123.js')
  })

  it('reports an update when the served hash differs from the running one', () => {
    expect(isNewerBuild('/assets/index-OLD999.js', SERVED)).toBe(true)
  })

  it('reports no update when the running build is the served one', () => {
    expect(isNewerBuild('/assets/index-ABC123.js', SERVED)).toBe(false)
  })

  it('never reports an update from the dev server (no hashed entry asset)', () => {
    const dev = '<script type="module" src="/src/main.tsx"></script>'
    expect(indexAssetFromHtml(dev)).toBeNull()
    expect(isNewerBuild('/assets/index-ABC123.js', dev)).toBe(false)
  })
})

describe('useBuildUpdate native gating (Item 10(b))', () => {
  it('disables build-update polling in native Tauri mode and preserves it in browser mode', async () => {
    const { sharedDom } = await import('./utils/dom-harness.js')
    const dom = sharedDom()
    const globals = globalThis as unknown as Record<string, unknown>
    const realActEnv = globals.IS_REACT_ACT_ENVIRONMENT
    const realFetch = globalThis.fetch
    const realIsTauri = globals.isTauri

    globals.IS_REACT_ACT_ENVIRONMENT = true
    const { createRoot } = await import('react-dom/client')

    const script = dom.window.document.createElement('script')
    script.setAttribute('type', 'module')
    script.setAttribute('src', '/assets/index-OLD999.js')
    dom.window.document.head.appendChild(script)

    let fetchCount = 0
    globalThis.fetch = (async () => {
      fetchCount += 1
      return new Response(SERVED, { status: 200, headers: { 'Content-Type': 'text/html' } })
    }) as unknown as typeof fetch

    let observed = false
    const recordObserved = (value: boolean): void => {
      observed = value
    }

    try {
      // 1. Native desktop mode: polling must be completely disabled.
      globals.isTauri = true
      const nativeContainer = dom.window.document.createElement('div')
      const nativeRoot = createRoot(nativeContainer)
      await React.act(async () => {
        nativeRoot.render(React.createElement(BuildUpdateHarness, { onObserved: recordObserved }))
      })
      await React.act(async () => {
        dom.window.dispatchEvent(new dom.window.Event('focus'))
        await Promise.resolve()
      })
      expect(fetchCount).toBe(0)
      expect(observed).toBe(false)
      await React.act(async () => {
        nativeRoot.unmount()
      })

      // 2. Browser mode: focus triggers build-update check and detects newer build.
      delete globals.isTauri
      const browserContainer = dom.window.document.createElement('div')
      const browserRoot = createRoot(browserContainer)
      await React.act(async () => {
        browserRoot.render(React.createElement(BuildUpdateHarness, { onObserved: recordObserved }))
      })
      await React.act(async () => {
        dom.window.dispatchEvent(new dom.window.Event('focus'))
        await new Promise((r) => setTimeout(r, 10))
      })
      expect(fetchCount).toBe(1)
      expect(observed).toBe(true)
      await React.act(async () => {
        browserRoot.unmount()
      })
    } finally {
      script.remove()
      globalThis.fetch = realFetch
      globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
      if (realIsTauri === undefined) {
        delete globals.isTauri
      } else {
        globals.isTauri = realIsTauri
      }
    }
  })
})
