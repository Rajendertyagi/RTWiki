/**
 * Reproducible browser startup timing, actual runtime startup-asset load, and
 * Chromium headless JS heap baseline harness (WP-3A).
 *
 * Reuses `scripts/serve-browser-tests.ts` (staging `src-tauri/target/release/rtwiki.exe`
 * + `build/web` against a throwaway temp data dir) and Playwright Chromium (`1440x900`).
 *
 * NOTE: `performance.memory` values come from Chromium headless and are explicitly
 * labeled as Chromium metrics, not WebView2 process memory.
 *
 * Run after `bun run build:web` (and `bun run build:desktop` if release exe is absent):
 *   bun scripts/measure-baseline-browser.ts [--json]
 */
import { type ChildProcess, spawn } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { createServer } from 'node:net'
import os from 'node:os'
import { join } from 'node:path'
import { chromium } from '@playwright/test'
import { parseEntryAssets } from './measure-bundle.js'

const PORT = 18123
const BASE_URL = `http://127.0.0.1:${PORT}`
const SEED_PAGE_COUNT = 25
const RUN_COUNT = 3

async function assertPortFree(port: number): Promise<void> {
  const free = await new Promise<boolean>((resolve) => {
    const probe = createServer()
    probe.unref()
    probe.once('error', () => resolve(false))
    probe.listen({ port, host: '127.0.0.1' }, () => {
      probe.close(() => resolve(true))
    })
  })
  if (!free) {
    throw new Error(
      `Browser baseline aborted: port ${port} is already occupied (refusing to seed an unrelated server)`
    )
  }
}

async function waitForHealth(
  baseUrl: string,
  serverProc: ChildProcess,
  getStderr: () => string,
  timeoutMs = 45_000
): Promise<void> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (serverProc.exitCode !== null) {
      throw new Error(
        `Browser baseline server exited early (code ${serverProc.exitCode}): ${getStderr().trim()}`
      )
    }
    try {
      const res = await fetch(`${baseUrl}/health`)
      if (res.ok) return
    } catch {
      // server not ready yet
    }
    await Bun.sleep(250)
  }
  throw new Error(`Timed out waiting for ${baseUrl}/health after ${timeoutMs}ms`)
}

async function seedPages(baseUrl: string, count: number): Promise<void> {
  for (let i = 1; i <= count; i++) {
    const title = `Baseline Page ${String(i).padStart(2, '0')}`
    const res = await fetch(`${baseUrl}/api/pages`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', origin: baseUrl },
      body: JSON.stringify({ title, pageType: 'rich', content: '[]' })
    })
    if (!res.ok) {
      throw new Error(`Failed seeding page ${title}: HTTP ${res.status} ${await res.text()}`)
    }
  }
}

function measureDiskAssets(
  assetsDir: string,
  names: string[]
): {
  count: number
  rawBytes: number
  gzipBytes: number
  files: string[]
} {
  const sorted = [...new Set(names)].sort()
  let rawBytes = 0
  let gzipBytes = 0
  for (const name of sorted) {
    const full = join(assetsDir, name)
    if (!existsSync(full)) continue
    const raw = readFileSync(full)
    rawBytes += raw.byteLength
    gzipBytes += Bun.gzipSync(raw).byteLength
  }
  return { count: sorted.length, rawBytes, gzipBytes, files: sorted }
}

async function main(): Promise<void> {
  const repoRoot = join(import.meta.dir, '..')
  const webDir = join(repoRoot, 'build', 'web')
  const assetsDir = join(webDir, 'assets')
  const jsonMode = process.argv.includes('--json')

  const { entryJsNames, entryCssNames } = parseEntryAssets(
    readFileSync(join(webDir, 'index.html'), 'utf8')
  )

  const dataDir = mkdtempSync(join(os.tmpdir(), 'rtwiki-wp3a-browser-data-'))
  let serverProc: ChildProcess | null = null

  try {
    await assertPortFree(PORT)

    let serverStderr = ''
    serverProc = spawn('bun', ['scripts/serve-browser-tests.ts', dataDir, String(PORT)], {
      cwd: repoRoot,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true
    })
    serverProc.stderr?.on('data', (chunk: Buffer) => {
      serverStderr += chunk.toString('utf8')
    })

    await waitForHealth(BASE_URL, serverProc, () => serverStderr)
    await seedPages(BASE_URL, SEED_PAGE_COUNT)

    const browser = await chromium.launch({ headless: true })
    const navToTreeMs: number[] = []
    const run1LoadedJs = new Set<string>()
    const run1LoadedCss = new Set<string>()
    let chromiumMemory: { usedJsHeapMiB: number; totalJsHeapMiB: number } | null = null

    try {
      for (let run = 0; run < RUN_COUNT; run++) {
        const context = await browser.newContext({ viewport: { width: 1440, height: 900 } })
        const page = await context.newPage()

        if (run === 0) {
          page.on('response', (res) => {
            if (res.status() !== 200) return
            const url = new URL(res.url())
            const match = /^\/assets\/([^/?#]+)$/.exec(url.pathname)
            if (!match) return
            const name = match[1]
            if (name.endsWith('.js') || name.endsWith('.mjs')) run1LoadedJs.add(name)
            else if (name.endsWith('.css')) run1LoadedCss.add(name)
          })
        }

        const start = performance.now()
        await page.goto(BASE_URL, { waitUntil: 'domcontentloaded' })
        await page
          .getByText('Baseline Page 01')
          .first()
          .waitFor({ state: 'visible', timeout: 30_000 })
        navToTreeMs.push(Number((performance.now() - start).toFixed(1)))

        if (run === RUN_COUNT - 1) {
          const mem = await page.evaluate(() => {
            const m = (
              performance as unknown as {
                memory?: { usedJSHeapSize: number; totalJSHeapSize: number }
              }
            ).memory
            if (!m) return null
            return {
              usedJsHeapMiB: Number((m.usedJSHeapSize / 1024 ** 2).toFixed(2)),
              totalJsHeapMiB: Number((m.totalJSHeapSize / 1024 ** 2).toFixed(2))
            }
          })
          chromiumMemory = mem
        }

        await context.close()
      }
    } finally {
      await browser.close()
    }

    const sortedRuns = [...navToTreeMs].sort((a, b) => a - b)
    const medianNavToTreeMs = sortedRuns[Math.floor(sortedRuns.length / 2)]

    const htmlLoadedJs = [...run1LoadedJs].filter((n) => entryJsNames.has(n))
    const dynamicLoadedJs = [...run1LoadedJs].filter((n) => !entryJsNames.has(n))
    const htmlLoadedCss = [...run1LoadedCss].filter((n) => entryCssNames.has(n))
    const dynamicLoadedCss = [...run1LoadedCss].filter((n) => !entryCssNames.has(n))

    const payload = {
      machine: {
        platform: os.platform(),
        release: os.release(),
        arch: os.arch(),
        cpu: os.cpus()[0]?.model ?? 'unknown',
        cores: os.cpus().length,
        totalMemGiB: Number((os.totalmem() / 1024 ** 3).toFixed(1)),
        bun: Bun.version
      },
      config: {
        viewport: '1440x900',
        seededPages: SEED_PAGE_COUNT,
        runs: RUN_COUNT,
        engine: 'Chromium headless (Playwright)'
      },
      navToTreeMs,
      medianNavToTreeMs,
      startupLoadedAssets: {
        totalJs: measureDiskAssets(assetsDir, [...run1LoadedJs]),
        htmlReferencedJs: measureDiskAssets(assetsDir, htmlLoadedJs),
        dynamicStartupJs: measureDiskAssets(assetsDir, dynamicLoadedJs),
        totalCss: measureDiskAssets(assetsDir, [...run1LoadedCss]),
        htmlReferencedCss: measureDiskAssets(assetsDir, htmlLoadedCss),
        dynamicStartupCss: measureDiskAssets(assetsDir, dynamicLoadedCss)
      },
      chromiumHeadlessMemory: chromiumMemory
    }

    if (jsonMode) {
      console.log(JSON.stringify(payload, null, 2))
      return
    }

    console.log(
      `Machine: ${payload.machine.platform} ${payload.machine.release} ${payload.machine.arch}, ${payload.machine.cpu} (${payload.machine.cores} logical cores), ${payload.machine.totalMemGiB} GiB RAM, Bun ${payload.machine.bun}`
    )
    console.log(`NAV_TO_TREE_MS: runs=[${navToTreeMs.join(', ')}] median=${medianNavToTreeMs} ms`)
    console.log(
      `STARTUP JS LOADED: total=${payload.startupLoadedAssets.totalJs.count} files (${payload.startupLoadedAssets.totalJs.rawBytes} B raw / ${payload.startupLoadedAssets.totalJs.gzipBytes} B gzip)`
    )
    console.log(
      `  - HTML-referenced loaded: ${payload.startupLoadedAssets.htmlReferencedJs.count} files (${payload.startupLoadedAssets.htmlReferencedJs.rawBytes} B raw / ${payload.startupLoadedAssets.htmlReferencedJs.gzipBytes} B gzip)`
    )
    console.log(
      `  - Dynamic startup-triggered: ${payload.startupLoadedAssets.dynamicStartupJs.count} files (${payload.startupLoadedAssets.dynamicStartupJs.rawBytes} B raw / ${payload.startupLoadedAssets.dynamicStartupJs.gzipBytes} B gzip) [${payload.startupLoadedAssets.dynamicStartupJs.files.join(', ')}]`
    )
    console.log(
      `STARTUP CSS LOADED: total=${payload.startupLoadedAssets.totalCss.count} files (${payload.startupLoadedAssets.totalCss.rawBytes} B raw / ${payload.startupLoadedAssets.totalCss.gzipBytes} B gzip)`
    )
    console.log(
      `  - HTML-referenced loaded: ${payload.startupLoadedAssets.htmlReferencedCss.count} files (${payload.startupLoadedAssets.htmlReferencedCss.rawBytes} B raw / ${payload.startupLoadedAssets.htmlReferencedCss.gzipBytes} B gzip)`
    )
    console.log(
      `  - Dynamic startup-triggered: ${payload.startupLoadedAssets.dynamicStartupCss.count} files (${payload.startupLoadedAssets.dynamicStartupCss.rawBytes} B raw / ${payload.startupLoadedAssets.dynamicStartupCss.gzipBytes} B gzip) [${payload.startupLoadedAssets.dynamicStartupCss.files.join(', ')}]`
    )
    if (chromiumMemory) {
      console.log(
        `CHROMIUM HEADLESS JS HEAP (not WebView2): used=${chromiumMemory.usedJsHeapMiB} MiB total=${chromiumMemory.totalJsHeapMiB} MiB`
      )
    }
  } finally {
    if (serverProc && !serverProc.killed) {
      serverProc.kill()
    }
    await Bun.sleep(500)
    rmSync(dataDir, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  main().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err))
    process.exit(1)
  })
}
