import { existsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'

/**
 * Builds the standalone Render Note frame runtime and compiler worker into
 * `public/`.
 *
 * Run before `vite build` (which copies public/ into build/web/) and before the
 * dev server (which serves public/ directly). The outputs are generated assets,
 * not source files, and are gitignored.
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

await build({ configFile: resolve(repoRoot, 'vite.render-frame.config.ts') })
await build({ configFile: resolve(repoRoot, 'vite.render-compiler-worker.config.ts') })

for (const name of ['render-frame-runtime.js', 'render-compiler-worker.js']) {
  const output = resolve(repoRoot, 'public', name)
  if (!existsSync(output)) {
    throw new Error(`Render frame build did not produce ${name}`)
  }
  console.log(`Built public/${name}`)
}
