/**
 * Single source for the application version used in CI ZIP and artifact names.
 *
 * `src-tauri/tauri.conf.json` is the packaging manifest, so its `version` is
 * the value the workflows read. A release bump that updated only one place
 * would ship an artifact named after a stale version, so this script fails
 * unless every declaration agrees: `package.json`, `src-tauri/tauri.conf.json`,
 * `src-tauri/Cargo.toml`, and the two runtime `APP_VERSION` constants in
 * `src/shared/constants/index.ts` and `src-tauri/src/core/config/constants.rs`.
 *
 * Usage:
 *   bun scripts/ci/app-version.ts                  # verify and print
 *   bun scripts/ci/app-version.ts --github-output  # also append version=<v> to $GITHUB_OUTPUT
 */
import { appendFileSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { parse as parseToml } from 'smol-toml'

const repoRoot = join(import.meta.dir, '..', '..')

/** `export const APP_VERSION = '0.1.0' as const` in the shared constants. */
const SHARED_APP_VERSION_PATTERN = /^export const APP_VERSION = '([^']+)' as const$/m
/** `pub const APP_VERSION: &str = "0.1.0";` in the Rust config constants. */
const RUST_APP_VERSION_PATTERN = /^pub const APP_VERSION: &str = "([^"]+)";$/m

function readJsonVersion(relativePath: string): unknown {
  const parsed = JSON.parse(readFileSync(join(repoRoot, relativePath), 'utf8')) as {
    version?: unknown
  }
  return parsed.version
}

function readCargoVersion(): unknown {
  const parsed = parseToml(readFileSync(join(repoRoot, 'src-tauri', 'Cargo.toml'), 'utf8')) as {
    package?: { version?: unknown }
  }
  return parsed.package?.version
}

/**
 * Read the version from a source-file declaration, matched by an anchored
 * pattern whose first capture group is the version literal.
 *
 * A missing match is a hard failure, never a skip: a renamed or reshaped
 * declaration must fail the check instead of silently dropping that source
 * from the comparison.
 */
function readPatternVersion(relativePath: string, pattern: RegExp): string {
  const match = pattern.exec(readFileSync(join(repoRoot, relativePath), 'utf8'))
  const value = match?.[1]
  if (!value) {
    console.error(`Could not find the APP_VERSION declaration in ${relativePath}`)
    process.exit(1)
  }
  return value
}

/** Narrow to a non-empty string, failing the run (and CI step) otherwise. */
function requireVersion(file: string, value: unknown): string {
  if (typeof value !== 'string' || value.length === 0) {
    console.error(`Missing string "version" in ${file}`)
    process.exit(1)
  }
  return value
}

const versions = [
  ['package.json', requireVersion('package.json', readJsonVersion('package.json'))],
  [
    'src-tauri/tauri.conf.json',
    requireVersion('src-tauri/tauri.conf.json', readJsonVersion('src-tauri/tauri.conf.json'))
  ],
  ['src-tauri/Cargo.toml', requireVersion('src-tauri/Cargo.toml', readCargoVersion())],
  [
    'src/shared/constants/index.ts',
    readPatternVersion('src/shared/constants/index.ts', SHARED_APP_VERSION_PATTERN)
  ],
  [
    'src-tauri/src/core/config/constants.rs',
    readPatternVersion('src-tauri/src/core/config/constants.rs', RUST_APP_VERSION_PATTERN)
  ]
] as const

const version = versions[1][1]
const mismatched = versions.filter(([, value]) => value !== version)
if (mismatched.length > 0) {
  const found = versions.map(([file, value]) => `${file}=${value}`).join(', ')
  console.error(`Version mismatch (expected ${version} from tauri.conf.json): ${found}`)
  process.exit(1)
}

if (process.argv.includes('--github-output')) {
  const output = process.env.GITHUB_OUTPUT
  if (!output) {
    console.error('--github-output requires the GITHUB_OUTPUT environment variable')
    process.exit(1)
  }
  appendFileSync(output, `version=${version}\n`)
}

console.log(`App version ${version} is consistent: ${versions.map(([file]) => file).join(', ')}`)
