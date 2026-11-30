import { existsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'

/**
 * Dedicated build for the isolated Render Note frame runtime.
 *
 * It is a standalone IIFE containing React, react-dom/client and both JSX
 * runtimes, written to `public/render-frame-runtime.js`. Vite serves `public/`
 * in dev and copies it into `build/web/` in production, so the same local,
 * same-origin asset works in both modes and ships inside the portable app.
 * No CDN, no worker, no separate WASM file.
 */

function findRepoRoot(start: string): string {
  let dir = start
  while (true) {
    if (existsSync(resolve(dir, 'package.json'))) return dir
    const parent = dirname(dir)
    if (parent === dir) break
    dir = parent
  }
  return start
}

const repoRoot = findRepoRoot(dirname(fileURLToPath(import.meta.url)))

export default defineConfig({
  // This build WRITES into public/; it must not also try to copy public/ into
  // itself (Vite warns when outDir and publicDir are the same folder).
  publicDir: false,
  define: {
    'process.env.NODE_ENV': JSON.stringify('production')
  },
  build: {
    outDir: resolve(repoRoot, 'public'),
    emptyOutDir: false,
    target: 'es2022',
    lib: {
      entry: resolve(repoRoot, 'src/web/features/render-note/frame-runtime.ts'),
      formats: ['iife'],
      name: 'RTWikiRenderFrame',
      fileName: () => 'render-frame-runtime.js'
    }
  }
})
