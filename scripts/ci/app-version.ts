/**
 * Single source for the application version used in CI ZIP and artifact names.
 *
 * `src-tauri/tauri.conf.json` is the packaging manifest, so its `version` is
 * the value the workflows read. A release bump that updated only one place
 * would ship an artifact named after a stale version, so this script fails
 * unless every declaration agrees: `package.json`, `src-tauri/tauri.conf.json`,
 * `src-tauri/Cargo.toml`, and that Rust derives `APP_VERSION` from
 * `env!("CARGO_PKG_VERSION")` with no duplicate TS `APP_VERSION` literal.
 *
 * Usage:
 *   bun scripts/ci/app-version.ts                  # verify and print
 *   bun scripts/ci/app-version.ts --github-output  # also append version=<v> to $GITHUB_OUTPUT
 */
import { appendFileSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { parse as parseToml } from 'smol-toml'

const repoRoot = join(import.meta.dir, '..', '..')

/** Rust must derive `APP_VERSION` from Cargo.toml rather than repeating a literal. */
const RUST_ENV_APP_VERSION_PATTERN = /^pub const APP_VERSION: &str = env!\("CARGO_PKG_VERSION"\);$/m
/** Shared TS constants must not re-introduce a duplicate `APP_VERSION` literal. */
const SHARED_APP_VERSION_PATTERN = /\bAPP_VERSION\b/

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

function assertRustSingleSource(): void {
  const rustConstants = readFileSync(
    join(repoRoot, 'src-tauri', 'src', 'core', 'config', 'constants.rs'),
    'utf8'
  )
  if (!RUST_ENV_APP_VERSION_PATTERN.test(rustConstants)) {
    console.error(
      'src-tauri/src/core/config/constants.rs must declare `pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");`'
    )
    process.exit(1)
  }
  const sharedConstants = readFileSync(
    join(repoRoot, 'src', 'shared', 'constants', 'index.ts'),
    'utf8'
  )
  if (SHARED_APP_VERSION_PATTERN.test(sharedConstants)) {
    console.error('src/shared/constants/index.ts must not define a duplicate APP_VERSION literal')
    process.exit(1)
  }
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
  ['src-tauri/Cargo.toml', requireVersion('src-tauri/Cargo.toml', readCargoVersion())]
] as const

assertRustSingleSource()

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
