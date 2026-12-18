#Requires -Version 7
<#
.SYNOPSIS
  Starts the packaged RTWiki DESKTOP application and verifies it end to end.

.DESCRIPTION
  Copies the staged desktop package (RTWiki.exe shell, RTWikiServer.exe
  sidecar, web/) to an isolated run directory, launches only the captured
  shell executable from a different working directory, and verifies the full
  lifecycle: the shell spawns the sidecar, the sidecar owns port 8080 as a
  child of the shell, runtime directories and the startup log are created, a
  second shell instance attaches instead of starting a second server, and the
  token-protected shutdown stops the server cleanly while the shell survives.
  Cleans up only the exact PIDs it created. Diagnostics are written to the
  diagnostics directory on failure and any shutdown token found in them is
  redacted.

.PARAMETER PackageDir
  Staged desktop package directory (RTWiki.exe + RTWikiServer.exe beside web/).

.PARAMETER ShellExe
  Built shell binary (src-tauri/target/release/rtwiki.exe) for identity check.

.PARAMETER ServerExe
  Built server binary (build/server/RTWiki.exe) for sidecar identity check.

.PARAMETER RunDir
  Working area; receives the extracted application tree and process cwd.

.PARAMETER DiagDir
  Diagnostics output directory (identity hashes, stdout/stderr captures).
#>
param(
  [Parameter(Mandatory = $true)] [string] $PackageDir,
  [Parameter(Mandatory = $true)] [string] $ShellExe,
  [Parameter(Mandatory = $true)] [string] $ServerExe,
  [Parameter(Mandatory = $true)] [string] $RunDir,
  [Parameter(Mandatory = $true)] [string] $DiagDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# After the Phase 9 cutover the shell starts the embedded Rust backend by
# default. This script's process-tree, ownership and shutdown assertions are
# written for the retained rollback process model (the owner's 2026-12-16
# constraint keeps the Bun sidecar and its supervision in the tree), so it
# deliberately selects it. The embedded path is exercised end to end by
# scripts/verify-compiled-e2e.ts against the packaged application.
$env:RTWIKI_SHELL_BACKEND = 'sidecar'

$Port = 8080
$Base = "http://127.0.0.1:$Port"
$out      = Join-Path $DiagDir 'desktop-smoke.out.txt'
$err      = Join-Path $DiagDir 'desktop-smoke.err.txt'
$identity = Join-Path $DiagDir 'desktop-identity.txt'

foreach ($req in @($ShellExe, $ServerExe)) {
  if (-not (Test-Path $req -PathType Leaf)) { throw "Build binary not found: $req" }
}
$stagedShell = Join-Path $PackageDir 'RTWiki.exe'
$stagedSidecar = Join-Path $PackageDir 'RTWikiServer.exe'
foreach ($req in @($stagedShell, $stagedSidecar)) {
  if (-not (Test-Path $req -PathType Leaf)) { throw "Staged binary not found: $req" }
}

# Fresh run and diagnostics directories.
foreach ($d in @($RunDir, $DiagDir)) {
  if (Test-Path $d) { Remove-Item -Recurse -Force $d }
  New-Item -ItemType Directory -Force -Path $d | Out-Null
}
$appDir  = Join-Path $RunDir 'app'   # extracted application tree
$workDir = Join-Path $RunDir 'work'  # process cwd — deliberately different from app dir
New-Item -ItemType Directory -Force -Path $workDir | Out-Null

# Copy the package without flattening: copy the directory itself, no wildcard.
Copy-Item -Path $PackageDir -Destination $appDir -Recurse -Force

$exe     = Join-Path $appDir 'RTWiki.exe'
$sidecar = Join-Path $appDir 'RTWikiServer.exe'
$webDir  = Join-Path $appDir 'web'
foreach ($req in @($exe, $sidecar)) {
  if (-not (Test-Path $req -PathType Leaf)) { throw "Copied tree is missing $(Split-Path $req -Leaf)" }
}
if (-not (Test-Path (Join-Path $webDir 'index.html') -PathType Leaf)) { throw 'Copied tree is missing web/index.html' }

# The complete web tree must be present in the staged package (this copied
# tree is a faithful copy of it): spellcheck dictionaries, PDF assets, themes,
# licence notices and the generated worker/runtime scripts are all served
# from <exeDir>/web at runtime, so any omission is a shipped-app 404 that the
# health/root checks below cannot catch.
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
  $f = Join-Path $webDir $rel
  if (-not (Test-Path $f -PathType Leaf)) { throw "Copied tree is missing required web file: $rel" }
  if ((Get-Item $f).Length -eq 0) { throw "Copied tree required web file is empty: $rel" }
}
foreach ($rel in $requiredWebDirs) {
  $d = Join-Path $webDir $rel
  if (-not (Test-Path $d -PathType Container)) { throw "Copied tree is missing required web directory: $rel" }
  if (@(Get-ChildItem $d -Recurse -File).Count -lt 1) { throw "Copied tree required web directory is empty: $rel" }
}
if (@(Get-ChildItem (Join-Path $webDir 'themes') -Filter '*.json' -File).Count -lt 1) { throw 'Copied tree has no theme JSON under web/themes' }
Write-Host 'WEB TREE OK: dict/, pdf-assets/ (cmaps, standard_fonts, wasm, iccs), themes/, licenses/, NOTICE.txt, render-compiler-worker.js, diagram-runtime.js present in staged package'

# Executable identity: build, staged and copied trees must be byte-identical.
$hShellBuild = (Get-FileHash $ShellExe -Algorithm SHA256).Hash
$hShellApp = (Get-FileHash $exe -Algorithm SHA256).Hash
$hSidecarBuild = (Get-FileHash $ServerExe -Algorithm SHA256).Hash
$hSidecarApp = (Get-FileHash $sidecar -Algorithm SHA256).Hash
@("SHELL_BUILD=$hShellBuild", "SHELL_EXTRACTED=$hShellApp",
  "SIDECAR_BUILD=$hSidecarBuild", "SIDECAR_EXTRACTED=$hSidecarApp") | Set-Content $identity
if ($hShellBuild -ne $hShellApp) { throw 'SHELL IDENTITY MISMATCH' }
if ($hSidecarBuild -ne $hSidecarApp) { throw 'SIDECAR IDENTITY MISMATCH' }
Write-Host 'IDENTITY OK: shell and sidecar match their build outputs'

# A1 proof: BOTH the shell and the sidecar must be GUI-subsystem (2) PE images,
# so Windows never creates a console window for either. CREATE_NO_WINDOW in
# sidecar.rs is additional defence-in-depth, not the primary control. The shell
# is made GUI by the windows_subsystem attribute in src-tauri/src/main.rs.
function Get-PeSubsystem([string] $Path) {
  $stream = [IO.File]::OpenRead((Resolve-Path $Path))
  try {
    $reader = New-Object IO.BinaryReader($stream)
    $stream.Position = 0x3C
    $peOffset = $reader.ReadInt32()
    $stream.Position = $peOffset + 4 + 20 + 68
    return $reader.ReadUInt16()
  } finally {
    $stream.Dispose()
  }
}
$shellSubsystem = Get-PeSubsystem $exe
if ($shellSubsystem -ne 2) {
  throw "Shell PE subsystem is $shellSubsystem, expected 2 (GUI). Add the windows_subsystem attribute to src-tauri/src/main.rs"
}
$sidecarSubsystem = Get-PeSubsystem $sidecar
if ($sidecarSubsystem -ne 2) {
  throw "Sidecar PE subsystem is $sidecarSubsystem, expected 2 (GUI). Add hideConsole:true in scripts/build.ts"
}
Write-Host "A1 SUBSYSTEM OK: shell and sidecar PE subsystem=2 (GUI, no console window)"

# --- Non-gating performance metrics -----------------------------------------
# The owner-locked RAM metric (PLAN_RUST_BACKEND_MIGRATION §4.9) is Windows
# Private Working Set, read through GetProcessMemoryInfo with
# PROCESS_MEMORY_COUNTERS_EX2 (plain PROCESS_MEMORY_COUNTERS does not expose
# it). Startup time is process start -> first successful /health response.
# These METRIC lines are recorded, never asserted: a slow or memory-heavy run
# does not fail this smoke test.
if (-not ('RtwikiProcessMemory' -as [type])) {
  Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class RtwikiProcessMemory
{
    [StructLayout(LayoutKind.Sequential)]
    private struct PROCESS_MEMORY_COUNTERS_EX2
    {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
        public UIntPtr PrivateWorkingSetSize;
        public ulong SharedCommitUsage;
    }

    [DllImport("psapi.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetProcessMemoryInfo(IntPtr hProcess, ref PROCESS_MEMORY_COUNTERS_EX2 counters, uint cb);

    public static ulong GetPrivateWorkingSetBytes(IntPtr hProcess)
    {
        var counters = new PROCESS_MEMORY_COUNTERS_EX2();
        counters.cb = (uint)Marshal.SizeOf(typeof(PROCESS_MEMORY_COUNTERS_EX2));
        if (!GetProcessMemoryInfo(hProcess, ref counters, counters.cb))
        {
            throw new Win32Exception(Marshal.GetLastWin32Error());
        }
        return counters.PrivateWorkingSetSize.ToUInt64();
    }
}
'@
}

function Format-Mib([double] $Mib) {
  return $Mib.ToString('0.00', [System.Globalization.CultureInfo]::InvariantCulture)
}

function Get-PrivateWorkingSetMib([int] $ProcessId) {
  $proc = Get-Process -Id $ProcessId -ErrorAction Stop
  try {
    return [RtwikiProcessMemory]::GetPrivateWorkingSetBytes($proc.Handle) / 1MB
  } finally {
    $proc.Dispose()
  }
}

# Sum ONLY the RTWiki shell and its RTWikiServer sidecar(s). WebView2
# (msedgewebview2.exe) children are Chromium processes, not RTWiki code, and
# are never counted: the metric names its candidate PIDs explicitly instead of
# walking the process tree.
function Write-RamMetrics([string] $Startup, [int] $ShellPid, [int[]] $SidecarPids) {
  $totalMib = 0.0
  $measured = 0
  $missing = 0
  $seen = [System.Collections.Generic.HashSet[int]]::new()
  foreach ($candidatePid in (@($ShellPid) + @($SidecarPids))) {
    if (-not $candidatePid -or -not $seen.Add([int] $candidatePid)) { continue }
    $role = if ([int] $candidatePid -eq $ShellPid) { 'shell' } else { 'sidecar' }
    try {
      $mib = Get-PrivateWorkingSetMib -ProcessId ([int] $candidatePid)
      $totalMib += $mib
      $measured++
      Write-Host ("METRIC private_working_set_{0}_mib={1} startup={2} pid={3}" -f $role, (Format-Mib $mib), $Startup, $candidatePid)
    } catch {
      $missing++
      Write-Host ("METRIC private_working_set_{0}_mib=unavailable startup={1} pid={2}" -f $role, $Startup, $candidatePid)
    }
  }
  if ($measured -gt 0) {
    $partial = ''
    if ($missing -gt 0) { $partial = ' partial=true' }
    Write-Host ("METRIC private_working_set_mib={0} startup={1} processes={2}{3}" -f (Format-Mib $totalMib), $Startup, $measured, $partial)
  } else {
    Write-Host "METRIC private_working_set_mib=unavailable startup=$Startup"
  }
}

$p = $null
$secondP = $null
$shutdownToken = $null
try {
  # Port must be free before launch; report any owner without terminating it.
  $preOwner = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
  if ($preOwner) {
    $ownerPid = $preOwner[0].OwningProcess
    $proc = Get-Process -Id $ownerPid -ErrorAction SilentlyContinue
    Write-Host "PORT OWNER: PID=$ownerPid NAME=$($proc.Name)"
    throw "Port $Port already occupied by PID $ownerPid before launch"
  }

  # Launch only the captured shell, from a different working directory.
  # The stopwatch starts with the process: time_to_health_ms covers startup
  # from launch to the first successful /health response.
  $startupWatch = [System.Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process -FilePath $exe -WorkingDirectory $workDir `
        -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
  Write-Host "CAPTURED SHELL PID=$($p.Id) PATH=$exe"

  # Readiness poll: refresh process state each iteration; fail fast on exit.
  $ready = $false
  for ($i = 0; $i -lt 60; $i++) {
    $p.Refresh()
    if ($p.HasExited) { throw "Captured shell PID $($p.Id) exited early (code $($p.ExitCode)) before becoming ready" }
    try {
      $r = Invoke-WebRequest "$Base/health" -UseBasicParsing -TimeoutSec 2
      if ($r.StatusCode -eq 200) { $startupWatch.Stop(); $ready = $true; break }
    } catch { }
    Start-Sleep -Seconds 1
  }
  if (-not $ready) { throw "Server did not become ready within 60s (captured shell PID $($p.Id))" }
  # First launch runs on a fresh run directory, so this is the cold startup
  # (empty database, migrations applied). Recorded, never gated.
  Write-Host "METRIC time_to_health_ms=$($startupWatch.ElapsedMilliseconds) startup=cold"
  Write-Host 'READY OK: shell spawned the sidecar; /health reports ok'

  # Prove the port is owned by the sidecar, which is a child of the shell.
  $listener = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
  if (-not $listener) { throw 'No listener on port after readiness' }
  $serverPid = $listener[0].OwningProcess
  $serverProc = Get-CimInstance Win32_Process -Filter "ProcessId = $serverPid" -ErrorAction Stop
  if ($serverProc.Name -ne 'RTWikiServer.exe') { throw "Port owner is $($serverProc.Name), expected RTWikiServer.exe" }
  if ($serverProc.ParentProcessId -ne $p.Id) {
    throw "Sidecar PID $serverPid is not a child of shell PID $($p.Id) (parent $($serverProc.ParentProcessId))"
  }
  $expectedSidecar = [IO.Path]::GetFullPath($sidecar)
  $actualSidecar = [IO.Path]::GetFullPath((Get-Process -Id $serverPid -ErrorAction Stop).Path)
  if ($actualSidecar -ine $expectedSidecar) { throw "Sidecar path mismatch: $actualSidecar != $expectedSidecar" }
  Write-Host "PROCESS TREE OK: shell PID $($p.Id) owns sidecar PID $serverPid which owns $Port"

  # Locked RAM metric (§4.9): Private Working Set of the shell + sidecar only.
  Write-RamMetrics -Startup 'cold' -ShellPid $p.Id -SidecarPids @($serverPid)

  # Runtime directories must be created by the application itself.
  foreach ($rel in @('data', 'data/attachments', 'data/backups', 'logs')) {
    if (-not (Test-Path (Join-Path $appDir $rel) -PathType Container)) {
      throw "Application did not create runtime directory: $rel"
    }
  }
  Write-Host 'RUNTIME DIRS OK: data/, data/attachments/, data/backups/, logs/ created by application'

  # Startup log: must exist, be non-empty, valid JSONL, contain startup.
  $logPath = Join-Path $appDir 'logs/rtwiki.log'
  if (-not (Test-Path $logPath -PathType Leaf)) { throw 'Application did not create logs/rtwiki.log' }
  if ((Get-Item $logPath).Length -le 0) { throw 'logs/rtwiki.log exists but is empty' }
  $startupSeen = $false
  foreach ($line in Get-Content $logPath) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    try { $null = $line | ConvertFrom-Json } catch { throw 'logs/rtwiki.log contains an invalid JSONL line' }
    if (($line | ConvertFrom-Json).event -eq 'startup') { $startupSeen = $true }
  }
  if (-not $startupSeen) { throw 'startup event missing from logs/rtwiki.log' }
  Write-Host 'LOG OK: logs/rtwiki.log valid JSONL with startup event'

  $root = Invoke-WebRequest "$Base/" -UseBasicParsing
  if ($root.StatusCode -ne 200) { throw "GET / returned $($root.StatusCode)" }
  if ([string]::IsNullOrWhiteSpace($root.Content)) { throw 'GET / returned empty HTML' }
  Write-Host 'ROOT OK: GET / serves the SPA'

  # A2 proof: with closeBehavior="ask", clicking X must show the in-app close
  # dialog. The Rust shell only emits rtwiki:close-request when the frontend's
  # close_dialog_ready handshake has armed it; this asserts the real dialog is
  # visible through Windows UI Automation, then cancels it so the shell lives on.
  $askBody = '{"closeBehavior":"ask","rememberCloseChoice":false}'
  Invoke-WebRequest "$Base/api/settings/desktop" -Method PUT -Body $askBody `
    -Headers @{ 'Content-Type' = 'application/json' } -UseBasicParsing | Out-Null

  # The frontend arms the handshake on mount. On a loaded CI runner that mount
  # can outlast the shell's 1.5s retry window, after which the shell hides to
  # tray and no dialog ever appears. Wait for the explicit readiness log before
  # clicking X so the assertion tests the dialog, not mount timing.
  $shellLog = Join-Path $appDir 'logs/rtwiki-shell.log'
  $readyDeadline = (Get-Date).AddSeconds(30)
  $handshakeArmed = $false
  while ((Get-Date) -lt $readyDeadline) {
    if ((Test-Path $shellLog -PathType Leaf) -and
        (Select-String -Path $shellLog -SimpleMatch 'close_dialog_ready invoked' -Quiet)) {
      $handshakeArmed = $true
      break
    }
    Start-Sleep -Milliseconds 250
  }
  if (-not $handshakeArmed) { throw 'A2: frontend close_dialog_ready handshake never armed' }
  Write-Host 'A2 HANDSHAKE OK: frontend armed the close dialog listener'

  $p.Refresh()
  if (-not $p.CloseMainWindow()) { throw 'A2: could not send WM_CLOSE to the shell' }

  # Poll the UI Automation tree instead of a single fixed-delay lookup: tree
  # population is not deterministic on a shared runner.
  Add-Type -AssemblyName UIAutomationClient
  Add-Type -AssemblyName UIAutomationTypes
  $uiRoot = [System.Windows.Automation.AutomationElement]::RootElement
  $dialogCondition = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::NameProperty, 'Close RTWiki?')
  $dialogDeadline = (Get-Date).AddSeconds(15)
  $dialog = $null
  while ((Get-Date) -lt $dialogDeadline) {
    $dialog = $uiRoot.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $dialogCondition)
    if ($dialog) { break }
    Start-Sleep -Milliseconds 250
  }
  if (-not $dialog) { throw 'A2: close dialog did not appear when X was clicked' }
  Write-Host 'A2 DIALOG OK: close dialog appeared when X was clicked'
  # Dismiss with Cancel so the shell stays resident for the remaining checks.
  $cancelCondition = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::NameProperty, 'Cancel')
  $cancel = $dialog.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cancelCondition)
  if ($cancel) {
    $invoke = $cancel.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    $invoke.Invoke()
  } else {
    # No Cancel element exposed: the dialog's own Escape handler closes it.
    $p.Refresh()
    if (-not $p.HasExited) { $p.CloseMainWindow() | Out-Null }
  }
  Start-Sleep -Seconds 1

  # Second shell instance must attach (single-instance) and exit cleanly.
  $secondP = Start-Process -FilePath $exe -WorkingDirectory $workDir `
             -NoNewWindow -PassThru -RedirectStandardOutput (Join-Path $DiagDir 'desktop-second.out.txt') `
             -RedirectStandardError (Join-Path $DiagDir 'desktop-second.err.txt')
  $secondP | Wait-Process -Timeout 20 -ErrorAction SilentlyContinue
  $secondP.Refresh()
  if (-not $secondP.HasExited) { throw "Second shell instance did not exit within 20s (PID $($secondP.Id))" }
  if ($secondP.ExitCode -ne 0) { throw "Second shell instance exited with code $($secondP.ExitCode)" }
  $stillOwner = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
  if (-not $stillOwner -or $stillOwner[0].OwningProcess -ne $serverPid) {
    throw 'First sidecar lost port ownership after second shell launch'
  }
  Write-Host "SINGLE-INSTANCE OK: second shell exited 0; sidecar PID $serverPid still owns $Port"

  # Authorized shutdown through the token-protected endpoint.
  $noToken = Invoke-WebRequest "$Base/api/shutdown" -Method POST -UseBasicParsing -SkipHttpErrorCheck
  if ($noToken.StatusCode -ne 403) { throw "POST /api/shutdown without token returned $($noToken.StatusCode), expected 403" }
  $tokenRes = Invoke-WebRequest "$Base/api/shutdown/token" -UseBasicParsing
  $shutdownToken = ($tokenRes.Content | ConvertFrom-Json).token
  if ([string]::IsNullOrWhiteSpace($shutdownToken)) { throw 'Shutdown token empty' }
  $shutdown = Invoke-WebRequest "$Base/api/shutdown" -Method POST `
               -Headers @{ 'X-RTWiki-Shutdown-Token' = $shutdownToken } -UseBasicParsing -SkipHttpErrorCheck
  if ($shutdown.StatusCode -ne 202) { throw "Authorized shutdown returned $($shutdown.StatusCode), expected 202" }

  $stopped = $false
  for ($i = 0; $i -lt 10; $i++) {
    Start-Sleep -Seconds 1
    try { Invoke-WebRequest "$Base/health" -UseBasicParsing -TimeoutSec 1 | Out-Null } catch { $stopped = $true; break }
  }
  if (-not $stopped) { throw 'Sidecar did not stop within 10s after authorized shutdown' }
  Write-Host 'SHUTDOWN OK: sidecar stopped cleanly on authorized request'

  # The shell must survive its sidecar going away (tray stays resident).
  $p.Refresh()
  if ($p.HasExited) { throw "Shell exited after sidecar shutdown (code $($p.ExitCode))" }
  Write-Host "SHELL SURVIVES OK: shell PID $($p.Id) still running after sidecar shutdown"

  # Post-shutdown log assertions: completion persisted, token never leaked.
  $completeSeen = $false
  foreach ($line in (Get-Content $logPath -ErrorAction SilentlyContinue)) {
    try { $null = $line | ConvertFrom-Json } catch { throw 'logs/rtwiki.log has an invalid JSONL line after shutdown' }
    $entry = $line | ConvertFrom-Json
    if ($entry.event -eq 'shutdown_complete') { $completeSeen = $true }
    if ($shutdownToken -and $line.Contains($shutdownToken)) { throw 'Shutdown token leaked into logs/rtwiki.log' }
  }
  if (-not $completeSeen) { throw 'shutdown_complete event missing after authorized shutdown' }
  Write-Host 'LOG FINAL OK: shutdown_complete persisted; shutdown token absent'

  # A3 proof (new design): ownership is a process relationship, not a marker.
  #   1. A shell starts and owns a sidecar via a Windows Job Object.
  #   2. The shell is killed forcibly (Task Manager equivalent). The OS must
  #      terminate the sidecar with it — no orphan, no marker involved.
  #   3. A standalone server is started (as browser mode would). A shell launched
  #      against it must USE it but never stop it — the borrowed-server rule.
  if ($null -ne $p) {
    $p.Refresh()
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
  }
  Start-Sleep -Seconds 2

  $ownerP = $null
  $borrowShellP = $null
  $standaloneP = $null
  $a3SidecarPid = $null
  try {
    # --- Part 1: kill the shell, the server must die with it (Job Object) ---
    $warmWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $ownerP = Start-Process -FilePath $exe -WorkingDirectory $workDir `
              -NoNewWindow -PassThru -RedirectStandardOutput (Join-Path $DiagDir 'desktop-a3-owner.out.txt') `
              -RedirectStandardError (Join-Path $DiagDir 'desktop-a3-owner.err.txt')
    $ownerReady = $false
    for ($i = 0; $i -lt 60; $i++) {
      try {
        $r = Invoke-WebRequest "$Base/health" -UseBasicParsing -TimeoutSec 2
        if ($r.StatusCode -eq 200) { $warmWatch.Stop(); $ownerReady = $true; break }
      } catch { }
      Start-Sleep -Seconds 1
    }
    if (-not $ownerReady) { throw 'A3: owner shell did not become ready' }
    $ownerListener = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if (-not $ownerListener) { throw 'A3: owner shell has no sidecar listener' }
    $a3SidecarPid = $ownerListener[0].OwningProcess
    # Warm startup: this shell starts on the database the first run created.
    Write-Host "METRIC time_to_health_ms=$($warmWatch.ElapsedMilliseconds) startup=warm"
    Write-RamMetrics -Startup 'warm' -ShellPid $ownerP.Id -SidecarPids @($a3SidecarPid)
    Write-Host "A3 OWNER OK: shell $($ownerP.Id) owns sidecar PID $a3SidecarPid"

    # Kill the shell forcibly. The Job Object must take the server with it.
    Stop-Process -Id $ownerP.Id -Force -ErrorAction SilentlyContinue
    $ownerP | Wait-Process -Timeout 20 -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 3
    $survivor = Get-Process -Id $a3SidecarPid -ErrorAction SilentlyContinue
    if ($survivor) { throw "A3: sidecar PID $a3SidecarPid survived the shell being killed (Job Object failed)" }
    $listenerAfter = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if ($listenerAfter) { throw 'A3: port still has a listener after the shell was killed' }
    Write-Host "A3 JOB OBJECT OK: sidecar PID $a3SidecarPid died with the shell; no orphan"

    # --- Part 2: a borrowed server is used but never stopped ---
    $standaloneP = Start-Process -FilePath $sidecar -WorkingDirectory $appDir `
                   -ArgumentList '--no-open','--port',"$Port" -PassThru `
                   -RedirectStandardOutput (Join-Path $DiagDir 'desktop-a3-standalone.out.txt') `
                   -RedirectStandardError (Join-Path $DiagDir 'desktop-a3-standalone.err.txt')
    $borrowReady = $false
    for ($i = 0; $i -lt 30; $i++) {
      try {
        $r = Invoke-WebRequest "$Base/health" -UseBasicParsing -TimeoutSec 2
        if ($r.StatusCode -eq 200) { $borrowReady = $true; break }
      } catch { }
      Start-Sleep -Seconds 1
    }
    if (-not $borrowReady) { throw 'A3: standalone server did not become ready' }
    $borrowShellP = Start-Process -FilePath $exe -WorkingDirectory $workDir `
                    -NoNewWindow -PassThru -RedirectStandardOutput (Join-Path $DiagDir 'desktop-a3-borrow.out.txt') `
                    -RedirectStandardError (Join-Path $DiagDir 'desktop-a3-borrow.err.txt')
    Start-Sleep -Seconds 6
    $borrowListener = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if (-not $borrowListener -or $borrowListener[0].OwningProcess -ne $standaloneP.Id) {
      throw 'A3: shell replaced the borrowed server instead of using it'
    }
    Write-Host "A3 BORROW OK: shell uses standalone server PID $($standaloneP.Id) without replacing it"

    # Close the borrowing shell. The borrowed server must survive.
    $setBody = '{"closeBehavior":"quit","rememberCloseChoice":false}'
    Invoke-WebRequest "$Base/api/settings/desktop" -Method PUT -Body $setBody `
      -Headers @{ 'Content-Type' = 'application/json' } -UseBasicParsing | Out-Null
    $borrowShellP.Refresh()
    if (-not $borrowShellP.CloseMainWindow()) { throw 'A3: could not send WM_CLOSE to the borrowing shell' }
    $borrowShellP | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
    $borrowShellP.Refresh()
    if (-not $borrowShellP.HasExited) { throw 'A3: borrowing shell did not exit' }
    Start-Sleep -Seconds 2
    $standaloneAlive = Get-Process -Id $standaloneP.Id -ErrorAction SilentlyContinue
    if (-not $standaloneAlive) { throw 'A3: shell stopped a server it did not start' }
    Write-Host 'A3 BORROW SURVIVES OK: borrowed server still running after the shell closed'
  } finally {
    foreach ($proc in @($ownerP, $borrowShellP, $standaloneP)) {
      if ($null -ne $proc) {
        $proc.Refresh()
        if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
      }
    }
    if ($null -ne $a3SidecarPid) {
      Stop-Process -Id $a3SidecarPid -Force -ErrorAction SilentlyContinue
    }
  }

  Write-Host 'DESKTOP SMOKE TEST PASSED'
} catch {
  $ErrorActionPreference = 'Continue'
  Write-Host "DESKTOP SMOKE FAILURE: $_"
  Write-Host '=== STDOUT ==='
  Get-Content $out -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  $_" }
  Write-Host '=== STDERR ==='
  Get-Content $err -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  $_" }
  Write-Host '=== IDENTITY ==='
  Get-Content $identity -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  $_" }
  throw
} finally {
  try { Copy-Item (Join-Path $appDir 'logs/rtwiki.log') (Join-Path $DiagDir 'rtwiki.log') -Force -ErrorAction SilentlyContinue } catch { }
  if ($shutdownToken) {
    foreach ($f in @($out, $err, (Join-Path $DiagDir 'rtwiki.log'))) {
      if (Test-Path $f) {
        $raw = Get-Content $f -Raw -ErrorAction SilentlyContinue
        if ($raw -and $raw.Contains($shutdownToken)) {
          ($raw -replace [regex]::Escape($shutdownToken), '[REDACTED]') | Set-Content $f -NoNewline -ErrorAction SilentlyContinue
        }
      }
    }
  }
  # Cleanup touches only the exact PIDs this script created, plus the sidecar
  # child the shell spawned (identified as a child of the shell PID).
  $sidecarPid = $null
  if ($null -ne $p) {
    try {
      $child = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($p.Id)" -ErrorAction SilentlyContinue |
        Where-Object Name -eq 'RTWikiServer.exe' | Select-Object -First 1
      if ($child) { $sidecarPid = $child.ProcessId }
    } catch { }
  }
  foreach ($proc in @($secondP, $p)) {
    if ($null -ne $proc) {
      $proc.Refresh()
      if (-not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
      }
    }
  }
  if ($sidecarPid) {
    Stop-Process -Id $sidecarPid -Force -ErrorAction SilentlyContinue
  }
  Start-Sleep -Seconds 2
  $lingering = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
  if ($lingering) { Write-Warning "Port $Port still has a listener after cleanup" }
  else { Write-Host 'CLEANUP OK: all created processes gone, port released' }
}
