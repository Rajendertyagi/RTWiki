/**
 * Informational bundle-size measurement for the built web application.
 *
 * Measures production assets emitted under `build/web/`:
 * - Entry JS (initial `<script type="module">` + `<link rel="modulepreload">` in `index.html`)
 * - Lazy JS chunks (remaining non-worker `.js` chunks in `build/web/assets/`)
 * - Entry CSS (`<link rel="stylesheet">` in `build/web/index.html`)
 * - Lazy CSS (remaining `.css` chunks in `build/web/assets/`)
 * - Worker / WASM / runtime assets (`diagram-runtime.js`, `render-compiler-worker.js`,
 *   `graphviz-worker-*.js`, `viz-*.js`, `pdf.worker*.mjs`, `office-engine.worker*.js`,
 *   `*.wasm`, and `pdf-assets/*`)
 *
 * - Informational only: there is deliberately no size threshold.
 * - Exits non-zero only when the expected build output cannot be found,
 *   i.e. when measurement is impossible.
 *
 * Run after `bun run build:web`:
 *   bun scripts/measure-bundle.ts [--json]
 */
import { appendFileSync, existsSync, readdirSync, readFileSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'

export interface AssetMeasurement {
  name: string
  rawBytes: number
  gzipBytes: number
}

export interface CategoryTotals {
  count: number
  rawBytes: number
  gzipBytes: number
}

export interface BundleReport {
  entryJs: AssetMeasurement[]
  lazyJs: AssetMeasurement[]
  entryCss: AssetMeasurement[]
  lazyCss: AssetMeasurement[]
  workerAndWasm: AssetMeasurement[]
  pdfAssets: CategoryTotals
  totals: {
    entryJs: CategoryTotals
    lazyJs: CategoryTotals
    allJs: CategoryTotals
    entryCss: CategoryTotals
    lazyCss: CategoryTotals
    allCss: CategoryTotals
    workerAndWasm: CategoryTotals
  }
}

const WORKER_OR_WASM_ASSET_PATTERNS = [
  /^graphviz-worker-.*\.m?js$/,
  /^viz-.*\.m?js$/,
  /^pdf\.worker.*\.m?js$/,
  /^office-engine\.worker.*\.m?js$/,
  /\.wasm$/
]

const TOP_LEVEL_RUNTIME_FILES = ['diagram-runtime.js', 'render-compiler-worker.js']

export function parseEntryAssets(indexHtml: string): {
  entryJsNames: Set<string>
  entryCssNames: Set<string>
} {
  const entryJsNames = new Set<string>()
  const entryCssNames = new Set<string>()

  const scriptRe = /<script\b[^>]*\bsrc=["'](?:\.?\/)?assets\/([^"']+)["'][^>]*>/gi
  for (const match of indexHtml.matchAll(scriptRe)) {
    if (match[1]) entryJsNames.add(match[1])
  }

  const linkRe = /<link\b[^>]*>/gi
  for (const match of indexHtml.matchAll(linkRe)) {
    const tag = match[0]
    const relMatch = /\brel=["']([^"']+)["']/i.exec(tag)
    const hrefMatch = /\bhref=["'](?:\.?\/)?assets\/([^"']+)["']/i.exec(tag)
    if (!relMatch || !hrefMatch) continue
    const rel = relMatch[1].toLowerCase()
    const file = hrefMatch[1]
    if (rel === 'modulepreload') entryJsNames.add(file)
    if (rel === 'stylesheet') entryCssNames.add(file)
  }

  return { entryJsNames, entryCssNames }
}

function measureFile(filePath: string, displayName: string): AssetMeasurement {
  const raw = readFileSync(filePath)
  const gz = Bun.gzipSync(raw)
  return { name: displayName, rawBytes: raw.byteLength, gzipBytes: gz.byteLength }
}

function sumMeasurements(items: AssetMeasurement[]): CategoryTotals {
  let rawBytes = 0
  let gzipBytes = 0
  for (const item of items) {
    rawBytes += item.rawBytes
    gzipBytes += item.gzipBytes
  }
  return { count: items.length, rawBytes, gzipBytes }
}

function sumTotals(a: CategoryTotals, b: CategoryTotals): CategoryTotals {
  return {
    count: a.count + b.count,
    rawBytes: a.rawBytes + b.rawBytes,
    gzipBytes: a.gzipBytes + b.gzipBytes
  }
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

function isWorkerOrWasmAsset(name: string): boolean {
  return WORKER_OR_WASM_ASSET_PATTERNS.some((re) => re.test(name))
}

export function measureWebBuild(webDir: string): BundleReport {
  const assetsDir = join(webDir, 'assets')
  const indexPath = join(webDir, 'index.html')

  if (!existsSync(assetsDir)) {
    throw new Error(`Bundle measurement failed: assets directory not found: ${assetsDir}`)
  }
  if (!existsSync(indexPath)) {
    throw new Error(`Bundle measurement failed: index.html not found: ${indexPath}`)
  }

  const { entryJsNames, entryCssNames } = parseEntryAssets(readFileSync(indexPath, 'utf8'))
  const assetFiles = readdirSync(assetsDir)
    .filter((name) => statSync(join(assetsDir, name)).isFile())
    .sort()

  const entryJs: AssetMeasurement[] = []
  const lazyJs: AssetMeasurement[] = []
  const entryCss: AssetMeasurement[] = []
  const lazyCss: AssetMeasurement[] = []
  const workerAndWasm: AssetMeasurement[] = []

  for (const name of assetFiles) {
    const full = join(assetsDir, name)
    if (isWorkerOrWasmAsset(name)) {
      workerAndWasm.push(measureFile(full, `assets/${name}`))
      continue
    }
    if (name.endsWith('.js') || name.endsWith('.mjs')) {
      const m = measureFile(full, name)
      if (entryJsNames.has(name)) entryJs.push(m)
      else lazyJs.push(m)
      continue
    }
    if (name.endsWith('.css')) {
      const m = measureFile(full, name)
      if (entryCssNames.has(name)) entryCss.push(m)
      else lazyCss.push(m)
    }
  }

  if (entryJs.length + lazyJs.length === 0) {
    throw new Error('Bundle measurement failed: no .js assets found in build/web/assets')
  }

  for (const runtimeFile of TOP_LEVEL_RUNTIME_FILES) {
    const full = join(webDir, runtimeFile)
    if (existsSync(full) && statSync(full).isFile()) {
      workerAndWasm.push(measureFile(full, runtimeFile))
    }
  }

  const pdfFiles = collectFilesRecursive(join(webDir, 'pdf-assets'))
  const pdfMeasurements = pdfFiles.map((full) =>
    measureFile(full, relative(webDir, full).replace(/\\/g, '/'))
  )
  const pdfAssets = sumMeasurements(pdfMeasurements)

  const entryJsTotals = sumMeasurements(entryJs)
  const lazyJsTotals = sumMeasurements(lazyJs)
  const entryCssTotals = sumMeasurements(entryCss)
  const lazyCssTotals = sumMeasurements(lazyCss)
  const workerTotals = sumTotals(sumMeasurements(workerAndWasm), pdfAssets)

  return {
    entryJs,
    lazyJs,
    entryCss,
    lazyCss,
    workerAndWasm,
    pdfAssets,
    totals: {
      entryJs: entryJsTotals,
      lazyJs: lazyJsTotals,
      allJs: sumTotals(entryJsTotals, lazyJsTotals),
      entryCss: entryCssTotals,
      lazyCss: lazyCssTotals,
      allCss: sumTotals(entryCssTotals, lazyCssTotals),
      workerAndWasm: workerTotals
    }
  }
}

function formatLine(prefix: string, totals: CategoryTotals): string {
  return `${prefix}: files=${totals.count} raw=${totals.rawBytes} gzip=${totals.gzipBytes}`
}

function runCli(): void {
  const repoRoot = join(import.meta.dir, '..')
  const webDir = join(repoRoot, 'build', 'web')
  const jsonMode = process.argv.includes('--json')

  let report: BundleReport
  try {
    report = measureWebBuild(webDir)
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err))
    process.exit(1)
  }

  if (jsonMode) {
    console.log(JSON.stringify(report, null, 2))
    return
  }

  console.log(formatLine('ENTRY JS', report.totals.entryJs))
  console.log(formatLine('LAZY JS', report.totals.lazyJs))
  console.log(`JS TOTAL: raw=${report.totals.allJs.rawBytes} gzip=${report.totals.allJs.gzipBytes}`)
  console.log(formatLine('ENTRY CSS', report.totals.entryCss))
  console.log(formatLine('LAZY CSS', report.totals.lazyCss))
  console.log(
    `CSS TOTAL: raw=${report.totals.allCss.rawBytes} gzip=${report.totals.allCss.gzipBytes}`
  )
  for (const item of report.workerAndWasm) {
    console.log(`WORKER/WASM ${item.name}: raw=${item.rawBytes} gzip=${item.gzipBytes}`)
  }
  console.log(formatLine('PDF ASSETS (pdf-assets/*)', report.pdfAssets))
  console.log(formatLine('WORKER/WASM TOTAL', report.totals.workerAndWasm))

  // Surface the totals as a check-run annotation: job logs require
  // authentication, annotations are readable without it.
  if (process.env.GITHUB_ACTIONS === 'true') {
    const t = report.totals
    console.log(
      `::notice title=Bundle totals::entryJs=${t.entryJs.rawBytes}B (gz ${t.entryJs.gzipBytes}B) lazyJs=${t.lazyJs.rawBytes}B entryCss=${t.entryCss.rawBytes}B lazyCss=${t.lazyCss.rawBytes}B workerWasm=${t.workerAndWasm.rawBytes}B`
    )
  }

  // Append a markdown summary when running inside GitHub Actions.
  const summaryPath = process.env.GITHUB_STEP_SUMMARY
  if (summaryPath) {
    const t = report.totals
    const table = [
      '### Web bundle measurement (informational)',
      '',
      '| Category | Files | Raw bytes | Gzip bytes |',
      '|---|---:|---:|---:|',
      `| Entry JS | ${t.entryJs.count} | ${t.entryJs.rawBytes} | ${t.entryJs.gzipBytes} |`,
      `| Lazy JS | ${t.lazyJs.count} | ${t.lazyJs.rawBytes} | ${t.lazyJs.gzipBytes} |`,
      `| Entry CSS | ${t.entryCss.count} | ${t.entryCss.rawBytes} | ${t.entryCss.gzipBytes} |`,
      `| Lazy CSS | ${t.lazyCss.count} | ${t.lazyCss.rawBytes} | ${t.lazyCss.gzipBytes} |`,
      `| Workers / WASM / pdf-assets | ${t.workerAndWasm.count} | ${t.workerAndWasm.rawBytes} | ${t.workerAndWasm.gzipBytes} |`,
      ''
    ].join('\n')
    appendFileSync(summaryPath, table)
  }
}

if (import.meta.main) {
  runCli()
}
