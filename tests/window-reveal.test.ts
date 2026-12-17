import { describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'

/**
 * Stage 4: the window is revealed only when the app is actually ready. The old
 * unconditional 5s safety timer could reveal a connection-refused error page;
 * the fallback now waits for a confirmed-healthy server.
 *
 * The shell sources were split out of `lib.rs` into `desktop/`, so the checks
 * read the whole shell tree instead of one file.
 */

describe('window reveal is health-gated', () => {
  const main = [
    readFileSync('src-tauri/src/lib.rs', 'utf8'),
    readFileSync('src-tauri/src/desktop/backend.rs', 'utf8'),
    readFileSync('src-tauri/src/desktop/window.rs', 'utf8'),
  ].join('\n')

  it('reveals on the frontend app_ready signal', () => {
    expect(main).toContain('fn app_ready')
    expect(main).toContain('reveal_main_window(&app)')
  })

  it('the fallback checks health before revealing', () => {
    const fallback = main.slice(
      main.indexOf('let fallback_app'),
      main.indexOf('/// Restarts the backend this shell owns')
    )
    expect(fallback).toContain('health_ok(fallback_port)')
    expect(fallback).toContain('reveal_main_window(&fallback_app)')
  })

  it('no unconditional 5-second reveal remains', () => {
    expect(main).not.toContain('std::thread::sleep(Duration::from_secs(5))')
  })

  it('logs clearly if the server never becomes healthy', () => {
    expect(main).toContain('Server never became healthy')
  })
})
