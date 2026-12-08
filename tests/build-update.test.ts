import { describe, expect, it } from 'bun:test'
import { indexAssetFromHtml, isNewerBuild } from '../src/web/features/workspace/build-update.js'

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
