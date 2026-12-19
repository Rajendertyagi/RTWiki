import { existsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'

/**
 * Walk up from `start` to the directory that owns `package.json` (the repo
 * root). Shared by the build scripts and the Vite configs, which previously
 * each carried a copy of this walk.
 *
 * The `start` argument is explicit because Vite bundles its config into
 * `node_modules/.vite-temp` at load time, so `import.meta.url` inside a
 * config (or in this helper, once bundled into it) does not point at the
 * repository root. Callers pass `dirname(fileURLToPath(import.meta.url))`
 * from their own file and let the walk find the root regardless of where
 * the bundle was staged.
 *
 * This is deliberately not the backend's executable-relative runtime path
 * resolution (`src-tauri/src/core/config`): that resolves runtime paths beside
 * the executable, a different layer with different rules.
 */
export function findRepoRoot(start: string): string {
  let dir = start
  while (true) {
    if (existsSync(resolve(dir, 'package.json'))) return dir
    const parent = dirname(dir)
    if (parent === dir) break
    dir = parent
  }
  return start
}
