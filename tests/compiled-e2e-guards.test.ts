import { describe, expect, it } from 'bun:test'
import {
  decideMissingExe,
  decidePortAction,
  findStaleInputs,
  isAppImageName,
  type PortProbe,
  parseListeningPids,
  parseTasklistImageName,
  pollUntil,
  resolveBuildInputs
} from '../scripts/lib/compiled-e2e-guards.js'

function probe(overrides: Partial<PortProbe> = {}): PortProbe {
  return { port: 8199, bindable: true, owningPids: [], staleChild: null, ...overrides }
}

describe('findStaleInputs', () => {
  it('reports the inputs modified after the executable', () => {
    const stale = findStaleInputs(1000, [
      { path: 'older.rs', mtimeMs: 999 },
      { path: 'same.rs', mtimeMs: 1000 },
      { path: 'newer.rs', mtimeMs: 1001 }
    ])
    expect(stale.map((input) => input.path)).toEqual(['newer.rs'])
  })

  it('treats an equal timestamp as fresh: a preserved copy is not a stale build', () => {
    expect(findStaleInputs(1000, [{ path: 'same.rs', mtimeMs: 1000 }])).toEqual([])
  })

  it('reports every input when the exe is older than all of them', () => {
    const stale = findStaleInputs(1, [
      { path: 'a.rs', mtimeMs: 2 },
      { path: 'b.rs', mtimeMs: 3 }
    ])
    expect(stale).toHaveLength(2)
  })
})

describe('resolveBuildInputs', () => {
  it('keeps existing inputs with their mtimes and drops only the missing ones', () => {
    const decision = resolveBuildInputs(['a.rs', 'missing.rs', 'b.rs'], (path) =>
      path === 'a.rs' ? 1 : path === 'b.rs' ? 2 : null
    )
    expect(decision).toEqual({
      action: 'proceed',
      inputs: [
        { path: 'a.rs', mtimeMs: 1 },
        { path: 'b.rs', mtimeMs: 2 }
      ]
    })
  })

  it('fails loudly when the collected set exists but none of it is on disk', () => {
    const decision = resolveBuildInputs(
      ['src-tauri/Cargo.toml', 'src-tauri/src/lib.rs'],
      () => null
    )
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') {
      expect(decision.message).toContain('src-tauri/src/lib.rs')
      expect(decision.message).toContain('vacuous')
    }
  })

  it('fails when nothing was collected at all', () => {
    const decision = resolveBuildInputs([], () => 1)
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('no build inputs')
  })

  it('guards the vacuous pass an empty set would give the staleness check', () => {
    // findStaleInputs on no inputs reports nothing stale, whatever the exe.
    expect(findStaleInputs(0, [])).toEqual([])
    expect(resolveBuildInputs([], () => 1).action).toBe('fail')
  })
})

describe('parseListeningPids', () => {
  const NETSTAT = [
    'Active Connections',
    '',
    '  Proto  Local Address          Foreign Address        State           PID',
    '  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1234',
    '  TCP    127.0.0.1:8199         0.0.0.0:0              LISTENING       5678',
    '  TCP    127.0.0.1:8199         127.0.0.1:52000        ESTABLISHED     5678',
    '  TCP    [::]:8199              [::]:0                 LISTENING       5678',
    '  TCP    [::1]:8199             [::1]:0                LISTENING       9012',
    '  UDP    0.0.0.0:8199           *:*                                    3456',
    '  TCP    127.0.0.1:8200         0.0.0.0:0              LISTENING       7777'
  ].join('\r\n')

  it('returns LISTENING owners of the port, deduplicated across address families', () => {
    expect(parseListeningPids(NETSTAT, 8199)).toEqual([5678, 9012])
  })

  it('ignores other ports, established connections and UDP rows', () => {
    expect(parseListeningPids(NETSTAT, 8199)).not.toContain(1234)
    expect(parseListeningPids(NETSTAT, 8199)).not.toContain(3456)
    expect(parseListeningPids(NETSTAT, 8199)).not.toContain(7777)
  })

  it('returns nothing when the port is free', () => {
    expect(parseListeningPids(NETSTAT, 8198)).toEqual([])
  })

  it('survives empty or malformed output', () => {
    expect(parseListeningPids('', 8199)).toEqual([])
    expect(parseListeningPids('garbage line', 8199)).toEqual([])
  })
})

describe('parseTasklistImageName', () => {
  it('reads the image name for the requested PID', () => {
    expect(parseTasklistImageName('"RTWiki.exe","5678","Console","1","12,345 K"', 5678)).toBe(
      'RTWiki.exe'
    )
  })

  it('returns null when the PID is not in the output', () => {
    expect(parseTasklistImageName('"RTWiki.exe","5678","Console","1","12,345 K"', 9999)).toBe(null)
  })

  it('returns null for the localised no-match sentence', () => {
    expect(parseTasklistImageName('INFO: No tasks are running.\r\n', 5678)).toBe(null)
  })
})

describe('isAppImageName', () => {
  it('accepts the staged executable names case-insensitively', () => {
    expect(isAppImageName('RTWiki.exe')).toBe(true)
    expect(isAppImageName('rtwiki.exe')).toBe(true)
    expect(isAppImageName('RTWikiServer.exe')).toBe(true)
  })

  it('rejects anything else, including a missing process', () => {
    expect(isAppImageName('bun.exe')).toBe(false)
    expect(isAppImageName(null)).toBe(false)
  })
})

describe('decidePortAction', () => {
  it('proceeds when the port can be bound', () => {
    expect(decidePortAction(probe())).toEqual({ action: 'proceed' })
  })

  it('fails and names the owning PID when the port is held by an arbitrary process', () => {
    const decision = decidePortAction(probe({ bindable: false, owningPids: [1234] }))
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('1234')
  })

  it('defaults the hint to RTWiki_E2E_PORT', () => {
    const decision = decidePortAction(probe({ bindable: false }))
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') {
      expect(decision.message).toContain('set RTWiki_E2E_PORT to a free port')
    }
  })

  it('names the caller-supplied port variable in the hint', () => {
    const decision = decidePortAction(
      probe({ bindable: false, owningPids: [1234] }),
      'RTWiki_OPENAPI_E2E_PORT'
    )
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') {
      expect(decision.message).toContain('set RTWiki_OPENAPI_E2E_PORT to a free port')
      expect(decision.message).not.toContain('set RTWiki_E2E_PORT to a free port')
    }
  })

  it('says so when no owning PID could be determined', () => {
    const decision = decidePortAction(probe({ bindable: false }))
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('unknown')
  })

  it('kills an orphan of this script that still owns the port', () => {
    const decision = decidePortAction(
      probe({
        bindable: false,
        owningPids: [5678],
        staleChild: { pid: 5678, isApp: true, parentAlive: false }
      })
    )
    expect(decision).toEqual({ action: 'kill', pid: 5678 })
  })

  it('never kills a child whose parent script is still running', () => {
    const decision = decidePortAction(
      probe({
        bindable: false,
        owningPids: [5678],
        staleChild: { pid: 5678, isApp: true, parentAlive: true }
      })
    )
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('still active')
  })

  it('never kills a recorded PID that no longer owns the port (PID reuse)', () => {
    const decision = decidePortAction(
      probe({
        bindable: false,
        owningPids: [4321],
        staleChild: { pid: 5678, isApp: true, parentAlive: false }
      })
    )
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('4321')
  })

  it('never kills a recorded PID whose image is no longer RTWiki', () => {
    const decision = decidePortAction(
      probe({
        bindable: false,
        owningPids: [5678],
        staleChild: { pid: 5678, isApp: false, parentAlive: false }
      })
    )
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('not the RTWiki executable')
  })
})

describe('decideMissingExe', () => {
  const exePath = 'build/server/RTWiki.exe'

  it('skips a bare local run with nothing configured', () => {
    const decision = decideMissingExe({ exePath, requestedBy: [] })
    expect(decision.action).toBe('skip')
    if (decision.action === 'skip') {
      expect(decision.message).toContain('SKIP')
      expect(decision.message).toContain(exePath)
    }
  })

  it('fails in CI instead of passing green without a run', () => {
    const decision = decideMissingExe({ exePath, requestedBy: ['CI'] })
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') expect(decision.message).toContain('CI')
  })

  it('fails when the executable was named explicitly', () => {
    const decision = decideMissingExe({ exePath, requestedBy: ['RTWiki_E2E_EXE'] })
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') {
      expect(decision.message).toContain('RTWiki_E2E_EXE')
      expect(decision.message).toContain(exePath)
    }
  })

  it('fails when only the build directory was named explicitly', () => {
    expect(decideMissingExe({ exePath, requestedBy: ['RTWiki_E2E_BUILD_DIR'] }).action).toBe('fail')
  })

  it('names every requester so the fix is obvious', () => {
    const decision = decideMissingExe({
      exePath,
      requestedBy: ['CI', 'RTWiki_E2E_EXE', 'RTWiki_E2E_BUILD_DIR']
    })
    expect(decision.action).toBe('fail')
    if (decision.action === 'fail') {
      expect(decision.message).toContain('CI, RTWiki_E2E_EXE, RTWiki_E2E_BUILD_DIR')
    }
  })
})

describe('pollUntil', () => {
  function fakeClock(): {
    now: () => number
    sleep: (ms: number) => Promise<void>
    sleeps: number[]
  } {
    let t = 0
    const sleeps: number[] = []
    return {
      now: () => t,
      sleep: async (ms) => {
        sleeps.push(ms)
        t += ms
      },
      sleeps
    }
  }

  it('exits as soon as the probe reports the condition, not after the timeout', async () => {
    const clock = fakeClock()
    const results = [false, false, true]
    const outcome = await pollUntil(async () => results.shift() ?? true, {
      timeoutMs: 10_000,
      intervalMs: 250,
      now: clock.now,
      sleep: clock.sleep
    })
    expect(outcome.reached).toBe(true)
    expect(outcome.attempts).toBe(3)
    // Two intervals, not the 40 a full 10 s wait would need.
    expect(clock.sleeps).toEqual([250, 250])
    expect(outcome.waitedMs).toBe(500)
  })

  it('reports not reached once the deadline passes, never sleeping past it', async () => {
    const clock = fakeClock()
    const outcome = await pollUntil(async () => false, {
      timeoutMs: 300,
      intervalMs: 250,
      now: clock.now,
      sleep: clock.sleep
    })
    expect(outcome.reached).toBe(false)
    expect(clock.sleeps).toEqual([250, 50])
    expect(outcome.waitedMs).toBe(300)
  })

  it('still counts a probe at the deadline', async () => {
    const clock = fakeClock()
    const results = [false, false, true]
    const outcome = await pollUntil(async () => results.shift() ?? false, {
      timeoutMs: 300,
      intervalMs: 250,
      now: clock.now,
      sleep: clock.sleep
    })
    expect(outcome.reached).toBe(true)
    expect(outcome.attempts).toBe(3)
  })
})
