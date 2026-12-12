import { existsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'

/**
 * Builds the dedicated Render Note compiler worker into `public/`.
 *
 * Run before `vite build` (which copies public/ into build/web/) and before the
 * dev server (which serves public/ directly). The output is a generated asset,
 * not a source file, and is gitignored.
 *
 * The standalone Render Note frame runtime this script used to build was
 * retired by ADR-048: compiled JSX now mounts in the main app, so only the
 * compiler worker remains as a separate build.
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

await build({ configFile: resolve(repoRoot, 'vite.render-compiler-worker.config.ts') })

const output = resolve(repoRoot, 'public', 'render-compiler-worker.js')
if (!existsSync(output)) {
  throw new Error('Render compiler worker build did not produce render-compiler-worker.js')
}
console.log('Built public/render-compiler-worker.js')
