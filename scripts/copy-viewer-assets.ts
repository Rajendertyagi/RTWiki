/**
 * Copies pdf.js's optional local assets into the web build so the File Note
 * viewer is fully offline: CMap tables (CJK), standard fonts, JPX/ICC decoders
 * and ICC profiles. The browser requests them from the same-origin URL named
 * by VIEWER_PDF_ASSETS_URL; the React viewer and this script share the folder
 * constant so the two cannot drift.
 *
 * The PDF worker itself is emitted by Vite from pdfjs-dist and needs no copy.
 * No CDN fallback is enabled anywhere — see the viewer component.
 */
import { cpSync, existsSync, mkdirSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { VIEWER_PDF_ASSETS_DIR } from '../src/web/features/file-note/viewer-config.js'

const repoRoot = join(import.meta.dir, '..')
const sourceRoot = join(repoRoot, 'node_modules', 'pdfjs-dist')
const destination = join(repoRoot, 'build', 'web', VIEWER_PDF_ASSETS_DIR)
const folders = ['cmaps', 'standard_fonts', 'wasm', 'iccs'] as const

mkdirSync(destination, { recursive: true })
for (const folder of folders) {
  const source = join(sourceRoot, folder)
  if (!existsSync(source)) {
    console.warn(`Viewer asset folder missing from pdfjs-dist: ${folder}`)
    continue
  }
  cpSync(source, join(destination, folder), { recursive: true })
}
console.log(`Copied pdf.js assets to ${destination}`)

// Ship the notices with the portable build. `build/web` is staged beside the
// executable by scripts/ci/package-desktop.ps1, so these files travel with the app.
const webRoot = join(repoRoot, 'build', 'web')
cpSync(join(repoRoot, 'NOTICE'), join(webRoot, 'NOTICE.txt'))

const licencePackages = [
  '@p10node/office-engine',
  '@p10node/plantuml',
  '@p10node/graphviz',
  '@viz-js/viz',
  '@plantuml/core',
  'pdfjs-dist',
  'dompurify'
] as const
const licenceDestination = join(webRoot, 'licenses')
mkdirSync(licenceDestination, { recursive: true })
for (const name of licencePackages) {
  const packageDir = join(repoRoot, 'node_modules', ...name.split('/'))
  const target = join(licenceDestination, name.replace('/', '--'))
  const licenceFiles = existsSync(packageDir)
    ? readdirSync(packageDir).filter((file) => /^(LICENSE|NOTICE|COPYING)/i.test(file))
    : []

  // Some packages ship no licence file in node_modules. A checked-in
  // fallback under licenses/<package>/ keeps the portable build compliant.
  const fallbackDir = join(repoRoot, 'licenses', name.replace('/', '--'))
  const fallbackFiles =
    licenceFiles.length === 0 && existsSync(fallbackDir)
      ? readdirSync(fallbackDir).filter((file) => /^(LICENSE|NOTICE|COPYING)/i.test(file))
      : []

  const sourceDir = licenceFiles.length > 0 ? packageDir : fallbackDir
  const files = licenceFiles.length > 0 ? licenceFiles : fallbackFiles
  if (files.length === 0) {
    console.warn(`No licence files found for ${name}; skipping empty directory`)
    continue
  }

  mkdirSync(target, { recursive: true })
  for (const file of files) {
    cpSync(join(sourceDir, file), join(target, file))
  }
}
console.log(`Copied ${licencePackages.length} package notice(s) to ${licenceDestination}`)

// office-engine bundles third-party code whose notices live in
// dist/THIRD_PARTY_LICENSES.txt rather than a root LICENSE (ADR-038).
const thirdPartySource = join(
  repoRoot,
  'node_modules',
  '@p10node',
  'office-engine',
  'dist',
  'THIRD_PARTY_LICENSES.txt'
)
if (existsSync(thirdPartySource)) {
  const target = join(licenceDestination, '@p10node--office-engine')
  mkdirSync(target, { recursive: true })
  cpSync(thirdPartySource, join(target, 'THIRD_PARTY_LICENSES.txt'))
}
