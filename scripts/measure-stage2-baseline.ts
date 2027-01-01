/**
 * WP-2-B0 Stage 2 Frontend/HTTP Performance Baseline Harness.
 *
 * Launches the release Rust shell (`RTWiki.exe --browser --no-open`) against
 * deterministic 1k and 5k SQLite corpora (seeded by
 * `src-tauri/tests/stage2_baseline_bench.rs`) and measures in headless
 * Chromium via Playwright:
 *   1. Exact `/api/pages` request count and total uncompressed JSON wire bytes
 *      on initial app load.
 *   2. First-tree rendering latency across 5 independent fresh browser contexts.
 *   3. Document-open latency across 20 distinct page clicks (`page-00000`..`page-00019`).
 *
 * Usage:
 *   bun scripts/measure-stage2-baseline.ts [--seed-dir <dir>]
 */
import { type ChildProcess, spawn, spawnSync } from 'node:child_process'
import {
  closeSync,
  copyFileSync,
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
import { performance } from 'node:perf_hooks'
import { chromium, type Page } from '@playwright/test'

const REPO_ROOT = resolve(import.meta.dir, '..')
const EXE_PATH = join(REPO_ROOT, 'src-tauri', 'target', 'release', 'rtwiki.exe')
const WEB_DIR = join(REPO_ROOT, 'build', 'web')
const TIERS = ['1k', '5k'] as const
const LOAD_REPS = 5
const DOC_OPEN_COUNT = 20

interface LoadSample {
  rep: number
  firstTreeRenderMs: number
  listRequestCount: number
  listWireBytes: number
  listContentLengthBytes: number
  treeEndpointCount: number
  treeWireBytes: number
  totalPagesWireBytes: number
}

interface TierResult {
  tier: string
  loadSamples: LoadSample[]
  firstTreeMedianMs: number
  firstTreeP95Ms: number
  listRequestCount: number
  listWireBytes: number
  treeEndpointCount: number
  treeWireBytes: number
  totalPagesWireBytes: number
  docOpenSamplesMs: number[]
  docOpenMinMs: number
  docOpenMedianMs: number
  docOpenP95Ms: number
  docOpenMaxMs: number
  visibleDomRowCount: number
  filterApplyMs: number
  filterClearMs: number
  sortTitleAscMs: number
  sortManualMs: number
  prefetchHoverRequests: number
  prefetchRehoverRequests: number
  prefetchCacheBytes: number
}

function percentile(values: number[], pct: number): number {
  const sorted = [...values].sort((a, b) => a - b)
  const idx = Math.min(sorted.length - 1, Math.round((sorted.length - 1) * pct))
  return sorted[idx] ?? 0
}

function round2(n: number): number {
  return Math.round(n * 100) / 100
}

function parseSeedDirArg(): string | null {
  const idx = process.argv.indexOf('--seed-dir')
  if (idx >= 0 && process.argv[idx + 1]) {
    return resolve(process.argv[idx + 1])
  }
  return null
}

function ensureCorpora(seedDir: string): void {
  const allExist = TIERS.every((t) => existsSync(join(seedDir, `${t}.sqlite`)))
  if (allExist) return
  mkdirSync(seedDir, { recursive: true })
  const res = spawnSync(
    'cargo',
    [
      'test',
      '--release',
      '--locked',
      '--manifest-path',
      'src-tauri/Cargo.toml',
      '--test',
      'stage2_baseline_bench',
      'seed_stage2_baseline_corpora',
      '--',
      '--ignored',
      '--exact',
      '--nocapture'
    ],
    {
      cwd: REPO_ROOT,
      env: { ...process.env, STAGE2_SEED_OUT_DIR: seedDir },
      stdio: 'inherit'
    }
  )
  if (res.status !== 0) {
    throw new Error(`Failed to seed 1k/5k corpora (exit ${res.status})`)
  }
}

async function allocateFreePort(): Promise<number> {
  return new Promise((resolvePort, rejectPort) => {
    const probe = createServer()
    probe.unref()
    probe.once('error', rejectPort)
    probe.listen({ port: 0, host: '127.0.0.1' }, () => {
      const addr = probe.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      probe.close((err) => {
        if (err || port <= 0) rejectPort(err ?? new Error('Failed to allocate loopback port'))
        else resolvePort(port)
      })
    })
  })
}

function removeDirBestEffort(dir: string): void {
  for (let attempt = 0; attempt < 5; attempt++) {
    try {
      rmSync(dir, { recursive: true, force: true })
      return
    } catch {
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 150)
    }
  }
  try {
    rmSync(dir, { recursive: true, force: true })
  } catch {
    // Ignore transient Windows handle locks on temp directories.
  }
}

async function waitForHealth(
  baseUrl: string,
  child: ChildProcess,
  logFiles: string[],
  timeoutMs = 30_000
): Promise<void> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (child.exitCode !== null) break
    try {
      const res = await fetch(`${baseUrl}/health`)
      if (res.ok) return
    } catch {
      // keep polling
    }
    await new Promise((r) => setTimeout(r, 200))
  }
  const details = logFiles
    .filter((p) => existsSync(p))
    .map((p) => `--- ${p} ---\n${readFileSync(p, 'utf8').trim()}`)
    .filter((s) => !s.endsWith('---'))
    .join('\n')
  throw new Error(
    `RTWiki server at ${baseUrl} did not become healthy within ${timeoutMs}ms${details ? `\n${details}` : ''}`
  )
}

function startServer(
  stageDir: string,
  port: number,
  stdoutLog: string,
  stderrLog: string
): ChildProcess {
  const exe = join(stageDir, 'RTWiki.exe')
  const stdoutFd = openSync(stdoutLog, 'w')
  const stderrFd = openSync(stderrLog, 'w')
  try {
    return spawn(exe, ['--browser', '--no-open', '--port', String(port)], {
      cwd: stageDir,
      stdio: ['ignore', stdoutFd, stderrFd],
      windowsHide: true
    })
  } finally {
    closeSync(stdoutFd)
    closeSync(stderrFd)
  }
}

async function stopServer(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null) return
  child.kill('SIGTERM')
  await new Promise<void>((resolveStop) => {
    const timer = setTimeout(() => {
      try {
        child.kill('SIGKILL')
      } catch {
        // ignore
      }
      resolveStop()
    }, 5_000)
    child.once('exit', () => {
      clearTimeout(timer)
      resolveStop()
    })
  })
}

function pageTitle(i: number): string {
  const padded = String(i).padStart(5, '0')
  return i % 17 === 0 ? `Architecture Spec ${padded}` : `Wiki Page ${padded}`
}

async function revealTreeRow(page: Page, id: string): Promise<void> {
  const row = page.locator(`[role="treeitem"][data-page-id="${id}"]`)
  if ((await row.count()) > 0) {
    await row.scrollIntoViewIfNeeded()
    return
  }
  const scroller = page.locator('[data-testid="page-tree"] .rtwiki-scroll').first()
  const { scrollHeight, clientHeight } = await scroller.evaluate((el) => ({
    scrollHeight: el.scrollHeight,
    clientHeight: el.clientHeight
  }))
  const step = Math.max(120, Math.floor(clientHeight * 0.6))
  for (let top = 0; top <= scrollHeight; top += step) {
    await scroller.evaluate((el, y) => {
      el.scrollTop = y
    }, top)
    await page.waitForTimeout(30)
    if ((await row.count()) > 0) {
      await row.scrollIntoViewIfNeeded()
      return
    }
  }
  throw new Error(`Tree row ${id} did not mount while scrolling virtualized sidebar`)
}

async function measureTier(tier: (typeof TIERS)[number], seedDbPath: string): Promise<TierResult> {
  const workRoot = join(tmpdir(), `rtwiki-stage2-b0-${tier}-${Date.now()}`)
  const stageDir = join(workRoot, 'app')
  const dataDir = join(workRoot, 'data')
  mkdirSync(stageDir, { recursive: true })
  mkdirSync(dataDir, { recursive: true })
  copyFileSync(EXE_PATH, join(stageDir, 'RTWiki.exe'))
  cpSync(WEB_DIR, join(stageDir, 'web'), { recursive: true })
  copyFileSync(seedDbPath, join(dataDir, 'rtwiki.sqlite'))
  symlinkSync(dataDir, join(stageDir, 'data'), 'junction')

  const port = await allocateFreePort()
  const baseUrl = `http://127.0.0.1:${port}`
  const stdoutLog = join(workRoot, 'shell.stdout.log')
  const stderrLog = join(workRoot, 'shell.stderr.log')
  const server = startServer(stageDir, port, stdoutLog, stderrLog)
  const browser = await chromium.launch({ headless: true })

  try {
    await waitForHealth(baseUrl, server, [
      stdoutLog,
      stderrLog,
      join(stageDir, 'logs', 'rtwiki.log')
    ])
    const loadSamples: LoadSample[] = []
    for (let rep = 1; rep <= LOAD_REPS; rep++) {
      const context = await browser.newContext({ viewport: { width: 1440, height: 900 } })
      const page = await context.newPage()

      let listRequestCount = 0
      let listWireBytes = 0
      let listContentLengthBytes = 0
      let treeEndpointCount = 0
      let treeWireBytes = 0
      const pendingReads: Promise<void>[] = []

      page.on('response', (res) => {
        const url = new URL(res.url())
        if (url.pathname === '/api/pages/tree' && res.request().method() === 'GET') {
          treeEndpointCount += 1
          pendingReads.push(
            res
              .body()
              .then((buf) => {
                treeWireBytes += buf.byteLength
              })
              .catch(() => {})
          )
        }
        if (url.pathname === '/api/pages' && res.request().method() === 'GET') {
          listRequestCount += 1
          const cl = Number(res.headers()['content-length'] ?? '0')
          if (Number.isFinite(cl)) listContentLengthBytes += cl
          pendingReads.push(
            res
              .body()
              .then((buf) => {
                listWireBytes += buf.byteLength
              })
              .catch(() => {})
          )
        }
      })

      const t0 = performance.now()
      await page.goto(baseUrl, { waitUntil: 'domcontentloaded' })
      await page.locator('[data-testid="page-tree"] [role="treeitem"]').first().waitFor({
        state: 'visible',
        timeout: 30_000
      })
      const firstTreeRenderMs = performance.now() - t0
      await page.waitForLoadState('networkidle')
      await Promise.all(pendingReads)

      loadSamples.push({
        rep,
        firstTreeRenderMs: round2(firstTreeRenderMs),
        listRequestCount,
        listWireBytes,
        listContentLengthBytes,
        treeEndpointCount,
        treeWireBytes,
        totalPagesWireBytes: listWireBytes + treeWireBytes
      })
      await context.close()
    }

    // Document-open latency across 20 distinct root pages (`page-00000`..`page-00019`)
    const docContext = await browser.newContext({ viewport: { width: 1440, height: 900 } })
    const docPage = await docContext.newPage()
    await docPage.goto(baseUrl, { waitUntil: 'networkidle' })
    await docPage.locator('[data-testid="page-tree"] [role="treeitem"]').first().waitFor({
      state: 'visible',
      timeout: 30_000
    })

    const visibleDomRowCount = await docPage
      .locator('[data-testid="page-tree"] [role="treeitem"]')
      .count()

    // Warm up editor bundle once on page-00019 before measuring 20 distinct opens
    await revealTreeRow(docPage, 'page-00019')
    const warmupRow = docPage.locator('[role="treeitem"][data-page-id="page-00019"]')
    await warmupRow.click()
    const rendered = docPage.locator('[data-testid="markdown-rendered"]')
    await rendered.waitFor({ state: 'visible' })
    await rendered.getByText(pageTitle(19)).first().waitFor({ state: 'visible', timeout: 15_000 })

    const docOpenSamplesMs: number[] = []
    for (let i = 0; i < DOC_OPEN_COUNT; i++) {
      const id = `page-${String(i).padStart(5, '0')}`
      const title = pageTitle(i)
      await revealTreeRow(docPage, id)
      const row = docPage.locator(`[role="treeitem"][data-page-id="${id}"]`)
      const t0 = performance.now()
      await row.click()
      await rendered.getByText(title).first().waitFor({ state: 'visible', timeout: 15_000 })
      docOpenSamplesMs.push(round2(performance.now() - t0))
    }

    // Measure filter responsiveness (apply + clear)
    const searchInput = docPage.getByRole('textbox', { name: /search|filter/i }).first()
    const tFilter0 = performance.now()
    await searchInput.fill('Architecture Spec 00000')
    await docPage
      .locator('[role="treeitem"][data-page-id="page-00000"]')
      .waitFor({ state: 'visible', timeout: 10_000 })
    const filterApplyMs = round2(performance.now() - tFilter0)

    const tClear0 = performance.now()
    await searchInput.fill('')
    await docPage.waitForFunction(
      () => document.querySelectorAll('[data-testid="page-tree"] [role="treeitem"]').length > 5,
      undefined,
      { timeout: 10_000 }
    )
    const filterClearMs = round2(performance.now() - tClear0)

    // Measure sort responsiveness (Title A-Z -> Manual)
    await docPage.locator('[data-testid="tree-settings"]').click()
    await docPage.locator('[data-testid="tree-sort-select"]').click()
    const tSort0 = performance.now()
    await docPage
      .getByRole('option', { name: /Title.*A/i })
      .first()
      .click()
    await docPage.evaluate(
      () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
    )
    const sortTitleAscMs = round2(performance.now() - tSort0)

    await docPage.locator('[data-testid="tree-sort-select"]').click()
    const tSort1 = performance.now()
    await docPage
      .getByRole('option', { name: /Manual/i })
      .first()
      .click()
    await docPage.evaluate(
      () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
    )
    const sortManualMs = round2(performance.now() - tSort1)
    await docPage.keyboard.press('Escape')

    await docContext.close()

    // Measure hover prefetch request count & inactive-doc cache usage on 4 unvisited root rows
    const prefetchContext = await browser.newContext({ viewport: { width: 1440, height: 900 } })
    const prefetchPage = await prefetchContext.newPage()
    await prefetchPage.goto(baseUrl, { waitUntil: 'networkidle' })
    await prefetchPage.locator('[data-testid="page-tree"] [role="treeitem"]').first().waitFor({
      state: 'visible',
      timeout: 30_000
    })

    const prefetchIds = ['page-00000', 'page-00001', 'page-00002', 'page-00003']
    let prefetchHoverRequests = 0
    let prefetchRehoverRequests = 0
    let prefetchCacheBytes = 0
    let countingRehover = false
    const prefetchReads: Promise<void>[] = []
    prefetchPage.on('response', (res) => {
      const url = new URL(res.url())
      if (
        res.request().method() === 'GET' &&
        prefetchIds.some((id) => url.pathname === `/api/pages/${id}`)
      ) {
        if (countingRehover) {
          prefetchRehoverRequests += 1
        } else {
          prefetchHoverRequests += 1
          prefetchReads.push(
            res
              .body()
              .then((buf) => {
                prefetchCacheBytes += buf.byteLength
              })
              .catch(() => {})
          )
        }
      }
    })

    for (const id of prefetchIds) {
      await prefetchPage.locator(`[role="treeitem"][data-page-id="${id}"]`).hover()
      await prefetchPage.waitForTimeout(260)
    }
    await prefetchPage.waitForLoadState('networkidle')
    await Promise.all(prefetchReads)

    countingRehover = true
    for (const id of prefetchIds) {
      await prefetchPage.locator(`[role="treeitem"][data-page-id="${id}"]`).hover()
      await prefetchPage.waitForTimeout(260)
    }
    await prefetchContext.close()

    const treeTimes = loadSamples.map((s) => s.firstTreeRenderMs)
    const sortedDocs = [...docOpenSamplesMs].sort((a, b) => a - b)

    return {
      tier,
      loadSamples,
      firstTreeMedianMs: round2(percentile(treeTimes, 0.5)),
      firstTreeP95Ms: round2(percentile(treeTimes, 0.95)),
      listRequestCount: loadSamples[0]?.listRequestCount ?? 0,
      listWireBytes: loadSamples[0]?.listWireBytes ?? 0,
      treeEndpointCount: loadSamples[0]?.treeEndpointCount ?? 0,
      treeWireBytes: loadSamples[0]?.treeWireBytes ?? 0,
      totalPagesWireBytes: loadSamples[0]?.totalPagesWireBytes ?? 0,
      docOpenSamplesMs,
      docOpenMinMs: sortedDocs[0] ?? 0,
      docOpenMedianMs: round2(percentile(docOpenSamplesMs, 0.5)),
      docOpenP95Ms: round2(percentile(docOpenSamplesMs, 0.95)),
      docOpenMaxMs: sortedDocs[sortedDocs.length - 1] ?? 0,
      visibleDomRowCount,
      filterApplyMs,
      filterClearMs,
      sortTitleAscMs,
      sortManualMs,
      prefetchHoverRequests,
      prefetchRehoverRequests,
      prefetchCacheBytes
    }
  } finally {
    await browser.close()
    await stopServer(server)
    removeDirBestEffort(workRoot)
  }
}

async function main(): Promise<void> {
  if (!existsSync(EXE_PATH)) {
    throw new Error(`Missing release binary at ${EXE_PATH}; run cargo build --release first`)
  }
  if (!existsSync(join(WEB_DIR, 'index.html'))) {
    throw new Error(`Missing built web assets at ${WEB_DIR}; run bun run build:web first`)
  }

  const providedSeedDir = parseSeedDirArg()
  const seedDir = providedSeedDir ?? join(tmpdir(), `rtwiki-stage2-b0-seeds-${Date.now()}`)
  ensureCorpora(seedDir)

  const results: TierResult[] = []
  try {
    for (const tier of TIERS) {
      const res = await measureTier(tier, join(seedDir, `${tier}.sqlite`))
      results.push(res)
    }
  } finally {
    if (!providedSeedDir) {
      removeDirBestEffort(seedDir)
    }
  }
  console.log(JSON.stringify({ capturedAt: new Date().toISOString(), results }, null, 2))
}

await main()
