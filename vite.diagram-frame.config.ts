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
 * Dedicated build for the sandboxed-preview diagram runtime (E5, ADR-041).
 *
 * A standalone IIFE written to `public/diagram-runtime.js`, mirroring the
 * Render Note frame runtime build. The preview bootstrap inlines this
 * artifact (via the generated `diagram-runtime-source.ts`), so it must be a
 * single self-contained file with no chunk URLs the frame could never load
 * under either preview CSP. Mermaid is deliberately not bundled (measured
 * 5.3 MB raw with it — see diagram-frame-runtime.ts).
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
    lib: {
      entry: resolve(repoRoot, 'src/web/features/html/diagram-frame-runtime.ts'),
      formats: ['iife'],
      name: 'RTWikiDiagramFrame',
      fileName: () => 'diagram-runtime.js'
    },
    rollupOptions: {
      output: {
        // Single-file IIFE: the frame runtime is inlined into the preview
        // bootstrap, so no chunk URLs may be emitted.
        inlineDynamicImports: true
      }
    }
  }
})
