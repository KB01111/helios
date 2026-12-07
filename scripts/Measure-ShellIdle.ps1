<#
.SYNOPSIS
Measures the GPUI desktop shell's start and idle costs against its budgets.

.DESCRIPTION
Starts helios-gpui-shell.exe in a window with a scratch data folder, the performance readout on and
HELIOS_SHELL_FRAME_LOG set, so every frame drawn is logged to stderr. After the shell has settled, it
measures two quiet stretches and then stops the shell:

- visible: the desktop is on screen with nothing happening. Live widgets (the system monitor, the network
  trace) tick about once a second, so a small frame rate is allowed;
- hidden: the window is minimized without taking focus (ShowWindowAsync, SW_SHOWMINNOACTIVE), which the
  shell treats like a desktop covered by an app. The README's budget applies: no frames, next to no CPU.
  One frame is allowed for the minimize itself.

Exits 0 within budget, 1 over budget, and 2 when the shell never showed a window (for example on a
machine without a usable graphics device).

.EXAMPLE
pwsh scripts/Measure-ShellIdle.ps1 -Shell native/shell/target/release/helios-gpui-shell.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Shell,
    [int] $SettleSeconds = 6,
    [int] $MeasureSeconds = 12,
    [int] $MaxStartMilliseconds = 5000,
    [double] $MaxVisibleFps = 3,
    # CPU budgets are shares of the whole machine (all logical processors), as the release targets define
    # them (docs/superpowers/plans/2026-11-29-helios-xbox-hardening.md); the report also gives one core's share.
    [double] $MaxVisibleCpuPercent = 0.5,
    [int] $MaxHiddenFrames = 1,
    [double] $MaxHiddenCpuPercent = 0.2,
    [string] $Report
)

$ErrorActionPreference = 'Stop'
$shellPath = (Resolve-Path $Shell).Path
$data = Join-Path ([IO.Path]::GetTempPath()) "helios-shell-measure-$PID"
New-Item -ItemType Directory -Force $data | Out-Null
Get-ChildItem $data -Force | Remove-Item -Recurse -Force
'{"windowed":true,"telemetryVisible":true}' | Set-Content (Join-Path $data 'shell-state.json') -Encoding ascii
$stderr = Join-Path $data 'stderr.txt'

function Get-LoggedFrames([string] $path) {
    $total = 0
    if (Test-Path $path) {
        # The shell still has the file open for writing.
        $stream = [IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
        $reader = [IO.StreamReader]::new($stream)
        try {
            while ($null -ne ($line = $reader.ReadLine())) {
                if ($line -match '^frames (\d+) ') { $total += [int]$Matches[1] }
            }
        }
        finally { $reader.Dispose() }
    }
    $total
}

$env:HELIOS_SHELL_FRAME_LOG = '1'
$clock = [Diagnostics.Stopwatch]::StartNew()
# Start-Process joins the arguments into one command line without quoting them, so quote the folder (a user name
# with a space puts one in the temp path).
$process = Start-Process $shellPath -ArgumentList '--windowed', '--data-dir', "`"$data`"" -PassThru -RedirectStandardError $stderr
Remove-Item Env:HELIOS_SHELL_FRAME_LOG
try {
    $startMs = $null
    while ($clock.ElapsedMilliseconds -lt 30000 -and -not $process.HasExited) {
        $process.Refresh()
        if ($process.MainWindowHandle -ne [IntPtr]::Zero) { $startMs = $clock.ElapsedMilliseconds; break }
        Start-Sleep -Milliseconds 50
    }
    if ($null -eq $startMs) {
        Write-Host "The shell showed no window (exited: $($process.HasExited))."
        if (Test-Path $stderr) { Get-Content $stderr | Select-Object -Last 10 | Write-Host }
        exit 2
    }

    function Measure-Stretch {
        $process.Refresh()
        $cpuBefore = $process.TotalProcessorTime
        $framesBefore = Get-LoggedFrames $stderr
        $window = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds $MeasureSeconds
        $process.Refresh()
        $elapsed = $window.Elapsed.TotalSeconds
        $core = ($process.TotalProcessorTime - $cpuBefore).TotalSeconds / $elapsed * 100
        [ordered]@{
            seconds        = [math]::Round($elapsed, 1)
            frames         = (Get-LoggedFrames $stderr) - $framesBefore
            cpuPercent     = [math]::Round($core / [Environment]::ProcessorCount, 3)
            coreCpuPercent = [math]::Round($core, 3)
        }
    }

    Start-Sleep -Seconds $SettleSeconds
    $visible = Measure-Stretch
    $workingSetMb = [math]::Round($process.WorkingSet64 / 1MB)

    Add-Type -Namespace HeliosMeasure -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool ShowWindowAsync(System.IntPtr window, int command);
'@
    [void][HeliosMeasure.Native]::ShowWindowAsync($process.MainWindowHandle, 7) # SW_SHOWMINNOACTIVE
    Start-Sleep -Seconds 2
    $hidden = Measure-Stretch
}
finally {
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
}

$visibleFps = [math]::Round($visible.frames / $visible.seconds, 2)
$result = [ordered]@{
    startMilliseconds = $startMs
    workingSetMb      = $workingSetMb
    processors        = [Environment]::ProcessorCount
    visible           = $visible + [ordered]@{ fps = $visibleFps }
    hidden            = $hidden
    budgets           = [ordered]@{
        startMilliseconds    = $MaxStartMilliseconds
        visibleFps           = $MaxVisibleFps
        visibleCpuPercent    = $MaxVisibleCpuPercent
        hiddenFrames         = $MaxHiddenFrames
        hiddenCpuPercent     = $MaxHiddenCpuPercent
    }
}
$json = $result | ConvertTo-Json
Write-Host $json
if ($Report) { $json | Set-Content $Report -Encoding utf8 }

$failures = @()
if ($startMs -gt $MaxStartMilliseconds) { $failures += "start took $startMs ms (budget $MaxStartMilliseconds)" }
if ($visibleFps -gt $MaxVisibleFps) { $failures += "$visibleFps fps on the quiet visible desktop (budget $MaxVisibleFps)" }
if ($visible.cpuPercent -gt $MaxVisibleCpuPercent) {
    $failures += "$($visible.cpuPercent)% of the machine on the quiet visible desktop (budget $MaxVisibleCpuPercent%)"
}
if ($hidden.frames -gt $MaxHiddenFrames) { $failures += "$($hidden.frames) frames drawn while hidden (budget $MaxHiddenFrames)" }
if ($hidden.cpuPercent -gt $MaxHiddenCpuPercent) {
    $failures += "$($hidden.cpuPercent)% of the machine while hidden (budget $MaxHiddenCpuPercent%)"
}
Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
if ($failures) {
    $failures | ForEach-Object { Write-Host "Over budget: $_" }
    exit 1
}
Write-Host 'Within budget.'
exit 0
