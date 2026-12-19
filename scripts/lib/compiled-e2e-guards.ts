/**
 * Pure decision helpers for `scripts/verify-compiled-e2e.ts`.
 *
 * Extracted so they can be unit-tested without a compiled executable: the
 * script itself stages an exe, starts it and drives it over HTTP, which a fast
 * test cannot do. Each helper takes data in and returns a decision out, with no
 * filesystem, process or network access of its own - the script gathers the
 * observations and acts on the verdict.
 */

/** A file the executable was built from, with its modification time. */
export interface BuildInput {
  path: string
  mtimeMs: number
}

/**
 * Build inputs modified after the executable was built.
 *
 * A source newer than the exe means the exe cannot contain it, so the suite
 * would silently test a previous build. `>` and not `>=`: equal timestamps are
 * what a preserved-timestamp copy produces, and they are not evidence of a
 * stale build.
 */
export function findStaleInputs(exeMtimeMs: number, inputs: BuildInput[]): BuildInput[] {
  return inputs.filter((input) => input.mtimeMs > exeMtimeMs)
}

/** What collecting the build inputs found, and whether it is usable. */
export type BuildInputDecision =
  | { action: 'proceed'; inputs: BuildInput[] }
  | { action: 'fail'; message: string }

/**
 * Turn collected input paths into the set the staleness check compares.
 *
 * An empty resulting set is a FAIL, not a pass: `findStaleInputs` would have
 * nothing to compare, so an executable older than every source would still be
 * reported fresh. That happens when the collected paths do not exist - a
 * mistyped `RTWiki_E2E_SOURCE`, or a build layout without `src-tauri` - and the
 * check must say so instead of skipping silently.
 */
export function resolveBuildInputs(
  paths: string[],
  mtimeOf: (path: string) => number | null
): BuildInputDecision {
  const inputs: BuildInput[] = []
  for (const path of paths) {
    const mtimeMs = mtimeOf(path)
    if (mtimeMs !== null) inputs.push({ path, mtimeMs })
  }
  if (inputs.length > 0) return { action: 'proceed', inputs }
  const detail =
    paths.length === 0
      ? 'no build inputs were collected'
      : `none of the ${paths.length} collected build input(s) exist: ${paths.join(', ')}`
  return {
    action: 'fail',
    message:
      `${detail}, so the staleness check would pass vacuously. ` +
      'Point RTWiki_E2E_SOURCE at the source this build came from, or fix the build layout.'
  }
}

/**
 * PIDs from `netstat -ano -p TCP` output that are LISTENING on `port`.
 *
 * Only LISTENING TCP rows count: an ESTABLISHED row carries the same local port
 * for a connected client, and a UDP row has no listener to attribute. Both IPv4
 * (`127.0.0.1:8199`) and IPv6 (`[::]:8199`) local addresses end in `:<port>`, so
 * the port is the text after the last colon.
 */
export function parseListeningPids(netstatOutput: string, port: number): number[] {
  const pids = new Set<number>()
  for (const line of netstatOutput.split(/\r?\n/)) {
    const fields = line.trim().split(/\s+/)
    if (fields.length < 5) continue
    const [proto, localAddress, , state, pidText] = fields
    if (proto?.toUpperCase() !== 'TCP' || state?.toUpperCase() !== 'LISTENING') continue
    const localPort = Number(localAddress?.split(':').pop())
    if (localPort !== port) continue
    const pid = Number(pidText)
    if (Number.isInteger(pid) && pid > 0) pids.add(pid)
  }
  return [...pids]
}

/**
 * Image name for `pid` from `tasklist /FI "PID eq <pid>" /FO CSV /NH`, or null.
 *
 * `tasklist` prints a localised "no tasks" sentence when nothing matches, so a
 * line that does not start with a quoted name and a quoted PID is skipped.
 */
export function parseTasklistImageName(csv: string, pid: number): string | null {
  for (const line of csv.split(/\r?\n/)) {
    const match = line.match(/^"([^"]+)","(\d+)"/)
    if (!match) continue
    if (Number(match[2]) === pid) return match[1] ?? null
  }
  return null
}

/** Executable image names the staged application can run under. */
const APP_IMAGE_NAMES = new Set(['rtwiki.exe', 'rtwikiserver.exe'])

/** True when `imageName` is the application this script stages. */
export function isAppImageName(imageName: string | null): boolean {
  return imageName !== null && APP_IMAGE_NAMES.has(imageName.toLowerCase())
}

/** The child a previous run recorded in its pid file. */
export interface StaleChild {
  pid: number
  /** True when the process image is still the RTWiki executable. */
  isApp: boolean
  /** True when the script process that spawned it is still running. */
  parentAlive: boolean
}

/** What the pre-spawn port probe observed. */
export interface PortProbe {
  port: number
  /** Whether the application could bind 127.0.0.1:port right now. */
  bindable: boolean
  /** PIDs netstat reports as LISTENING on the port (empty when unknown). */
  owningPids: number[]
  /** The pid file's child, when a pid file survived a previous run. */
  staleChild: StaleChild | null
}

export type PortDecision =
  | { action: 'proceed' }
  | { action: 'kill'; pid: number }
  | { action: 'fail'; message: string }

/**
 * Decide what to do about the port before spawning.
 *
 * The default is to refuse: killing whatever holds a port is how a test script
 * takes down the developer's running wiki. The single exception is a child this
 * script itself recorded on a previous run, whose process is still the RTWiki
 * executable and whose parent script is gone - an orphan, not an arbitrary
 * process. The PID must still own the port, so a recycled PID is never killed:
 * if the recorded PID no longer belongs to the listener, the script fails and
 * names the actual owner.
 *
 * `envVarName` is the variable the caller reads its port from, named in the
 * failure hint so it matches the script's own configuration.
 */
export function decidePortAction(probe: PortProbe, envVarName = 'RTWiki_E2E_PORT'): PortDecision {
  if (probe.bindable) return { action: 'proceed' }
  const stale = probe.staleChild
  if (stale?.isApp && !stale.parentAlive && probe.owningPids.includes(stale.pid)) {
    return { action: 'kill', pid: stale.pid }
  }
  const owners =
    probe.owningPids.length > 0 ? probe.owningPids.join(', ') : 'unknown (netstat reported none)'
  let context = ''
  if (stale !== null && probe.owningPids.includes(stale.pid)) {
    if (!stale.isApp) {
      context = ` A previous run recorded PID ${stale.pid}, but that process is not the RTWiki executable.`
    } else if (stale.parentAlive) {
      context = ` PID ${stale.pid} belongs to another run of this script, which is still active.`
    }
  }
  return {
    action: 'fail',
    message:
      `port ${probe.port} is already in use (owning PID: ${owners}).` +
      context +
      ` Stop that process, or set ${envVarName} to a free port.`
  }
}

/** Whether a compiled-e2e run pointed at a missing executable should run at all. */
export interface MissingExeRequest {
  /** The executable path the run would use. */
  exePath: string
  /**
   * Environment variable names (or `CI`) that explicitly asked for this run.
   * Empty means a bare local invocation with nothing configured.
   */
  requestedBy: string[]
}

export type MissingExeDecision =
  | { action: 'skip'; message: string }
  | { action: 'fail'; message: string }

/**
 * Decide what a missing compiled executable means.
 *
 * Locally, with nothing configured, there is simply no build to test, so a
 * skip with a hint is friendly and honest. But when CI or an explicit
 * `RTWiki_E2E_EXE` / `RTWiki_E2E_BUILD_DIR` requested the run, the absence is a
 * configuration error: exiting 0 would report a green run that never happened,
 * which is exactly the silent pass this check exists to prevent.
 */
export function decideMissingExe(request: MissingExeRequest): MissingExeDecision {
  if (request.requestedBy.length > 0) {
    return {
      action: 'fail',
      message:
        `no executable at ${request.exePath}, but a run was requested by ` +
        `${request.requestedBy.join(', ')}. Build it first (\`bun run build\`), ` +
        'or point the variable at an existing artifact.'
    }
  }
  return {
    action: 'skip',
    message: `SKIP: no build at ${request.exePath}. Run \`bun run build\` first.`
  }
}

/** Options for {@link pollUntil}. Clock and sleep are injectable for tests. */
export interface PollOptions {
  /** Upper bound on how long to keep probing. */
  timeoutMs: number
  /** Pause between probes, shortened so the poll never sleeps past the deadline. */
  intervalMs: number
  /** Monotonic-ish clock; defaults to `Date.now`. */
  now?: () => number
  /** Sleep function; defaults to a real timer. */
  sleep?: (ms: number) => Promise<void>
}

/** How a bounded poll finished. */
export interface PollOutcome {
  /** True when the probe reported the condition before the deadline. */
  reached: boolean
  /** Milliseconds spent probing, by the injected clock. */
  waitedMs: number
  /** How many probes ran. */
  attempts: number
}

/**
 * Probe until it reports the condition, bounded by `timeoutMs`.
 *
 * `probe` resolves true once the condition holds - for the backup-restore
 * check, once `/health` refuses connections because the server shut itself
 * down. The poll returns at the first true probe instead of sleeping a fixed
 * delay, so a fast shutdown costs one probe while a slow runner still gets the
 * full budget. A probe runs at the deadline too, so a condition reached exactly
 * there is not missed.
 */
export async function pollUntil(
  probe: () => Promise<boolean>,
  options: PollOptions
): Promise<PollOutcome> {
  const now = options.now ?? Date.now
  const sleep =
    options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)))
  const start = now()
  const deadline = start + options.timeoutMs
  let attempts = 0
  while (true) {
    attempts++
    if (await probe()) return { reached: true, waitedMs: now() - start, attempts }
    const remaining = deadline - now()
    if (remaining <= 0) return { reached: false, waitedMs: now() - start, attempts }
    await sleep(Math.min(options.intervalMs, remaining))
  }
}
