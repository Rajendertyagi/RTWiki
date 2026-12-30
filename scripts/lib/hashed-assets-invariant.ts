/**
 * Build-time invariant backing `src-tauri/src/http/static_assets/serving.rs`:
 * every file under `build/web/assets/` must be a Vite-emitted content-hashed
 * asset so the Rust server can safely serve `assets/*` with
 * `Cache-Control: public, max-age=31536000, immutable` without filename
 * heuristics.
 */
import { existsSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'

export interface HashedOutputPatterns {
  entryFileNames?: unknown
  chunkFileNames?: unknown
  assetFileNames?: unknown
}

function collectFilesRecursive(dir: string): string[] {
  if (!existsSync(dir)) return []
  const out: string[] = []
  for (const entry of readdirSync(dir).sort()) {
    const full = join(dir, entry)
    const st = statSync(full)
    if (st.isDirectory()) {
      out.push(...collectFilesRecursive(full))
    } else if (st.isFile()) {
      out.push(full)
    }
  }
  return out
}

/** Rejects `public/assets` so unhashed static files can never enter `build/web/assets/`. */
export function assertPublicHasNoAssetsDir(publicDir: string): void {
  const forbidden = join(publicDir, 'assets')
  if (existsSync(forbidden)) {
    throw new Error(
      `Hashed-assets build invariant violated: "${forbidden}" must not exist; place unhashed static files outside public/assets/.`
    )
  }
}

/** Verifies Vite's output patterns explicitly include `[hash]` under `assets/`. */
export function assertHashedOutputPatterns(output: HashedOutputPatterns): void {
  const entries: Array<[keyof HashedOutputPatterns, unknown]> = [
    ['entryFileNames', output.entryFileNames],
    ['chunkFileNames', output.chunkFileNames],
    ['assetFileNames', output.assetFileNames]
  ]
  for (const [field, value] of entries) {
    if (typeof value !== 'string' || !value.startsWith('assets/') || !value.includes('[hash]')) {
      throw new Error(
        `Hashed-assets build invariant violated: output.${field} must be a string starting with "assets/" containing "[hash]" (got ${JSON.stringify(value)}).`
      )
    }
  }
}

/**
 * Verifies every file present on disk under `outDir/assets/` belongs to the
 * exact set of hashed files emitted by Vite during the build.
 */
export function assertAssetsDirMatchesEmitted(
  outDir: string,
  emittedAssetPaths: ReadonlySet<string>
): void {
  const assetsDir = join(outDir, 'assets')
  if (!existsSync(assetsDir)) {
    throw new Error(`Hashed-assets build invariant violated: missing "${assetsDir}".`)
  }
  const diskFiles = collectFilesRecursive(assetsDir).map((full) =>
    relative(outDir, full).replace(/\\/g, '/')
  )
  if (diskFiles.length === 0) {
    throw new Error(`Hashed-assets build invariant violated: "${assetsDir}" is empty.`)
  }
  const unexpected = diskFiles.filter((rel) => !emittedAssetPaths.has(rel))
  if (unexpected.length > 0) {
    throw new Error(
      `Hashed-assets build invariant violated: non-Vite file(s) found under build/web/assets/: ${unexpected.join(', ')}`
    )
  }
}
