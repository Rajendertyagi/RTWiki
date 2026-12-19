/**
 * Starts RTWiki for the browser test suite, against a throwaway data directory.
 *
 * ## Why this exists
 *
 * The Playwright `webServer` used to run `src/server/index.ts` with no data
 * directory override, so the server under test used the **real** `data/`
 * directory — the user's own `rtwiki.sqlite`. Every run created pages and never
 * removed them.
 *
 * That is not a tidiness problem, it is a correctness problem. The page tree
 * virtualises (`wb-tree-host.ts`), so a freshly seeded page eventually lands
 * outside the rendered window and any spec that looks it up in the tree or on the
 * dashboard times out — and the failures look like product bugs. The development
 * database accumulated several thousand such pages, and the suite's results
 * depended on how many runs had come before.
 *
 * A clean directory per run makes the suite reproducible and stops it writing to
 * the real database. It does **not** delete the pages already there: that is the
 * user's data and clearing it is a separate, deliberate act.
 *
 * Logs still go to the real `logs/` directory, because a failing run's log is
 * exactly what is wanted afterwards. The logger is resolved before the data
 * directory is substituted.
 *
 * ## Rust mode
 *
 * `playwright.config.ts` selects the server with `RTWIKI_BROWSER_TEST_SERVER`:
 * `bun` (default) runs the same-suite-against-Bun path below unchanged; `rust`
 * runs `serve-browser-tests.ts rust <dataDir> <port>`, which stages the packaged
 * Tauri shell the way `scripts/verify-compiled-e2e.ts` does (`RTWiki.exe` plus
 * `web/` in a temp directory) and launches it with `--browser --no-open` (no
 * window) on the Playwright port. The shell has no data-directory flag - a
 * compiled RTWiki always uses `<exeDir>/data` - so the staged `data/` is a
 * junction to the same throwaway `<dataDir>` the Bun mode clears, and specs that
 * open the SQLite file directly (`rich-note.pwspec.ts`) keep working.
 */
import { type ChildProcess, spawn, spawnSync } from 'node:child_process'
import {
  closeSync,
  cpSync,
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  rmSync,
  symlinkSync
} from 'node:fs'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { decidePortAction, parseListeningPids } from './lib/compiled-e2e-guards.js'

const REPO_ROOT = resolve(import.meta.dir, '..')
// Fixed, like the data directory, so a rerun starts identically and a crashed
// run leaves something a human can inspect.
const RUST_STAGE_DIR = join(tmpdir(), 'rtwiki-playwright-rust')
// The shell has to be copied and started before it answers; Playwright's own
// webServer timeout is 60 s in rust mode, so this leaves room to report why.
const READY_TIMEOUT_MS = 45_000
const READY_POLL_MS = 500
const DEFAULT_PORT = 8123
const DEFAULT_DATA_DIR = join(tmpdir(), 'rtwiki-playwright-data')

function fail(message: string): never {
  process.stderr.write(`playwright server: ${message}\n`)
  process.exit(1)
}

function parsePort(value: string | undefined): number {
  const port = Number(value ?? DEFAULT_PORT)
  if (!Number.isInteger(port) || port < 1 || port > 65535) fail(`invalid port "${value}"`)
  return port
}

// --- Bun mode: the retained rollback backend -------------------------------

async function startBunServer(dataArg: string | undefined, port: number): Promise<void> {
  // Dynamic imports so rust mode never loads the Bun server graph.
  const { bootstrap } = await import('../src/server/bootstrap.js')
  const { resolveRuntimePaths } = await import('../src/server/config/index.js')
  const { createLogger } = await import('../src/server/logging/index.js')

  const dataDir = resolve(dataArg ?? join(resolveRuntimePaths().dataDir, '.playwright'))

  // A fixed path rather than a random one, so a rerun starts from the same place
  // and a crashed run leaves something a human can inspect.
  if (existsSync(dataDir)) {
    rmSync(dataDir, { recursive: true, force: true })
  }
  mkdirSync(dataDir, { recursive: true })

  const logger = createLogger(resolveRuntimePaths().logPath)
  const runtime = await bootstrap({
    logger,
    openBrowser: false,
    port,
    dataDir
  })

  if (!runtime.server) {
    // Bootstrap found an instance already owning the port, so there is nothing to
    // test against. Exiting non-zero makes Playwright report the port clash
    // instead of hanging on a health check that will never pass.
    process.stderr.write(`playwright server: port ${port} already in use\n`)
    await logger.close()
    process.exit(1)
  }

  const stop = async (): Promise<void> => {
    await runtime.coordinator.requestShutdown()
  }

  process.on('SIGINT', () => void stop())
  process.on('SIGTERM', () => void stop())
}

// --- Rust mode: the embedded backend in the packaged shell -----------------

/** True when nothing holds 127.0.0.1:port, i.e. the shell could bind it now. */
async function canBindPort(port: number): Promise<boolean> {
  // The same probe `scripts/verify-compiled-e2e.ts` keeps locally: it touches
  // the network, so it does not belong in the pure guards lib, and that script
  // does not export it. Every *decision* below is the guards lib's, not a copy.
  return new Promise((resolveProbe) => {
    const probe = createServer()
    probe.unref()
    probe.once('error', () => resolveProbe(false))
    probe.listen({ port, host: '127.0.0.1' }, () => {
      probe.close(() => resolveProbe(true))
    })
  })
}

/** PIDs LISTENING on `port`, from netstat (empty when it reports none). */
function listeningPids(port: number): number[] {
  const res = spawnSync('netstat', ['-ano', '-p', 'TCP'], { encoding: 'utf8', windowsHide: true })
  return parseListeningPids(typeof res.stdout === 'string' ? res.stdout : '', port)
}

async function startRustShell(dataDir: string, port: number): Promise<void> {
  const exePath =
    process.env.RTWIKI_BROWSER_TEST_EXE ??
    join(REPO_ROOT, 'src-tauri', 'target', 'release', 'rtwiki.exe')
  const webDir = process.env.RTWIKI_BROWSER_TEST_WEB_DIR ?? join(REPO_ROOT, 'build', 'web')
  if (!existsSync(exePath)) {
    fail(`no Rust shell at ${exePath}; build it with "bun run build:desktop"`)
  }
  if (!existsSync(join(webDir, 'index.html'))) {
    fail(`no web assets at ${webDir}; build them with "bun run build:web"`)
  }

  // Refuse an occupied port BEFORE staging. The shell either fails to bind or,
  // worse, borrows an already-running RTWiki instance, and the suite would then
  // test the wrong server. The decision is the guards lib's: a process that
  // merely holds the port is reported, never killed.
  const bindable = await canBindPort(port)
  const portDecision = decidePortAction(
    { port, bindable, owningPids: bindable ? [] : listeningPids(port), staleChild: null },
    'PLAYWRIGHT_PORT'
  )
  if (portDecision.action === 'fail') fail(portDecision.message)
  if (portDecision.action === 'kill') {
    // Unreachable - no stale child is ever recorded here - and refused rather
    // than killed, because that process is not provably ours.
    fail(`port ${port} is held by PID ${portDecision.pid}`)
  }

  // Stage the shell the way `scripts/verify-compiled-e2e.ts` does. The rename
  // to RTWiki.exe is required, not cosmetic: compiled-mode detection is by
  // executable basename (`src-tauri/src/core/config/paths.rs`) and Cargo emits
  // `rtwiki.exe`. Under that name the shell walks up to the repository root
  // and would use the REAL `data/` directory.
  if (existsSync(RUST_STAGE_DIR)) {
    rmSync(RUST_STAGE_DIR, { recursive: true, force: true })
  }
  mkdirSync(RUST_STAGE_DIR, { recursive: true })
  cpSync(exePath, join(RUST_STAGE_DIR, 'RTWiki.exe'))
  cpSync(webDir, join(RUST_STAGE_DIR, 'web'), { recursive: true })

  // The shell always uses `<exeDir>/data`, while the suite's specs address the
  // database at `<dataDir>` directly. A junction makes both paths name the same
  // throwaway directory; it needs no privilege on Windows and degrades to an
  // ordinary directory symlink elsewhere.
  rmSync(dataDir, { recursive: true, force: true })
  mkdirSync(dataDir, { recursive: true })
  symlinkSync(dataDir, join(RUST_STAGE_DIR, 'data'), 'junction')

  const stdoutLog = join(RUST_STAGE_DIR, 'shell.stdout.log')
  const stderrLog = join(RUST_STAGE_DIR, 'shell.stderr.log')
  const dumpOutput = (): void => {
    const logs: Array<[string, string]> = [
      ['stdout', stdoutLog],
      ['stderr', stderrLog],
      ['application log', join(RUST_STAGE_DIR, 'logs', 'rtwiki.log')]
    ]
    for (const [label, path] of logs) {
      if (!existsSync(path)) continue
      const text = readFileSync(path, 'utf8').trim()
      if (text.length === 0) continue
      process.stderr.write(
        `\n--- RTWiki.exe ${label} (${path}) ---\n${text}\n--- end ${label} ---\n`
      )
    }
  }

  let stopped = false
  let child: ChildProcess | null = null
  const stop = (): void => {
    if (stopped) return
    stopped = true
    try {
      child?.kill()
    } catch {
      // Already gone, which is the desired end state.
    }
  }
  for (const signal of ['SIGINT', 'SIGTERM'] as const) {
    process.on(signal, () => {
      stop()
      process.exit(signal === 'SIGINT' ? 130 : 143)
    })
  }

  // This suite exists for the embedded backend, so a sidecar selection
  // inherited from another workflow's environment must not leak in: the
  // sidecar executable is not staged.
  const childEnv = { ...process.env }
  delete childEnv.RTWIKI_SHELL_BACKEND

  const stdoutFd = openSync(stdoutLog, 'w')
  const stderrFd = openSync(stderrLog, 'w')
  try {
    child = spawn(
      join(RUST_STAGE_DIR, 'RTWiki.exe'),
      // --browser: no window. --no-open: do not launch the system browser.
      ['--browser', '--no-open', '--port', String(port)],
      {
        cwd: RUST_STAGE_DIR,
        stdio: ['ignore', stdoutFd, stderrFd],
        windowsHide: true,
        env: childEnv
      }
    )
  } finally {
    // The child holds its own handles; the parent's copies can close now.
    closeSync(stdoutFd)
    closeSync(stderrFd)
  }
  const shell = child
  if (shell.pid === undefined) fail('the Rust shell did not start')
  shell.once('error', (error) => {
    dumpOutput()
    fail(`the Rust shell could not be started: ${error.message}`)
  })

  let ready = false
  const deadline = Date.now() + READY_TIMEOUT_MS
  while (Date.now() < deadline) {
    // A shell that already exited cannot become ready; stop polling.
    if (shell.exitCode !== null) break
    try {
      const res = await fetch(`http://127.0.0.1:${port}/health`)
      if (res.ok) {
        ready = true
        break
      }
    } catch {
      // not listening yet
    }
    await Bun.sleep(READY_POLL_MS)
  }
  if (!ready) {
    stop()
    await Bun.sleep(500)
    dumpOutput()
    fail(`the Rust shell did not become ready on port ${port}`)
  }

  console.log(
    `playwright server: embedded Rust backend ready on port ${port} (staged at ${RUST_STAGE_DIR})`
  )

  // Stay in the foreground until Playwright tears the command down (it kills
  // the process tree on Windows) or the shell exits on its own.
  const exitCode = await new Promise<number | null>((resolveExit) => {
    shell.once('exit', (code) => resolveExit(code))
  })
  try {
    rmSync(RUST_STAGE_DIR, { recursive: true, force: true })
  } catch {
    // A locked file is not a test failure.
  }
  if (exitCode !== null && exitCode !== 0) process.exit(exitCode)
}

// `rust` is a subcommand, never a data directory: the first positional argument
// in Bun mode is an absolute path from playwright.config.ts.
if (process.argv[2] === 'rust') {
  await startRustShell(resolve(process.argv[3] ?? DEFAULT_DATA_DIR), parsePort(process.argv[4]))
} else {
  await startBunServer(process.argv[2], parsePort(process.argv[3]))
}
