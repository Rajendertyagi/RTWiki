#Requires -Version 7
<#
.SYNOPSIS
  Stages and validates the portable Windows DESKTOP package for RTWiki.

.DESCRIPTION
  Creates a fresh staging tree containing the Tauri shell (RTWiki.exe) beside
  the Bun server sidecar (RTWikiServer.exe) and web/ (the complete validated
  Vite output tree: index.html, assets/, dict/, pdf-assets/, themes/,
  licenses/, NOTICE.txt, render-compiler-worker.js and diagram-runtime.js),
  per ADR-011. The compiled server serves from <exeDir>/web, so cherry-picking
  files would silently drop runtime assets the shipped app needs. Uses direct
  file/directory copies only — never wildcard patterns, which can flatten the
  web/ folder when the destination does not yet exist. Validates that every
  essential artifact is present and non-empty, rejects unexpected nesting, and
  never creates runtime data/ or logs/ directories (the application owns those).

.PARAMETER ShellExe
  Tauri shell binary, e.g. src-tauri/target/release/rtwiki.exe (renamed to
  RTWiki.exe when staged).

.PARAMETER ServerExe
  Bun server binary, e.g. build/server/RTWiki.exe (staged as RTWikiServer.exe).

.PARAMETER WebDir
  Vite output directory (the complete web tree: index.html, assets/, dict/,
  pdf-assets/, themes/, licenses/, NOTICE.txt and the generated scripts).

.PARAMETER DestDir
  Staging destination, e.g. package/RTWiki-Desktop.
#>
param(
  [Parameter(Mandatory = $true)] [string] $ShellExe,
  [Parameter(Mandatory = $true)] [string] $ServerExe,
  [Parameter(Mandatory = $true)] [string] $WebDir,
  [Parameter(Mandatory = $true)] [string] $DestDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$indexSrc  = Join-Path $WebDir 'index.html'
$assetsSrc = Join-Path $WebDir 'assets'
$themesSrc = Join-Path $WebDir 'themes'

foreach ($f in @($ShellExe, $ServerExe, $indexSrc)) {
  if (-not (Test-Path $f -PathType Leaf)) { throw "Missing build artifact: $f" }
  if ((Get-Item $f).Length -eq 0) { throw "Empty build artifact: $f" }
}
if (-not (Test-Path $WebDir -PathType Container)) { throw "Missing build web directory: $WebDir" }
if (-not (Test-Path $assetsSrc -PathType Container)) { throw "Missing build asset directory: $assetsSrc" }
if (-not (Test-Path $themesSrc -PathType Container)) { throw "Missing build theme directory: $themesSrc" }

# The complete web tree is required at runtime (served from <exeDir>/web):
# spellcheck dictionaries, PDF CMaps/fonts/JPX/ICC assets, themes, licence
# notices and the two generated worker/runtime scripts. Validate the source
# tree before staging so an incomplete build fails here, not in the shipped app.
$requiredWebFiles = @(
  'dict/en.aff',
  'dict/en.dic',
  'NOTICE.txt',
  'render-compiler-worker.js',
  'diagram-runtime.js'
)
$requiredWebDirs = @(
  'pdf-assets/cmaps',
  'pdf-assets/standard_fonts',
  'pdf-assets/wasm',
  'pdf-assets/iccs',
  'themes',
  'licenses'
)
foreach ($rel in $requiredWebFiles) {
  $f = Join-Path $WebDir $rel
  if (-not (Test-Path $f -PathType Leaf)) { throw "Missing build web artifact: $f" }
  if ((Get-Item $f).Length -eq 0) { throw "Empty build web artifact: $f" }
}
foreach ($rel in $requiredWebDirs) {
  $d = Join-Path $WebDir $rel
  if (-not (Test-Path $d -PathType Container)) { throw "Missing build web directory: $d" }
  if (@(Get-ChildItem $d -Recurse -File).Count -lt 1) { throw "Empty build web directory: $d" }
}

# Fresh staging tree.
if (Test-Path $DestDir) { Remove-Item -Recurse -Force $DestDir }
$webDest = Join-Path $DestDir 'web'
New-Item -ItemType Directory -Force -Path $webDest | Out-Null

# Direct copies only — no wildcards (wildcard + non-existent destination can
# flatten web/, which broke frontendDistDir resolution; see CI history).
# Copy the ENTIRE web tree contents (every top-level entry), not cherry-picked
# files: the compiled server serves whatever sits under <exeDir>/web, and any
# entry omitted here is a runtime 404 in the shipped package.
Copy-Item $ShellExe  -Destination (Join-Path $DestDir 'RTWiki.exe')       -Force
Copy-Item $ServerExe -Destination (Join-Path $DestDir 'RTWikiServer.exe') -Force
foreach ($entry in Get-ChildItem $WebDir) {
  Copy-Item $entry.FullName -Destination $webDest -Recurse -Force
}

# Validate staged essentials.
$shellDest   = Join-Path $DestDir 'RTWiki.exe'
$sidecarDest = Join-Path $DestDir 'RTWikiServer.exe'
$indexDest   = Join-Path $webDest 'index.html'
$assetsDest  = Join-Path $webDest 'assets'
$themesDest  = Join-Path $webDest 'themes'
foreach ($f in @($shellDest, $sidecarDest, $indexDest)) {
  if (-not (Test-Path $f -PathType Leaf)) { throw "Staging failed: $f missing" }
  if ((Get-Item $f).Length -eq 0) { throw "Staging failed: $f empty" }
}

$assetFiles = Get-ChildItem $assetsDest -File
$jsAssets  = @($assetFiles | Where-Object Name -like '*.js')
$cssAssets = @($assetFiles | Where-Object Name -like '*.css')
if ($jsAssets.Count -lt 1) { throw 'Staging failed: no JS asset under web/assets' }
if ($cssAssets.Count -lt 1) { throw 'Staging failed: no CSS asset under web/assets' }
if (@(Get-ChildItem $themesDest -Filter '*.json' -File).Count -lt 1) { throw 'Staging failed: no theme JSON under web/themes' }
foreach ($a in ($jsAssets + $cssAssets)) {
  if ($a.Length -le 0) { throw "Staging failed: empty asset $($a.Name)" }
}

# Every required web file/directory validated in the source must have landed
# in the staged tree, non-empty.
foreach ($rel in $requiredWebFiles) {
  $f = Join-Path $webDest $rel
  if (-not (Test-Path $f -PathType Leaf)) { throw "Staging failed: $f missing" }
  if ((Get-Item $f).Length -eq 0) { throw "Staging failed: $f empty" }
}
foreach ($rel in $requiredWebDirs) {
  $d = Join-Path $webDest $rel
  if (-not (Test-Path $d -PathType Container)) { throw "Staging failed: $d missing" }
  if (@(Get-ChildItem $d -Recurse -File).Count -lt 1) { throw "Staging failed: $d empty" }
}

# Reject unexpected nesting / stray content.
if (Test-Path (Join-Path $DestDir 'index.html')) { throw 'Unexpected nesting: index.html at package root' }
if (Test-Path (Join-Path $webDest 'web')) { throw 'Unexpected nesting: nested web/web directory' }
foreach ($rel in @('data', 'logs')) {
  if (Test-Path (Join-Path $DestDir $rel)) { throw "Staging must not contain runtime directory: $rel" }
}
$topLevel = (Get-ChildItem $DestDir | ForEach-Object Name | Sort-Object) -join ','
if ($topLevel -ne 'RTWiki.exe,RTWikiServer.exe,web') { throw "Unexpected package root contents: $topLevel" }

$shellSize = (Get-Item $shellDest).Length
$sidecarSize = (Get-Item $sidecarDest).Length
$webFiles = @(Get-ChildItem $webDest -Recurse -File)
$totalBytes = ($webFiles | Measure-Object Length -Sum).Sum + $shellSize + $sidecarSize
Write-Host "DESKTOP PACKAGE STAGED: $DestDir"
Write-Host "  RTWiki.exe        $shellSize bytes"
Write-Host "  RTWikiServer.exe  $sidecarSize bytes"
Write-Host "  web/index.html    $((Get-Item $indexDest).Length) bytes"
Write-Host "  web/assets        $($assetFiles.Count) files"
Write-Host "  web (complete)    $($webFiles.Count) files ($([Math]::Round($totalBytes / 1MB, 1)) MB total package)"
Write-Host "  web/themes        $(@(Get-ChildItem $themesDest -Filter '*.json' -File).Count) theme files"
