/*
 * biome-ignore-all lint/correctness/noNodejsModules: this config runs in Node,
 * not the browser. Node built-ins resolve the repo root deterministically, the
 * same way vite.render-frame.config.ts does.
 */
import { existsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'

/**
 * Dedicated build for the Render Note compiler worker.
 *
 * The worker runs oxbox (WASM) off the main thread. It is served as a same-origin
 * script with a narrow CSP that grants `wasm-unsafe-eval`, so the app-wide CSP
 * does not need to change. Output goes to `public/` like the frame runtime.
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
  publicDir: false,
  define: {
    'process.env.NODE_ENV': JSON.stringify('production')
  },
  build: {
    outDir: resolve(repoRoot, 'public'),
    emptyOutDir: false,
    target: 'es2022',
    rollupOptions: {
      input: resolve(repoRoot, 'src/web/features/render-note/compiler-worker.ts'),
      output: {
        format: 'es',
        entryFileNames: 'render-compiler-worker.js'
      }
    }
  }
})
