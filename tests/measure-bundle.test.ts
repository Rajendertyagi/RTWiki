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

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) rmSync(dir, { recursive: true, force: true })
  }
})

describe('parseEntryAssets', () => {
  test('extracts module scripts, modulepreloads, and entry stylesheets from index.html', () => {
    const html = `<!doctype html>
<html>
  <head>
    <script type="module" crossorigin src="/assets/index-abc.js"></script>
    <link rel="modulepreload" crossorigin href="/assets/vendor-123.js">
    <link rel="stylesheet" crossorigin href="/assets/index-def.css">
    <link rel="icon" href="/assets/favicon.png">
  </head>
</html>`
    const { entryJsNames, entryCssNames } = parseEntryAssets(html)
    expect([...entryJsNames].sort()).toEqual(['index-abc.js', 'vendor-123.js'])
    expect([...entryCssNames]).toEqual(['index-def.css'])
  })
})

describe('measureWebBuild', () => {
  test('classifies entry JS/CSS, lazy JS/CSS, workers/WASM, and pdf-assets accurately', () => {
    const webDir = makeTempDir()
    const assetsDir = join(webDir, 'assets')
    const pdfWasmDir = join(webDir, 'pdf-assets', 'wasm')
    mkdirSync(assetsDir, { recursive: true })
    mkdirSync(pdfWasmDir, { recursive: true })

    writeFileSync(
      join(webDir, 'index.html'),
      `<!doctype html><html><head>
        <script type="module" src="/assets/index-1.js"></script>
        <link rel="modulepreload" href="/assets/shared-2.js">
        <link rel="stylesheet" href="/assets/index-1.css">
      </head></html>`
    )

    writeFileSync(join(assetsDir, 'index-1.js'), 'console.log("entry")')
    writeFileSync(join(assetsDir, 'shared-2.js'), 'export const x = 1')
    writeFileSync(join(assetsDir, 'lazy-page.js'), 'export const lazy = 2')
    writeFileSync(join(assetsDir, 'index-1.css'), 'body{margin:0}')
    writeFileSync(join(assetsDir, 'lazy-editor.css'), '.editor{padding:4px}')
    writeFileSync(join(assetsDir, 'graphviz-worker-aaa.js'), 'self.onmessage=()=>{}')
    writeFileSync(join(assetsDir, 'viz-bbb.js'), 'export const viz = true')
    writeFileSync(join(assetsDir, 'pdf.worker.min-ccc.mjs'), 'export default {}')
    writeFileSync(join(assetsDir, 'office-engine.worker-ddd.js'), 'self.onmessage=()=>{}')
    writeFileSync(join(webDir, 'diagram-runtime.js'), 'window.__diag=1')
    writeFileSync(join(webDir, 'render-compiler-worker.js'), 'self.__rc=1')
    writeFileSync(join(pdfWasmDir, 'openjpeg.wasm'), new Uint8Array([0, 97, 115, 109]))

    const report = measureWebBuild(webDir)
    expect(report.entryJs.map((a) => a.name)).toEqual(['index-1.js', 'shared-2.js'])
    expect(report.lazyJs.map((a) => a.name)).toEqual(['lazy-page.js'])
    expect(report.entryCss.map((a) => a.name)).toEqual(['index-1.css'])
    expect(report.lazyCss.map((a) => a.name)).toEqual(['lazy-editor.css'])
    expect(report.workerAndWasm.map((a) => a.name)).toEqual([
      'assets/graphviz-worker-aaa.js',
      'assets/office-engine.worker-ddd.js',
      'assets/pdf.worker.min-ccc.mjs',
      'assets/viz-bbb.js',
      'diagram-runtime.js',
      'render-compiler-worker.js'
    ])
    expect(report.pdfAssets.count).toBe(1)
    expect(report.pdfAssets.rawBytes).toBe(4)
    expect(report.totals.allJs.count).toBe(3)
    expect(report.totals.allCss.count).toBe(2)
    expect(report.totals.workerAndWasm.count).toBe(7)
  })

  test('throws when build/web/assets or index.html is missing', () => {
    const emptyDir = makeTempDir()
    expect(() => measureWebBuild(emptyDir)).toThrow(/assets directory not found/)
  })
})
