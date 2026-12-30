#Requires -Version 7
<#
.SYNOPSIS
  Starts the packaged RTWiki DESKTOP application and verifies it end to end.

.DESCRIPTION
  Copies the staged desktop package (RTWiki.exe shell and web/) to an
  isolated run directory, launches only the captured shell executable from a
  different working directory, and verifies the full lifecycle. The shell
  serves the HTTP backend in-process: the listener on port 8080 must be owned
  by the shell itself, the private-working-set metric covers the shell only, a
  second shell instance attaches instead of starting a second server, and the
  token-protected shutdown stops the backend cleanly while the shell survives.
  Cleans up only the exact PIDs it created. Diagnostics are written to the
  diagnostics directory on failure and any shutdown token found in them is
  redacted.

.PARAMETER PackageDir
  Staged desktop package directory (RTWiki.exe beside web/).

.PARAMETER ShellExe
  Built shell binary (src-tauri/target/release/rtwiki.exe) for identity check.

.PARAMETER RunDir
  Working area; receives the extracted application tree and process cwd.

.PARAMETER DiagDir
  Diagnostics output directory (identity hashes, stdout/stderr captures).
#>
param(
  [Parameter(Mandatory = $true)] [string] $PackageDir,
  [Parameter(Mandatory = $true)] [string] $ShellExe,
  [Parameter(Mandatory = $true)] [string] $RunDir,
  [Parameter(Mandatory = $true)] [string] $DiagDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# The shell starts the embedded Rust backend in-process; this smoke exercises
# exactly that single-process model.
$Port = 8080
$Base = "http://127.0.0.1:$Port"
$out      = Join-Path $DiagDir 'desktop-smoke.out.txt'
$err      = Join-Path $DiagDir 'desktop-smoke.err.txt'
$identity = Join-Path $DiagDir 'desktop-identity.txt'

foreach ($req in @($ShellExe)) {
  if (-not (Test-Path $req -PathType Leaf)) { throw "Build binary not found: $req" }
}
$stagedShell = Join-Path $PackageDir 'RTWiki.exe'
if (-not (Test-Path $stagedShell -PathType Leaf)) { throw "Staged binary not found: $stagedShell" }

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
$webDir  = Join-Path $appDir 'web'
if (-not (Test-Path $exe -PathType Leaf)) { throw 'Copied tree is missing RTWiki.exe' }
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

# Executable identity: build and staged trees must be byte-identical.
$hShellBuild = (Get-FileHash $ShellExe -Algorithm SHA256).Hash
$hShellApp = (Get-FileHash $exe -Algorithm SHA256).Hash
$identityLines = @("SHELL_BUILD=$hShellBuild", "SHELL_EXTRACTED=$hShellApp")
$identityLines | Set-Content $identity
if ($hShellBuild -ne $hShellApp) { throw 'SHELL IDENTITY MISMATCH' }
Write-Host 'IDENTITY OK: shell matches its build output'

# A1 proof: the shell must be a GUI-subsystem (2) PE image, so Windows never
# creates a console window for it. The shell is made GUI by the
# windows_subsystem attribute in src-tauri/src/main.rs.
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
Write-Host 'A1 SUBSYSTEM OK: shell PE subsystem=2 (GUI, no console window)'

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

# Collect descendant WebView2 (msedgewebview2.exe) PIDs spawned by the RTWiki shell.
function Get-WebView2DescendantPids([int] $RootPid) {
  $all = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name -ErrorAction SilentlyContinue)
  if ($all.Count -eq 0) { return @() }
  $byParent = @{}
  foreach ($proc in $all) {
    $ppid = [int] $proc.ParentProcessId
    if (-not $byParent.ContainsKey($ppid)) { $byParent[$ppid] = [System.Collections.Generic.List[object]]::new() }
    $byParent[$ppid].Add($proc)
  }
  $queue = [System.Collections.Generic.Queue[int]]::new()
  $visited = [System.Collections.Generic.HashSet[int]]::new()
  $queue.Enqueue($RootPid)
  [void] $visited.Add($RootPid)
  $webviewPids = [System.Collections.Generic.List[int]]::new()
  while ($queue.Count -gt 0) {
    $curr = $queue.Dequeue()
    if (-not $byParent.ContainsKey($curr)) { continue }
    foreach ($child in $byParent[$curr]) {
      $cid = [int] $child.ProcessId
      if ($visited.Add($cid)) {
        $queue.Enqueue($cid)
        if ($child.Name -ieq 'msedgewebview2.exe') {
          $webviewPids.Add($cid)
        }
      }
    }
  }
  return @($webviewPids)
}

# Measure the RTWiki shell (locked §4.9 metric) plus separate informational
# WebView2 descendant and combined Private Working Set totals.
function Write-RamMetrics([string] $Startup, [int] $ShellPid) {
  try {
    $shellMib = Get-PrivateWorkingSetMib -ProcessId $ShellPid
    Write-Host ("METRIC private_working_set_shell_mib={0} startup={1} pid={2}" -f (Format-Mib $shellMib), $Startup, $ShellPid)
    Write-Host ("METRIC private_working_set_mib={0} startup={1} processes=1" -f (Format-Mib $shellMib), $Startup)

    $wv2Pids = @(Get-WebView2DescendantPids -RootPid $ShellPid)
    $wv2Mib = 0.0
    $wv2Measured = 0
    foreach ($wv2Pid in $wv2Pids) {
      try {
        $wv2Mib += Get-PrivateWorkingSetMib -ProcessId $wv2Pid
        $wv2Measured += 1
      } catch { }
    }
    $combinedMib = $shellMib + $wv2Mib
    Write-Host ("METRIC private_working_set_webview2_mib={0} startup={1} processes={2}" -f (Format-Mib $wv2Mib), $Startup, $wv2Measured)
    Write-Host ("METRIC private_working_set_combined_mib={0} startup={1} processes={2}" -f (Format-Mib $combinedMib), $Startup, (1 + $wv2Measured))
  } catch {
    Write-Host ("METRIC private_working_set_shell_mib=unavailable startup={0} pid={1}" -f $Startup, $ShellPid)
    Write-Host "METRIC private_working_set_mib=unavailable startup=$Startup"
    Write-Host "METRIC private_working_set_webview2_mib=unavailable startup=$Startup"
    Write-Host "METRIC private_working_set_combined_mib=unavailable startup=$Startup"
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
  Write-Host 'READY OK: shell serves /health in-process; /health reports ok'

  # Prove who owns the port: the captured shell itself, serving the Rust
  # backend in-process - not some other RTWiki.exe or a leftover server.
  $listener = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
  if (-not $listener) { throw 'No listener on port after readiness' }
  $listenerPid = $listener[0].OwningProcess
  if ($listenerPid -ne $p.Id) {
    throw "Port owner PID $listenerPid is not the captured shell PID $($p.Id); the shell must serve in-process"
  }
  $expectedShell = [IO.Path]::GetFullPath($exe)
  $actualShell = [IO.Path]::GetFullPath((Get-Process -Id $listenerPid -ErrorAction Stop).Path)
  if ($actualShell -ine $expectedShell) { throw "Shell path mismatch: $actualShell != $expectedShell" }
  Write-Host "PROCESS TREE OK: shell PID $($p.Id) serves $Port in-process (embedded backend)"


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
  # dialog. Wait for the frontend's app_ready log before sending WM_CLOSE so the
  # assertion tests the P2-6 close dialog rather than cold mount timing.
  $askBody = '{"closeBehavior":"ask","rememberCloseChoice":false}'
  Invoke-WebRequest "$Base/api/settings/desktop" -Method PUT -Body $askBody `
    -Headers @{ 'Content-Type' = 'application/json' } -UseBasicParsing | Out-Null

  $shellLog = Join-Path $appDir 'logs/rtwiki-shell.log'
  $readyDeadline = (Get-Date).AddSeconds(30)
  $spaReady = $false
  while ((Get-Date) -lt $readyDeadline) {
    if ((Test-Path $shellLog -PathType Leaf) -and
        (Select-String -Path $shellLog -SimpleMatch 'app_ready invoked' -Quiet)) {
      $spaReady = $true
      break
    }
    Start-Sleep -Milliseconds 250
  }
  if (-not $spaReady) { throw 'A2: frontend app_ready never logged' }
  Write-Host 'A2 READY OK: frontend mounted and armed close-request reconciliation'

  # Locked RAM metric (§4.9): Private Working Set of the RTWiki shell and its
  # WebView2 children, sampled after `app_ready invoked` so both cold and warm
  # launches use the same WebView2 readiness condition.
  Write-RamMetrics -Startup 'cold' -ShellPid $p.Id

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
  if (-not $stillOwner -or $stillOwner[0].OwningProcess -ne $listenerPid) {
    throw 'First shell lost port ownership after second shell launch'
  }
  Write-Host "SINGLE-INSTANCE OK: second shell exited 0; shell PID $listenerPid still owns $Port"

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
  if (-not $stopped) { throw "shell backend did not stop within 10s after authorized shutdown" }
  Write-Host 'SHUTDOWN OK: shell backend stopped cleanly on authorized request'

  # The shell must survive its backend going away (tray stays resident): the
  # in-process listener stops, the shell process itself stays.
  $p.Refresh()
  if ($p.HasExited) { throw "Shell exited after backend shutdown (code $($p.ExitCode))" }
  Write-Host "SHELL SURVIVES OK: shell PID $($p.Id) still running after shell backend shutdown"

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

  # A3 proof: ownership is a process relationship, not a marker. A shell
  # starts and serves; killing it forcibly (Task Manager equivalent) must take
  # the in-process listener down with it, leaving no orphan holding the port.
  if ($null -ne $p) {
    $p.Refresh()
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
  }
  Start-Sleep -Seconds 2

  $ownerP = $null
  try {
    # --- kill the shell, its listener must die with it ---
    $preWarmAppReadyCount = 0
    if (Test-Path $shellLog -PathType Leaf) {
      $preWarmAppReadyCount = @(Select-String -Path $shellLog -SimpleMatch 'app_ready invoked').Count
    }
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
    if (-not $ownerListener) { throw 'A3: owner shell has no listener' }
    $a3ListenerPid = $ownerListener[0].OwningProcess
    # Warm startup: this shell starts on the database the first run created.
    Write-Host "METRIC time_to_health_ms=$($warmWatch.ElapsedMilliseconds) startup=warm"
    if ($a3ListenerPid -ne $ownerP.Id) {
      throw "A3: listener PID $a3ListenerPid is not the owner shell PID $($ownerP.Id)"
    }
    $warmReadyDeadline = (Get-Date).AddSeconds(30)
    $warmSpaReady = $false
    while ((Get-Date) -lt $warmReadyDeadline) {
      if ((Test-Path $shellLog -PathType Leaf) -and
          (@(Select-String -Path $shellLog -SimpleMatch 'app_ready invoked').Count -gt $preWarmAppReadyCount)) {
        $warmSpaReady = $true
        break
      }
      Start-Sleep -Milliseconds 250
    }
    if (-not $warmSpaReady) { throw 'A3: warm frontend app_ready never logged' }
    Write-RamMetrics -Startup 'warm' -ShellPid $ownerP.Id
    Write-Host "A3 OWNER OK: shell $($ownerP.Id) serves $Port in-process"

    # Kill the shell forcibly.
    Stop-Process -Id $ownerP.Id -Force -ErrorAction SilentlyContinue
    $ownerP | Wait-Process -Timeout 20 -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 3
    $listenerAfter = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if ($listenerAfter) { throw 'A3: port still has a listener after the shell was killed' }
    Write-Host 'A3 IN-PROCESS OK: the listener died with the shell; no orphan'

    # The borrow rule (BackendStart::ExistingInstance -> BackendEntry::Borrowed)
    # needs a server started outside the shell; a second shell cannot be one
    # (the single-instance plugin exits it), so it is covered by the Rust
    # integration test `an_existing_rtwiki_instance_is_borrowed_and_nothing_is_created`
    # in src-tauri/tests/shell_backend.rs instead.
    Write-Host 'A3 BORROW SKIPPED: covered by the shell_backend integration test'
  } finally {
    if ($null -ne $ownerP) {
      $ownerP.Refresh()
      if (-not $ownerP.HasExited) { Stop-Process -Id $ownerP.Id -Force -ErrorAction SilentlyContinue }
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
  # Cleanup touches only the exact PIDs this script created. The shell has no
  # child to hunt: killing the shell releases its in-process listener.
  foreach ($proc in @($secondP, $p)) {
    if ($null -ne $proc) {
      $proc.Refresh()
      if (-not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
      }
    }
  }
  Start-Sleep -Seconds 2
  $lingering = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
  if ($lingering) { Write-Warning "Port $Port still has a listener after cleanup" }
  else { Write-Host 'CLEANUP OK: all created processes gone, port released' }
}
