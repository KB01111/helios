<#
.SYNOPSIS
Exercises the taskbar takeover and every way back to Windows on a disposable PC, and times each recovery.

.DESCRIPTION
Drives the real helios-guard.exe against a stand-in owner process (a sleeping PowerShell), so neither Helios Desktop
nor the hub has to run. Each scenario changes Explorer's taskbar the way Helios does and then takes a way back:

  start-ack            Preparing -> Active: time until the guard's ack, then the result checked from outside.
  release              The owner lets go: time until the taskbar is back, its state restored, the record gone.
  owner-killed         The shell dies (Stop-Process -Force on the owner).
  guard-killed         The guard dies; the owner cleans up with --recover --no-marker.
  guard-killed-adopt   The guard dies; a new guard adopts its record and later restores the true original.
  both-dead            Owner and guard die; Helios Recovery (no arguments, as Start runs it) restores.
  both-dead-next-start Owner and guard die; the next start's --only-stale restores.
  explorer-restart     Explorer is killed and restarts; the guard hides the new taskbar again, then restores.
  autohide-was-on      Auto-hide was already on: nothing is changed back.
  user-changed         The user turns auto-hide off mid-takeover: the guard releases and keeps that choice.
  user-changed-from-on The user turns auto-hide off after a takeover that did not have to enable it.
  rapid-toggles        Ten start/release cycles in a row.
  competing-owners     A hub guard while Desktop's takeover is live is refused; it succeeds once Desktop lets go.

A recovery passes when the primary taskbar is visible again, its auto-hide state is the expected one and no record
is left, within -BudgetMilliseconds (5000 by default) of the trigger. The report records the measured times
separately from that budget.

Whatever happens, the script puts back the taskbar state it found (state and visibility) before it exits.

THIS CHANGES EXPLORER'S TASKBAR. Run it only on a disposable or test PC (a VM, a CI runner) and pass -Disposable to
say so; without it the script exits with 2 and changes nothing.

.PARAMETER Guard
helios-guard.exe to test.

.PARAMETER Report
Where to write the JSON report.

.PARAMETER Scenario
Run only these scenarios.

.PARAMETER Evaluate
Judge a saved report instead of running anything (no -Disposable needed).

.OUTPUTS
Exit code 0 when every scenario passed, 1 when any failed, 2 when refused, 3 when blocked (no Explorer taskbar here).
#>
[CmdletBinding(DefaultParameterSetName = 'Run')]
param(
    [Parameter(ParameterSetName = 'Run', Mandatory)][string]$Guard,
    [Parameter(ParameterSetName = 'Run')][string]$Report = 'takeover-recovery.json',
    [Parameter(ParameterSetName = 'Run')][string[]]$Scenario,
    [Parameter(ParameterSetName = 'Run')][int]$BudgetMilliseconds = 5000,
    [Parameter(ParameterSetName = 'Run')][switch]$Disposable,
    [Parameter(ParameterSetName = 'Evaluate', Mandatory)][string]$Evaluate
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

function Get-Verdict($report) {
    # PASS only when every scenario ran and passed; BLOCKED when the environment could not run them at all.
    if ($report.blocked) { return 'BLOCKED' }
    $results = @($report.scenarios)
    if ($results.Count -eq 0) { return 'NOT RUN' }
    if (@($results | Where-Object { $_.result -ne 'PASS' }).Count -gt 0) { return 'FAIL' }
    return 'PASS'
}

if ($PSCmdlet.ParameterSetName -eq 'Evaluate') {
    $saved = Get-Content $Evaluate -Raw | ConvertFrom-Json
    $verdict = Get-Verdict $saved
    Write-Host "takeover-recovery: $verdict"
    exit $(switch ($verdict) { 'PASS' { 0 } 'BLOCKED' { 3 } default { 1 } })
}

if (-not $Disposable) {
    Write-Host 'Refusing: this script changes Explorer''s taskbar. Run it on a disposable or test PC with -Disposable.'
    exit 2
}

$Guard = (Resolve-Path $Guard).Path

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HeliosTaskbarProbe {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct APPBARDATA { public int cbSize; public IntPtr hWnd; public uint uCallbackMessage; public uint uEdge; public RECT rc; public IntPtr lParam; }
    [StructLayout(LayoutKind.Sequential)] public struct MONITORINFO { public int cbSize; public RECT rcMonitor; public RECT rcWork; public uint dwFlags; }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr GetProp(IntPtr hwnd, string name);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hwnd, int cmd);
    [DllImport("shell32.dll")] public static extern UIntPtr SHAppBarMessage(uint msg, ref APPBARDATA data);
    [DllImport("user32.dll")] public static extern IntPtr MonitorFromPoint(POINT pt, uint flags);
    [DllImport("user32.dll")] public static extern bool GetMonitorInfo(IntPtr monitor, ref MONITORINFO info);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    // Like the guard, skip Helios's hidden notification host even while it lingers after release.
    public static IntPtr Tray() {
        IntPtr after = IntPtr.Zero;
        for (int i = 0; i < 16; i++) {
            after = FindWindowEx(IntPtr.Zero, after, "Shell_TrayWnd", null);
            if (after == IntPtr.Zero || GetProp(after, "HeliosTrayHost") == IntPtr.Zero) return after;
        }
        return IntPtr.Zero;
    }
    public static bool TaskbarVisible() { IntPtr t = Tray(); return t != IntPtr.Zero && IsWindowVisible(t); }
    public static uint State() { var d = new APPBARDATA(); d.cbSize = Marshal.SizeOf(d); return (uint)SHAppBarMessage(4, ref d); }
    public static void SetState(uint state) { var d = new APPBARDATA(); d.cbSize = Marshal.SizeOf(d); d.hWnd = Tray(); d.lParam = (IntPtr)state; SHAppBarMessage(10, ref d); }
    public static void ShowTaskbar() { IntPtr t = Tray(); if (t != IntPtr.Zero) ShowWindowAsync(t, 8); }
    public static int[] Primary() {
        var info = new MONITORINFO(); info.cbSize = Marshal.SizeOf(info);
        GetMonitorInfo(MonitorFromPoint(new POINT(), 1), ref info);
        return new[] { info.rcMonitor.Left, info.rcMonitor.Top, info.rcMonitor.Right, info.rcMonitor.Bottom,
                       info.rcWork.Left, info.rcWork.Top, info.rcWork.Right, info.rcWork.Bottom };
    }
}
'@
# Physical pixels, as the guard sees them (PER_MONITOR_AWARE_V2). Ignored when the process already chose.
[void][HeliosTaskbarProbe]::SetProcessDpiAwarenessContext([IntPtr]-4)

$data = Join-Path ([IO.Path]::GetTempPath()) "helios-takeover-$PID"
New-Item -ItemType Directory -Force $data | Out-Null
$record = Join-Path $data 'taskbar-guard.json'
$log = Join-Path $data 'taskbar-guard.log'
$reserve = @(60, 90)
$original = @{ state = [HeliosTaskbarProbe]::State(); visible = [HeliosTaskbarProbe]::TaskbarVisible() }
$script:events = 0
$results = [System.Collections.Generic.List[object]]::new()

function Start-Owner {
    Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile', '-Command', 'Start-Sleep 900' `
        -WindowStyle Hidden -PassThru
}

function New-Events {
    $script:events++
    $n = "$PID.$script:events"
    @{
        release = "Local\HeliosTaskbarGuard.Release.$n"
        ack = "Local\HeliosTaskbarGuard.Ack.$n"
        releaseHandle = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Local\HeliosTaskbarGuard.Release.$n")
        ackHandle = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Local\HeliosTaskbarGuard.Ack.$n")
    }
}

function Start-Guard($owner, $events, [string]$kind = 'desktop', [int[]]$reserveArg = $reserve) {
    $arguments = @('--owner', $owner.Id, '--kind', $kind, '--record', "`"$record`"", '--reserve',
        "$($reserveArg[0]),$($reserveArg[1])", '--release', $events.release, '--ack', $events.ack)
    Start-Process -FilePath $Guard -ArgumentList $arguments -PassThru
}

function Wait-Until([scriptblock]$condition, [int]$timeoutMs) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt $timeoutMs) {
        if (& $condition) { return $watch.ElapsedMilliseconds }
        Start-Sleep -Milliseconds 20
    }
    return $null
}

function Test-Active {
    $p = [HeliosTaskbarProbe]::Primary()
    (-not [HeliosTaskbarProbe]::TaskbarVisible()) -and (([HeliosTaskbarProbe]::State() -band 1) -eq 1) -and
        ($p[5] -ge $p[1] + $reserve[0]) -and ($p[7] -le $p[3] - $reserve[1])
}

function Test-RecordGone {
    # Windows can deny access while deletion is pending. Wait-Until should
    # retry that state, never count it as evidence that the file is gone.
    try {
        [void][IO.File]::GetAttributes($record)
        return $false
    } catch [IO.FileNotFoundException] {
        return $true
    } catch [UnauthorizedAccessException] {
        return $false
    } catch [IO.IOException] {
        # A sharing violation or delete-pending error also leaves removal unconfirmed.
        if (($_.Exception.HResult -band 0xffff) -in 32, 303) { return $false }
        throw
    }
}

function Test-Restored([uint32]$state) {
    [HeliosTaskbarProbe]::TaskbarVisible() -and ([HeliosTaskbarProbe]::State() -eq $state) -and (Test-RecordGone)
}

function Add-Result($name, $pass, $ms, $detail) {
    $results.Add([pscustomobject]@{ name = $name; result = $(if ($pass) { 'PASS' } else { 'FAIL' }); ms = $ms; detail = $detail })
    Write-Host ("{0,-22} {1,-5} {2,6} ms  {3}" -f $name, $(if ($pass) { 'PASS' } else { 'FAIL' }), $ms, $detail)
}

function Stop-Quietly($process) {
    if ($process -and -not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
}

# A takeover that reached Active, for the scenarios that then break it. Returns owner, guard, events and ack time.
function Start-Takeover([string]$kind = 'desktop') {
    $owner = Start-Owner
    $events = New-Events
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $guardProcess = Start-Guard $owner $events $kind
    $acked = $events.ackHandle.WaitOne($BudgetMilliseconds + 4000)
    $ackMs = $watch.ElapsedMilliseconds
    # Verified from outside too: a guard that never took over would make every "restored" check pass trivially.
    $ready = $acked -and $null -ne (Wait-Until { (Test-Active) -and (Test-Path $record) } 2000)
    @{ owner = $owner; guard = $guardProcess; events = $events; ackMs = $ackMs; acked = $acked; ready = $ready }
}

# Fails the scenario (and cleans up) when its takeover never became active; returns whether it may go on.
function Confirm-Takeover($t, [string]$name) {
    if ($t.ready) { return $true }
    Add-Result $name $false $null "the takeover never became active (acked=$($t.acked)); nothing to recover from"
    $t.events.releaseHandle.Set() | Out-Null
    if (-not $t.guard.WaitForExit(10000)) { Stop-Quietly $t.guard }
    Stop-Quietly $t.owner
    return $false
}

# -Discover leaves out --record, so the guard has to find the journal the way Helios Recovery does (HELIOS_DATA_DIR
# here, then the package and %LOCALAPPDATA% folders).
function Invoke-Recover([string[]]$extra, [switch]$Discover) {
    $arguments = @('--recover', '--quiet') + $(if ($Discover) { @() } else { @('--record', "`"$record`"") }) + $extra
    $previous = $env:HELIOS_DATA_DIR
    $env:HELIOS_DATA_DIR = $data
    try { $process = Start-Process -FilePath $Guard -ArgumentList $arguments -PassThru }
    finally { $env:HELIOS_DATA_DIR = $previous }
    $process.WaitForExit(40000) | Out-Null
    $process
}

function Clear-TestTakeover {
    $failures = [Collections.Generic.List[string]]::new()
    try {
        foreach ($process in (Get-Process helios-guard -ErrorAction SilentlyContinue)) {
            try {
                if ($process.Path -ne $Guard) { continue }
                Stop-Process -InputObject $process -Force -ErrorAction Stop
            } catch {
                $failures.Add("inspect or stop guard $($process.Id): $($_.Exception.Message)")
            }
        }
    } catch { $failures.Add("find guards: $($_.Exception.Message)") }
    # A guard can exit between enumeration and Stop-Process, leaving a journal behind.
    try {
        if (-not (Test-RecordGone)) {
            $recovery = Invoke-Recover @('--no-marker')
            if (-not $recovery.HasExited) { throw 'guard recovery timed out' }
            if ($null -eq (Wait-Until { Test-RecordGone } 1000)) {
                throw "journal remains after guard exit $($recovery.ExitCode)"
            }
        }
    } catch { $failures.Add("recover: $($_.Exception.Message)") }
    if ($failures.Count) {
        throw ($failures -join '; ')
    }
}

function Test-Budget($ms) { $null -ne $ms -and $ms -le $BudgetMilliseconds }

function Test-UserChange([string]$name, [uint32]$initial) {
    $choice = $initial -band (-bnot 1)
    $t = $null
    try {
        [HeliosTaskbarProbe]::SetState($initial)
        if ($null -eq (Wait-Until { [HeliosTaskbarProbe]::State() -eq $initial } 5000)) {
            throw "Could not establish initial taskbar state $initial."
        }
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t $name)) { return }
        $watch = [Diagnostics.Stopwatch]::StartNew()
        [HeliosTaskbarProbe]::SetState($choice)
        $exited = $t.guard.WaitForExit(10000)
        $ms = Wait-Until { [HeliosTaskbarProbe]::TaskbarVisible() -and (Test-RecordGone) } 10000
        $total = if ($null -ne $ms) { $watch.ElapsedMilliseconds } else { $null }
        $kept = [HeliosTaskbarProbe]::State() -eq $choice
        Add-Result $name ($exited -and $t.guard.ExitCode -eq 9 -and $kept -and (Test-Budget $total)) $total `
            "exit=$(if ($exited) { $t.guard.ExitCode } else { 'running' }) userStateKept=$kept initial=$initial"
    } finally {
        if ($t) {
            Stop-Quietly $t.guard
            Stop-Quietly $t.owner
        }
        [HeliosTaskbarProbe]::SetState($original.state)
        Start-Sleep -Milliseconds 300
    }
}

$scenarios = [ordered]@{
    'start-ack' = {
        $t = Start-Takeover
        $active = Test-Active
        Add-Result 'start-ack' ($t.acked -and $active -and $t.ackMs -le $BudgetMilliseconds) $t.ackMs "acked=$($t.acked) verifiedFromOutside=$active"
        $t.events.releaseHandle.Set() | Out-Null
        $t.guard.WaitForExit(10000) | Out-Null
        Stop-Quietly $t.owner
    }
    'release' = {
        $t = Start-Takeover
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $t.events.releaseHandle.Set() | Out-Null
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $t.guard.WaitForExit(10000) | Out-Null
        Add-Result 'release' ($null -ne $ms -and $ms -le $BudgetMilliseconds -and $t.guard.ExitCode -eq 0) $ms "exit=$($t.guard.ExitCode)"
        Stop-Quietly $t.owner
    }
    'owner-killed' = {
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t 'owner-killed')) { return }
        Stop-Quietly $t.owner
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $t.guard.WaitForExit(10000) | Out-Null
        Add-Result 'owner-killed' ($null -ne $ms -and $ms -le $BudgetMilliseconds) $ms "exit=$($t.guard.ExitCode)"
    }
    'guard-killed' = {
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t 'guard-killed')) { return }
        Stop-Quietly $t.guard
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $recover = Invoke-Recover @('--no-marker')
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $total = if ($null -ne $ms) { $watch.ElapsedMilliseconds } else { $null }
        Add-Result 'guard-killed' ($null -ne $ms -and $total -le $BudgetMilliseconds) $total "recover exit=$($recover.ExitCode)"
        Stop-Quietly $t.owner
    }
    'guard-killed-adopt' = {
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t 'guard-killed-adopt')) { return }
        try {
            Stop-Quietly $t.guard
            # The replacement must start after the previous guard released its handles.
            if (-not $t.guard.WaitForExit(5000)) { throw 'The first guard did not exit.' }
            $events = New-Events
            $next = Start-Guard $t.owner $events
            $acked = $events.ackHandle.WaitOne($BudgetMilliseconds + 4000)
            $events.releaseHandle.Set() | Out-Null
            $ms = Wait-Until { Test-Restored $original.state } 15000
            $exited = $next.WaitForExit(10000)
            $exitStatus = if ($exited) { $next.ExitCode } else { 'timeout' }
            $cleanExit = $exited -and $exitStatus -eq 0
            Add-Result 'guard-killed-adopt' ($acked -and $cleanExit -and (Test-Budget $ms)) $ms "acked=$acked exit=$exitStatus originalState=$($original.state)"
        } finally {
            Stop-Quietly $t.owner
        }
    }
    'both-dead' = {
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t 'both-dead')) { return }
        Stop-Quietly $t.guard
        Stop-Quietly $t.owner
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $recover = Invoke-Recover @() -Discover
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $total = if ($null -ne $ms) { $watch.ElapsedMilliseconds } else { $null }
        $marker = Test-Path (Join-Path $data 'taskbar-recovered.json')
        Add-Result 'both-dead' ($null -ne $ms -and $total -le $BudgetMilliseconds -and $marker) $total "recover exit=$($recover.ExitCode) marker=$marker"
        Remove-Item (Join-Path $data 'taskbar-recovered.json') -ErrorAction SilentlyContinue
    }
    'both-dead-next-start' = {
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t 'both-dead-next-start')) { return }
        Stop-Quietly $t.guard
        Stop-Quietly $t.owner
        Start-Sleep -Milliseconds 200
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $recover = Invoke-Recover @('--only-stale')
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $total = if ($null -ne $ms) { $watch.ElapsedMilliseconds } else { $null }
        Add-Result 'both-dead-next-start' ($null -ne $ms -and $total -le $BudgetMilliseconds) $total "recover exit=$($recover.ExitCode)"
    }
    'explorer-restart' = {
        $t = Start-Takeover
        if (-not (Confirm-Takeover $t 'explorer-restart')) { return }
        $before = [HeliosTaskbarProbe]::Tray()
        Get-Process explorer -ErrorAction SilentlyContinue | Stop-Process -Force
        # Windows restarts the shell by itself (AutoRestartShell); start it if it has not within 10 s.
        $up = Wait-Until { $tray = [HeliosTaskbarProbe]::Tray(); $tray -ne [IntPtr]::Zero -and $tray -ne $before } 10000
        if ($null -eq $up) { Start-Process explorer.exe; $up = Wait-Until { [HeliosTaskbarProbe]::Tray() -ne [IntPtr]::Zero } 20000 }
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $rehidden = Wait-Until { Test-Active } 15000
        $alive = -not $t.guard.HasExited
        $t.events.releaseHandle.Set() | Out-Null
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $t.guard.WaitForExit(10000) | Out-Null
        Add-Result 'explorer-restart' ($alive -and $null -ne $rehidden -and $null -ne $ms -and $ms -le $BudgetMilliseconds) $ms `
            "explorer back after $up ms; re-hidden after $rehidden ms; restored after release in $ms ms"
        Stop-Quietly $t.owner
    }
    'autohide-was-on' = {
        [HeliosTaskbarProbe]::SetState($original.state -bor 1)
        Start-Sleep -Milliseconds 300
        $t = Start-Takeover
        $t.events.releaseHandle.Set() | Out-Null
        $ms = Wait-Until { Test-Restored ($original.state -bor 1) } 15000
        $t.guard.WaitForExit(10000) | Out-Null
        Add-Result 'autohide-was-on' ($t.acked -and (Test-Budget $ms)) $ms 'auto-hide stays on after the restore'
        Stop-Quietly $t.owner
        [HeliosTaskbarProbe]::SetState($original.state)
        Start-Sleep -Milliseconds 300
    }
    'user-changed' = { Test-UserChange 'user-changed' ($original.state -band (-bnot 1)) }
    'user-changed-from-on' = { Test-UserChange 'user-changed-from-on' ($original.state -bor 1) }
    'rapid-toggles' = {
        $times = @()
        $ok = $true
        foreach ($i in 1..10) {
            $t = Start-Takeover
            $t.events.releaseHandle.Set() | Out-Null
            $ms = Wait-Until { Test-Restored $original.state } 15000
            $t.guard.WaitForExit(10000) | Out-Null
            Stop-Quietly $t.owner
            $ok = $ok -and $t.ready -and (Test-Budget $ms)
            $times += $ms
        }
        $max = ($times | Measure-Object -Maximum).Maximum
        Add-Result 'rapid-toggles' ($ok -and (Test-Restored $original.state)) $max "10 cycles; slowest restore $max ms"
    }
    'competing-owners' = {
        $desktop = Start-Takeover 'desktop'
        if (-not (Confirm-Takeover $desktop 'competing-owners')) { return }
        $hubOwner = Start-Owner
        $hubEvents = New-Events
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $hub = Start-Guard $hubOwner $hubEvents 'hub' @(0, 0)
        $refused = $hub.WaitForExit(5000) -and $hub.ExitCode -eq 6
        $refusedMs = $watch.ElapsedMilliseconds
        $stillActive = Test-Active
        $desktop.events.releaseHandle.Set() | Out-Null
        $desktop.guard.WaitForExit(10000) | Out-Null
        $hubEvents = New-Events
        $hub = Start-Guard $hubOwner $hubEvents 'hub' @(0, 0)
        $hubAcked = $hubEvents.ackHandle.WaitOne($BudgetMilliseconds + 4000)
        $hubEvents.releaseHandle.Set() | Out-Null
        $ms = Wait-Until { Test-Restored $original.state } 15000
        $hub.WaitForExit(10000) | Out-Null
        Add-Result 'competing-owners' ($refused -and (Test-Budget $refusedMs) -and $stillActive -and $hubAcked -and (Test-Budget $ms)) $refusedMs `
            "hub refused in $refusedMs ms while Desktop stayed active; hub took over after Desktop let go"
        Stop-Quietly $desktop.owner
        Stop-Quietly $hubOwner
    }
}

$blocked = [HeliosTaskbarProbe]::Tray() -eq [IntPtr]::Zero
try {
    if (-not $blocked) {
        foreach ($name in $scenarios.Keys) {
            if ($Scenario -and $name -notin $Scenario) { continue }
            $cleanupFailed = $false
            try {
                & $scenarios[$name]
            } catch {
                Add-Result $name $false $null "error at line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)"
            } finally {
                # Clean up once, including after the last scenario. Never start the next one on a dirty desktop.
                try { Clear-TestTakeover }
                catch {
                    $cleanupFailed = $true
                    Add-Result 'cleanup' $false $null "cleanup after ${name} failed: $($_.Exception.Message)"
                }
            }
            if ($cleanupFailed) { break }
        }
    }
} finally {
    if (-not $blocked) {
        # Even an unreadable journal or a failed recovery launch must not skip the fallback.
        if ([HeliosTaskbarProbe]::State() -ne $original.state) { [HeliosTaskbarProbe]::SetState($original.state) }
        if ($original.visible) { [HeliosTaskbarProbe]::ShowTaskbar() }
    }
    $p = if (-not $blocked) { [HeliosTaskbarProbe]::Primary() } else { @() }
    $os = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    $output = [ordered]@{
        tool = 'Test-TakeoverRecovery.ps1'
        guard = $Guard
        guardSha256 = (Get-FileHash $Guard -Algorithm SHA256).Hash
        commit = $env:GITHUB_SHA
        os = "$($os.ProductName) $($os.DisplayVersion) build $($os.CurrentBuild).$($os.UBR)"
        machine = $env:COMPUTERNAME
        gpu = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | ForEach-Object Name)
        primaryMonitor = $p
        budgetMs = $BudgetMilliseconds
        originalTaskbarState = $original.state
        blocked = $blocked
        blockedReason = $(if ($blocked) { 'No Explorer taskbar (Shell_TrayWnd) in this session' } else { $null })
        scenarios = $results
        # Keep the report even when the log is missing or locked. Strip provider
        # metadata that Windows PowerShell otherwise serializes on every line.
        guardLog = @(Get-Content -LiteralPath $log -Encoding UTF8 -ErrorAction SilentlyContinue | ForEach-Object { $_.ToString() })
        finishedUtc = (Get-Date).ToUniversalTime().ToString('o')
    }
    $output | ConvertTo-Json -Depth 5 | Set-Content $Report -Encoding utf8
    Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
}

$verdict = Get-Verdict ([pscustomobject]@{ blocked = $blocked; scenarios = $results })
Write-Host "takeover-recovery: $verdict (report: $Report)"
exit $(switch ($verdict) { 'PASS' { 0 } 'BLOCKED' { 3 } default { 1 } })
