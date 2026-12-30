import { afterEach, describe, expect, test } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  assertAssetsDirMatchesEmitted,
  assertHashedOutputPatterns,
  assertPublicHasNoAssetsDir
} from '../scripts/lib/hashed-assets-invariant.js'

const tempDirs: string[] = []

function makeTempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), 'rtwiki-hashed-assets-'))
  tempDirs.push(dir)
  return dir
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) rmSync(dir, { recursive: true, force: true })
  }
})

describe('hashed-assets build invariant', () => {
  test('allows public directory without an assets subdirectory', () => {
    const publicDir = makeTempDir()
    mkdirSync(join(publicDir, 'dict'), { recursive: true })
    writeFileSync(join(publicDir, 'render-compiler-worker.js'), '// worker')
    expect(() => assertPublicHasNoAssetsDir(publicDir)).not.toThrow()
  })

  test('rejects public/assets directory so unhashed files cannot enter build/web/assets/', () => {
    const publicDir = join(makeTempDir(), 'public')
    mkdirSync(join(publicDir, 'assets'), { recursive: true })
    writeFileSync(join(publicDir, 'assets', 'config.js'), 'window.cfg = {}')
    expect(() => assertPublicHasNoAssetsDir(publicDir)).toThrow(/public[\\/]assets.*must not exist/)
  })

  test('validates Vite output patterns include assets/ prefix and [hash]', () => {
    expect(() =>
      assertHashedOutputPatterns({
        entryFileNames: 'assets/[name]-[hash].js',
        chunkFileNames: 'assets/[name]-[hash].js',
        assetFileNames: 'assets/[name]-[hash][extname]'
      })
    ).not.toThrow()

    expect(() =>
      assertHashedOutputPatterns({
        entryFileNames: 'assets/[name].js',
        chunkFileNames: 'assets/[name]-[hash].js',
        assetFileNames: 'assets/[name]-[hash][extname]'
      })
    ).toThrow(/output\.entryFileNames/)

    expect(() =>
      assertHashedOutputPatterns({
        entryFileNames: 'assets/[name]-[hash].js',
        chunkFileNames: '[name]-[hash].js',
        assetFileNames: 'assets/[name]-[hash][extname]'
      })
    ).toThrow(/output\.chunkFileNames/)
  })

  test('accepts assets/ directory containing only Vite-emitted files and rejects extras', () => {
    const outDir = makeTempDir()
    const assetsDir = join(outDir, 'assets')
    mkdirSync(assetsDir, { recursive: true })
    writeFileSync(join(assetsDir, 'index-abcdefgh.js'), 'export {}')
    writeFileSync(join(assetsDir, 'style-12345678.css'), 'body{}')

    const emitted = new Set(['assets/index-abcdefgh.js', 'assets/style-12345678.css'])
    expect(() => assertAssetsDirMatchesEmitted(outDir, emitted)).not.toThrow()

    writeFileSync(join(assetsDir, 'config.js'), 'window.cfg = {}')
    expect(() => assertAssetsDirMatchesEmitted(outDir, emitted)).toThrow(
      /non-Vite file\(s\).*assets\/config\.js/
    )
  })
})
