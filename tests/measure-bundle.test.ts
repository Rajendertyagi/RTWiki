import { afterEach, describe, expect, test } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { measureWebBuild, parseEntryAssets } from '../scripts/measure-bundle.js'

const tempDirs: string[] = []

function makeTempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), 'rtwiki-measure-bundle-'))
  tempDirs.push(dir)
  return dir
}

function gzipLen(data: string | Uint8Array<ArrayBuffer>): number {
  const buf = typeof data === 'string' ? Buffer.from(data, 'utf8') : data
  return Bun.gzipSync(buf).byteLength
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) rmSync(dir, { recursive: true, force: true })
  }
})

describe('parseEntryAssets', () => {
  test('extracts module scripts, modulepreloads, and entry stylesheets across supported asset path forms', () => {
    const html = `<!doctype html>
<html>
  <head>
    <script type="module" crossorigin src="/assets/index-abc.js"></script>
    <script type="module" src="./assets/rel-script.js"></script>
    <link rel="modulepreload" crossorigin href="assets/vendor-123.js">
    <link rel="stylesheet" crossorigin href="/assets/index-def.css">
    <link rel="stylesheet" href="./assets/rel-style.css">
    <link rel="icon" href="/assets/favicon.png">
  </head>
</html>`
    const { entryJsNames, entryCssNames } = parseEntryAssets(html)
    expect([...entryJsNames].sort()).toEqual(['index-abc.js', 'rel-script.js', 'vendor-123.js'])
    expect([...entryCssNames].sort()).toEqual(['index-def.css', 'rel-style.css'])
  })
})

describe('measureWebBuild', () => {
  test('classifies assets, preserves legacy JS TOTAL semantics, and computes exact raw/gzip totals', () => {
    const webDir = makeTempDir()
    const assetsDir = join(webDir, 'assets')
    const pdfWasmDir = join(webDir, 'pdf-assets', 'wasm')
    mkdirSync(assetsDir, { recursive: true })
    mkdirSync(pdfWasmDir, { recursive: true })

    writeFileSync(
      join(webDir, 'index.html'),
      `<!doctype html><html><head>
        <script type="module" src="/assets/index-1.js"></script>
        <link rel="modulepreload" href="./assets/shared-2.js">
        <link rel="stylesheet" href="assets/index-1.css">
      </head></html>`
    )

    const files: Record<string, string | Uint8Array<ArrayBuffer>> = {
      'index-1.js': 'console.log("entry")',
      'shared-2.js': 'export const x = 1',
      'non-entry-page.js': 'export const lazy = 2',
      'non-entry-esm.mjs': 'export const mjs = 3',
      'index-1.css': 'body{margin:0}',
      'non-entry-editor.css': '.editor{padding:4px}',
      'graphviz-worker-aaa.js': 'self.onmessage=()=>{}',
      'viz-bbb.js': 'export const viz = true',
      'pdf.worker.min-ccc.mjs': 'export default {}',
      'office-engine.worker-ddd.js': 'self.onmessage=()=>{}',
      'standalone-engine.wasm': new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])
    }
    for (const [name, content] of Object.entries(files)) {
      writeFileSync(join(assetsDir, name), content)
    }

    const diagRuntime = 'window.__diag=1'
    const compilerWorker = 'self.__rc=1'
    const pdfWasm = new Uint8Array([0, 97, 115, 109])
    writeFileSync(join(webDir, 'diagram-runtime.js'), diagRuntime)
    writeFileSync(join(webDir, 'render-compiler-worker.js'), compilerWorker)
    writeFileSync(join(pdfWasmDir, 'openjpeg.wasm'), pdfWasm)

    const report = measureWebBuild(webDir)
    expect(report.htmlEntryJs.map((a) => a.name)).toEqual(['index-1.js', 'shared-2.js'])
    expect(report.nonEntryJs.map((a) => a.name)).toEqual(['non-entry-esm.mjs', 'non-entry-page.js'])
    expect(report.htmlEntryCss.map((a) => a.name)).toEqual(['index-1.css'])
    expect(report.nonEntryCss.map((a) => a.name)).toEqual(['non-entry-editor.css'])
    expect(report.workerAndWasm.map((a) => a.name)).toEqual([
      'assets/graphviz-worker-aaa.js',
      'assets/office-engine.worker-ddd.js',
      'assets/pdf.worker.min-ccc.mjs',
      'assets/standalone-engine.wasm',
      'assets/viz-bbb.js',
      'diagram-runtime.js',
      'render-compiler-worker.js'
    ])

    // Legacy JS TOTAL: every `.js` directly in assets/ (includes worker `.js`, excludes `.mjs`)
    const legacyNames = [
      'index-1.js',
      'shared-2.js',
      'non-entry-page.js',
      'graphviz-worker-aaa.js',
      'viz-bbb.js',
      'office-engine.worker-ddd.js'
    ]
    const expectedLegacyRaw = legacyNames.reduce(
      (sum, k) => sum + Buffer.byteLength(files[k] as string, 'utf8'),
      0
    )
    const expectedLegacyGzip = legacyNames.reduce((sum, k) => sum + gzipLen(files[k]), 0)
    expect(report.totals.legacyAssetsJs).toEqual({
      count: legacyNames.length,
      rawBytes: expectedLegacyRaw,
      gzipBytes: expectedLegacyGzip
    })

    // Exact raw/gzip checks for HTML-referenced JS, app JS, CSS, and workers/WASM
    expect(report.totals.htmlEntryJs).toEqual({
      count: 2,
      rawBytes:
        Buffer.byteLength(files['index-1.js'] as string, 'utf8') +
        Buffer.byteLength(files['shared-2.js'] as string, 'utf8'),
      gzipBytes: gzipLen(files['index-1.js']) + gzipLen(files['shared-2.js'])
    })
    expect(report.totals.appJs.count).toBe(4)
    expect(report.totals.allCss).toEqual({
      count: 2,
      rawBytes:
        Buffer.byteLength(files['index-1.css'] as string, 'utf8') +
        Buffer.byteLength(files['non-entry-editor.css'] as string, 'utf8'),
      gzipBytes: gzipLen(files['index-1.css']) + gzipLen(files['non-entry-editor.css'])
    })
    expect(report.pdfAssets).toEqual({
      count: 1,
      rawBytes: pdfWasm.byteLength,
      gzipBytes: gzipLen(pdfWasm)
    })
    expect(report.totals.workerAndWasm.count).toBe(8)
  })

  test('throws when build/web/assets is missing', () => {
    const emptyDir = makeTempDir()
    expect(() => measureWebBuild(emptyDir)).toThrow(/assets directory not found/)
  })

  test('throws when build/web/index.html is missing', () => {
    const webDir = makeTempDir()
    mkdirSync(join(webDir, 'assets'), { recursive: true })
    expect(() => measureWebBuild(webDir)).toThrow(/index\.html not found/)
  })

  test('throws when index.html references a missing entry JS or CSS asset', () => {
    const webDir = makeTempDir()
    const assetsDir = join(webDir, 'assets')
    mkdirSync(assetsDir, { recursive: true })
    writeFileSync(join(assetsDir, 'present.js'), 'console.log(1)')
    writeFileSync(
      join(webDir, 'index.html'),
      `<!doctype html><html><head>
        <script type="module" src="/assets/missing-entry.js"></script>
        <link rel="stylesheet" href="/assets/missing-style.css">
      </head></html>`
    )
    expect(() => measureWebBuild(webDir)).toThrow(
      /missing asset\(s\).*missing-entry\.js.*missing-style\.css/
    )
  })
})
