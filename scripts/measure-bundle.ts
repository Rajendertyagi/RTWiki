/**
 * Informational bundle-size measurement for the built web application.
 *
 * Measures production assets emitted under `build/web/`:
 * - Legacy `JS TOTAL`: every `.js` file directly in `build/web/assets/` (preserves
 *   original pre-WP-3A measurement semantics, including worker `.js` and excluding `.mjs`)
 * - HTML-referenced JS (`<script>` + `<link rel="modulepreload">` in `build/web/index.html`)
 * - Non-entry JS (remaining non-worker `.js`/`.mjs` chunks in `build/web/assets/`;
 *   note that runtime startup may still dynamically import a subset of these)
 * - HTML-referenced CSS (`<link rel="stylesheet">` in `build/web/index.html`)
 * - Non-entry CSS (remaining `.css` chunks in `build/web/assets/`)
 * - Worker / WASM / runtime assets (`diagram-runtime.js`, `render-compiler-worker.js`,
 *   `graphviz-worker-*.js`, `viz-*.js`, `pdf.worker*.mjs`, `office-engine.worker*.js`,
 *   `*.wasm`, and `pdf-assets/*`)
 *
 * - Informational only: there is deliberately no size threshold.
 * - Exits non-zero when the expected build output or any HTML-referenced entry asset
 *   cannot be found.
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
  htmlEntryJs: AssetMeasurement[]
  nonEntryJs: AssetMeasurement[]
  htmlEntryCss: AssetMeasurement[]
  nonEntryCss: AssetMeasurement[]
  workerAndWasm: AssetMeasurement[]
  pdfAssets: CategoryTotals
  totals: {
    /** Original JS TOTAL semantics: every `.js` directly in `build/web/assets/`. */
    legacyAssetsJs: CategoryTotals
    htmlEntryJs: CategoryTotals
    nonEntryJs: CategoryTotals
    /** Categorized non-worker app JS (`htmlEntryJs + nonEntryJs`, includes `.mjs`). */
    appJs: CategoryTotals
    htmlEntryCss: CategoryTotals
    nonEntryCss: CategoryTotals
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
  const assetFileSet = new Set(assetFiles)

  const missingRefs: string[] = []
  for (const ref of [...entryJsNames, ...entryCssNames].sort()) {
    if (!assetFileSet.has(ref)) missingRefs.push(ref)
  }
  if (missingRefs.length > 0) {
    throw new Error(
      `Bundle measurement failed: index.html references missing asset(s) in ${assetsDir}: ${missingRefs.join(', ')}`
    )
  }

  const legacyAssetsJs: AssetMeasurement[] = []
  const htmlEntryJs: AssetMeasurement[] = []
  const nonEntryJs: AssetMeasurement[] = []
  const htmlEntryCss: AssetMeasurement[] = []
  const nonEntryCss: AssetMeasurement[] = []
  const workerAndWasm: AssetMeasurement[] = []

  for (const name of assetFiles) {
    const full = join(assetsDir, name)
    let measured: AssetMeasurement | null = null
    if (name.endsWith('.js')) {
      measured = measureFile(full, name)
      legacyAssetsJs.push(measured)
    }
    if (isWorkerOrWasmAsset(name)) {
      workerAndWasm.push(
        measured ? { ...measured, name: `assets/${name}` } : measureFile(full, `assets/${name}`)
      )
      continue
    }
    if (name.endsWith('.js') || name.endsWith('.mjs')) {
      const m = measured ?? measureFile(full, name)
      if (entryJsNames.has(name)) htmlEntryJs.push(m)
      else nonEntryJs.push(m)
      continue
    }
    if (name.endsWith('.css')) {
      const m = measureFile(full, name)
      if (entryCssNames.has(name)) htmlEntryCss.push(m)
      else nonEntryCss.push(m)
    }
  }

  if (legacyAssetsJs.length === 0 && htmlEntryJs.length + nonEntryJs.length === 0) {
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

  const legacyAssetsJsTotals = sumMeasurements(legacyAssetsJs)
  const htmlEntryJsTotals = sumMeasurements(htmlEntryJs)
  const nonEntryJsTotals = sumMeasurements(nonEntryJs)
  const htmlEntryCssTotals = sumMeasurements(htmlEntryCss)
  const nonEntryCssTotals = sumMeasurements(nonEntryCss)
  const workerTotals = sumTotals(sumMeasurements(workerAndWasm), pdfAssets)

  return {
    htmlEntryJs,
    nonEntryJs,
    htmlEntryCss,
    nonEntryCss,
    workerAndWasm,
    pdfAssets,
    totals: {
      legacyAssetsJs: legacyAssetsJsTotals,
      htmlEntryJs: htmlEntryJsTotals,
      nonEntryJs: nonEntryJsTotals,
      appJs: sumTotals(htmlEntryJsTotals, nonEntryJsTotals),
      htmlEntryCss: htmlEntryCssTotals,
      nonEntryCss: nonEntryCssTotals,
      allCss: sumTotals(htmlEntryCssTotals, nonEntryCssTotals),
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

  const t = report.totals
  console.log(formatLine('HTML-REFERENCED JS', t.htmlEntryJs))
  console.log(formatLine('NON-ENTRY JS', t.nonEntryJs))
  console.log(formatLine('APP JS TOTAL (non-worker .js/.mjs)', t.appJs))
  console.log(
    `JS TOTAL: raw=${t.legacyAssetsJs.rawBytes} gzip=${t.legacyAssetsJs.gzipBytes} (legacy all assets/*.js, files=${t.legacyAssetsJs.count})`
  )
  console.log(formatLine('HTML-REFERENCED CSS', t.htmlEntryCss))
  console.log(formatLine('NON-ENTRY CSS', t.nonEntryCss))
  console.log(`CSS TOTAL: raw=${t.allCss.rawBytes} gzip=${t.allCss.gzipBytes}`)
  for (const item of report.workerAndWasm) {
    console.log(`WORKER/WASM ${item.name}: raw=${item.rawBytes} gzip=${item.gzipBytes}`)
  }
  console.log(formatLine('PDF ASSETS (pdf-assets/*)', report.pdfAssets))
  console.log(formatLine('WORKER/WASM TOTAL', t.workerAndWasm))

  // Surface the totals as a check-run annotation: job logs require
  // authentication, annotations are readable without it.
  if (process.env.GITHUB_ACTIONS === 'true') {
    console.log(
      `::notice title=Bundle totals::legacyJsTotal=${t.legacyAssetsJs.rawBytes}B (gz ${t.legacyAssetsJs.gzipBytes}B) htmlEntryJs=${t.htmlEntryJs.rawBytes}B nonEntryJs=${t.nonEntryJs.rawBytes}B htmlEntryCss=${t.htmlEntryCss.rawBytes}B nonEntryCss=${t.nonEntryCss.rawBytes}B workerWasm=${t.workerAndWasm.rawBytes}B`
    )
  }

  // Append a markdown summary when running inside GitHub Actions.
  const summaryPath = process.env.GITHUB_STEP_SUMMARY
  if (summaryPath) {
    const table = [
      '### Web bundle measurement (informational)',
      '',
      '| Category | Files | Raw bytes | Gzip bytes |',
      '|---|---:|---:|---:|',
      `| Legacy JS Total (all \`assets/*.js\`) | ${t.legacyAssetsJs.count} | ${t.legacyAssetsJs.rawBytes} | ${t.legacyAssetsJs.gzipBytes} |`,
      `| HTML-referenced JS | ${t.htmlEntryJs.count} | ${t.htmlEntryJs.rawBytes} | ${t.htmlEntryJs.gzipBytes} |`,
      `| Non-entry JS (non-worker \`.js\`/\`.mjs\`) | ${t.nonEntryJs.count} | ${t.nonEntryJs.rawBytes} | ${t.nonEntryJs.gzipBytes} |`,
      `| HTML-referenced CSS | ${t.htmlEntryCss.count} | ${t.htmlEntryCss.rawBytes} | ${t.htmlEntryCss.gzipBytes} |`,
      `| Non-entry CSS | ${t.nonEntryCss.count} | ${t.nonEntryCss.rawBytes} | ${t.nonEntryCss.gzipBytes} |`,
      `| Workers / WASM / pdf-assets | ${t.workerAndWasm.count} | ${t.workerAndWasm.rawBytes} | ${t.workerAndWasm.gzipBytes} |`,
      ''
    ].join('\n')
    appendFileSync(summaryPath, table)
  }
}

if (import.meta.main) {
  runCli()
}
