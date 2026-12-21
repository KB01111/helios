<#
.SYNOPSIS
Measures the GPUI desktop shell's start and idle costs against its budgets.

.DESCRIPTION
Starts helios-gpui-shell.exe in a window with a scratch data folder, the performance readout off and
HELIOS_SHELL_FRAME_LOG set, so every frame drawn is logged to stderr. After the shell has settled, it
measures two quiet stretches and then stops the shell:

- visible: the desktop is on screen with nothing happening. Live widgets (the system monitor, the network
  trace) tick about once a second, so a small frame rate is allowed;
- hidden: the window is minimized without taking focus (ShowWindowAsync, SW_SHOWMINNOACTIVE), which the
  shell treats like a desktop covered by an app. The README's budget applies: no frames, next to no CPU.
  One frame is allowed for the minimize itself.

Exits 0 within budget. Exits 1 over budget, and also whenever the numbers could not be trusted: another
Helios shell for this user is running (the new one would hand off to it), the shell could not start, exited
or showed no window, its frame log stayed empty, its window did not minimize, or the pointer moved over the
window while measuring (hover repaints are input, not idle cost: keep the mouse away from the window).

-Evaluate <report.json> skips the measurement and judges a saved report. Each budget is the one passed on
the command line if there is one, else the one the report records in its "budgets" block (the budgets the run
used), else the parameter's default. A report missing a measured value (startMilliseconds, visible.fps,
visible.cpuPercent, hidden.frames, hidden.cpuPercent) fails rather than passing unjudged. This is how
tests/Measure-ShellIdle.Tests.ps1 checks the verdict.

.EXAMPLE
pwsh scripts/Measure-ShellIdle.ps1 -Shell native/shell/target/release/helios-gpui-shell.exe
#>
[CmdletBinding(DefaultParameterSetName = 'Measure')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Measure')] [string] $Shell,
    [Parameter(Mandatory, ParameterSetName = 'Evaluate')] [string] $Evaluate,
    # Rates are frames and CPU time over the stretch, so a stretch needs some length.
    [ValidateRange(1, 600)] [int] $SettleSeconds = 6,
    [ValidateRange(1, 600)] [int] $MeasureSeconds = 12,
    [ValidateRange(1, 600000)] [int] $MaxStartMilliseconds = 5000,
    [ValidateRange(0, 1000)] [double] $MaxVisibleFps = 3,
    # CPU budgets are shares of the whole machine (all logical processors), as the release targets define
    # them (docs/superpowers/plans/2026-11-29-helios-xbox-hardening.md); the report also gives one core's share.
    [ValidateRange(0, 100)] [double] $MaxVisibleCpuPercent = 0.5,
    [ValidateRange(0, 100000)] [int] $MaxHiddenFrames = 1,
    [ValidateRange(0, 100)] [double] $MaxHiddenCpuPercent = 0.2,
    [string] $Report
)

$ErrorActionPreference = 'Stop'
# Which parameters the caller passed: functions below have their own $PSBoundParameters.
$passed = $PSBoundParameters

# A budget: the parameter if the caller passed it, else the report's own record of the budget its run used, else
# the parameter's default. A live measurement's budgets block holds the effective parameters, so it agrees.
function Get-Budget($result, [string] $field, [string] $parameter) {
    if ($passed.ContainsKey($parameter)) { return $passed[$parameter] }
    $recorded = $result.budgets.$field
    if ($null -ne $recorded) { return $recorded }
    Get-Variable -Name $parameter -ValueOnly
}

# What a report fails: the budgets it misses (each is a ceiling, so reaching it is within budget) and the measured
# values it lacks. A missing value must fail: a renamed field would otherwise compare as null and pass.
function Get-BudgetFailures($result) {
    $failures = @()
    $measured = [ordered]@{
        'startMilliseconds'  = $result.startMilliseconds
        'visible.fps'        = $result.visible.fps
        'visible.cpuPercent' = $result.visible.cpuPercent
        'hidden.frames'      = $result.hidden.frames
        'hidden.cpuPercent'  = $result.hidden.cpuPercent
    }
    foreach ($name in $measured.Keys) {
        if ($null -eq $measured[$name]) { $failures += "the report has no $name" }
    }

    $maxStart = Get-Budget $result 'startMilliseconds' 'MaxStartMilliseconds'
    $maxVisibleFps = Get-Budget $result 'visibleFps' 'MaxVisibleFps'
    $maxVisibleCpu = Get-Budget $result 'visibleCpuPercent' 'MaxVisibleCpuPercent'
    $maxHiddenFrames = Get-Budget $result 'hiddenFrames' 'MaxHiddenFrames'
    $maxHiddenCpu = Get-Budget $result 'hiddenCpuPercent' 'MaxHiddenCpuPercent'
    if ($measured['startMilliseconds'] -gt $maxStart) {
        $failures += "start took $($measured['startMilliseconds']) ms (budget $maxStart)"
    }
    if ($measured['visible.fps'] -gt $maxVisibleFps) {
        $failures += "$($measured['visible.fps']) fps on the quiet visible desktop (budget $maxVisibleFps)"
    }
    if ($measured['visible.cpuPercent'] -gt $maxVisibleCpu) {
        $failures += "$($measured['visible.cpuPercent'])% of the machine on the quiet visible desktop (budget $maxVisibleCpu%)"
    }
    if ($measured['hidden.frames'] -gt $maxHiddenFrames) {
        $failures += "$($measured['hidden.frames']) frames drawn while hidden (budget $maxHiddenFrames)"
    }
    if ($measured['hidden.cpuPercent'] -gt $maxHiddenCpu) {
        $failures += "$($measured['hidden.cpuPercent'])% of the machine while hidden (budget $maxHiddenCpu%)"
    }
    , $failures
}

function Exit-WithVerdict($result) {
    $failures = Get-BudgetFailures $result
    if ($failures) {
        $failures | ForEach-Object { Write-Host "Failed: $_" }
        exit 1
    }
    Write-Host 'Within budget.'
    exit 0
}

if ($PSCmdlet.ParameterSetName -eq 'Evaluate') {
    Exit-WithVerdict (Get-Content $Evaluate -Raw | ConvertFrom-Json)
}

$shellPath = (Resolve-Path $Shell).Path
# The shell is single-instance per user: a second one hands its request to the first and exits.
$running = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($shellPath)) -ErrorAction SilentlyContinue)
if ($running) {
    Write-Host "Another Helios shell is running (process $($running[0].Id)); close it and measure again."
    exit 1
}
$data = Join-Path ([IO.Path]::GetTempPath()) "helios-shell-measure-$PID"
New-Item -ItemType Directory -Force $data | Out-Null
Get-ChildItem $data -Force | Remove-Item -Recurse -Force
'{"windowed":true,"telemetryVisible":false}' | Set-Content (Join-Path $data 'shell-state.json') -Encoding ascii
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

function Stop-Measuring([string] $why) {
    Write-Host $why
    if (Test-Path $stderr) { Get-Content $stderr | Select-Object -Last 10 | Write-Host }
    exit 1
}

$process = $null
$frameLog = $env:HELIOS_SHELL_FRAME_LOG
try {
    # Once per session: a second run in the same PowerShell finds the type already there.
    if (-not ('HeliosMeasure.Native' -as [type])) {
        Add-Type -Namespace HeliosMeasure -Name Native -MemberDefinition @'
[StructLayout(LayoutKind.Sequential)] public struct Point { public int X; public int Y; }
[StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left; public int Top; public int Right; public int Bottom; }
[DllImport("user32.dll")] public static extern bool ShowWindowAsync(System.IntPtr window, int command);
[DllImport("user32.dll")] public static extern bool IsIconic(System.IntPtr window);
[DllImport("user32.dll")] public static extern bool GetCursorPos(out Point point);
[DllImport("user32.dll")] public static extern bool GetWindowRect(System.IntPtr window, out Rect rect);
// MainWindowHandle can select a 50x50 Windows input indicator owned by the same process.
private delegate bool Callback(System.IntPtr hwnd, System.IntPtr arg);
[DllImport("user32.dll")] private static extern bool EnumWindows(Callback callback, System.IntPtr arg);
[DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(System.IntPtr hwnd, out uint pid);
[DllImport("user32.dll")] private static extern bool IsWindowVisible(System.IntPtr hwnd);
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
private static extern int GetClassName(System.IntPtr hwnd, System.Text.StringBuilder text, int length);
public static System.IntPtr DesktopWindow(uint pid) {
    var best = System.IntPtr.Zero;
    long largest = 0;
    EnumWindows(delegate(System.IntPtr hwnd, System.IntPtr arg) {
        uint owner;
        GetWindowThreadProcessId(hwnd, out owner);
        if (owner != pid || !IsWindowVisible(hwnd)) return true;
        var name = new System.Text.StringBuilder(128);
        GetClassName(hwnd, name, name.Capacity);
        Rect bounds;
        if (name.ToString() == "GpuiFast::Window" && GetWindowRect(hwnd, out bounds)) {
            long width = (long)bounds.Right - bounds.Left;
            long height = (long)bounds.Bottom - bounds.Top;
            if (width <= 0 || height <= 0) return true;
            long area = width * height;
            if (area > largest) { best = hwnd; largest = area; }
        }
        return true;
    }, System.IntPtr.Zero);
    return best;
}
'@
    }
    $env:HELIOS_SHELL_FRAME_LOG = '1'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    # Start-Process joins the arguments into one command line without quoting them, so quote the folder (a user
    # name with a space puts one in the temp path).
    $process = Start-Process $shellPath -ArgumentList '--windowed', '--data-dir', "`"$data`"" -PassThru -RedirectStandardError $stderr
    $env:HELIOS_SHELL_FRAME_LOG = $frameLog

    # Long enough that a slow start is reported against its budget rather than as no window at all.
    $waitMs = [math]::Max(30000, 2 * $MaxStartMilliseconds)
    $startMs = $null
    while ($clock.ElapsedMilliseconds -lt $waitMs -and -not $process.HasExited) {
        $process.Refresh()
        $shellWindow = [HeliosMeasure.Native]::DesktopWindow($process.Id)
        if ($shellWindow -ne [IntPtr]::Zero) { $startMs = $clock.ElapsedMilliseconds; break }
        Start-Sleep -Milliseconds 50
    }
    if ($null -eq $startMs) {
        if ($process.HasExited) { Stop-Measuring "The shell exited with code $($process.ExitCode) before showing a window." }
        Stop-Measuring "The shell showed no window within $($waitMs / 1000) s."
    }

    # Whether the pointer is over the window, and where.
    function Get-Pointer {
        $point = [HeliosMeasure.Native+Point]::new()
        $rect = [HeliosMeasure.Native+Rect]::new()
        [void][HeliosMeasure.Native]::GetCursorPos([ref] $point)
        [void][HeliosMeasure.Native]::GetWindowRect($shellWindow, [ref] $rect)
        $over = $point.X -ge $rect.Left -and $point.X -lt $rect.Right -and $point.Y -ge $rect.Top -and $point.Y -lt $rect.Bottom
        "$over $($point.X),$($point.Y)"
    }

    function Measure-Stretch([string] $name) {
        $process.Refresh()
        $cpuBefore = $process.TotalProcessorTime
        $framesBefore = Get-LoggedFrames $stderr
        $stretch = [Diagnostics.Stopwatch]::StartNew()
        # Sleep in short steps, watching for a pointer moving over the window: its hover repaints are not idle cost.
        $pointer = Get-Pointer
        while ($stretch.Elapsed.TotalSeconds -lt $MeasureSeconds) {
            Start-Sleep -Milliseconds 100
            $now = Get-Pointer
            if ($now -ne $pointer -and $now.StartsWith('True')) {
                Stop-Measuring "The pointer moved over the shell while measuring $name; measure again with the mouse away from the window."
            }
            $pointer = $now
        }
        if ($process.HasExited) { Stop-Measuring "The shell exited with code $($process.ExitCode) while measuring $name." }
        $process.Refresh()
        $elapsed = $stretch.Elapsed.TotalSeconds
        $core = ($process.TotalProcessorTime - $cpuBefore).TotalSeconds / $elapsed * 100 # one core's share; the budgets use the machine's
        [ordered]@{
            seconds        = [math]::Round($elapsed, 1)
            frames         = (Get-LoggedFrames $stderr) - $framesBefore
            cpuPercent     = [math]::Round($core / [Environment]::ProcessorCount, 3)
            coreCpuPercent = [math]::Round($core, 3)
        }
    }

    Start-Sleep -Seconds $SettleSeconds
    if ($process.HasExited) { Stop-Measuring "The shell exited with code $($process.ExitCode) while settling." }
    # Starting up draws frames, so an empty log means the frame log is not working, and zero frames would pass both
    # frame budgets without measuring anything.
    if ((Get-LoggedFrames $stderr) -eq 0) { Stop-Measuring ('The shell logged no frames. It logs them only ' +
            'when HELIOS_SHELL_FRAME_LOG is set, as lines starting "frames N ".') }
    $visible = Measure-Stretch 'the visible desktop'
    $workingSetMb = [math]::Round($process.WorkingSet64 / 1MB)

    # ShowWindowAsync returns nonzero when the request was posted (unlike ShowWindow, which returns the old state).
    if ([HeliosMeasure.Native]::DesktopWindow($process.Id) -ne $shellWindow) {
        Stop-Measuring 'The desktop window changed during measurement.'
    }
    if (-not [HeliosMeasure.Native]::ShowWindowAsync($shellWindow, 7)) { # SW_SHOWMINNOACTIVE
        Stop-Measuring 'Windows did not take the request to minimize the shell.'
    }
    # The minimize is asynchronous: give a slow machine up to 10 s, then 2 s more for the shell to go quiet.
    $minimizing = [Diagnostics.Stopwatch]::StartNew()
    while (-not [HeliosMeasure.Native]::IsIconic($shellWindow)) {
        if ($minimizing.Elapsed.TotalSeconds -ge 10) { Stop-Measuring 'The shell window did not minimize within 10 s.' }
        Start-Sleep -Milliseconds 100
    }
    Start-Sleep -Seconds 2
    $hidden = Measure-Stretch 'the hidden desktop'
}
finally {
    $env:HELIOS_SHELL_FRAME_LOG = $frameLog
    if ($process -and -not $process.HasExited) {
        Stop-Process -Id $process.Id -Force
        [void]$process.WaitForExit(5000)
    }
    Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
}

$result = [ordered]@{
    startMilliseconds = $startMs
    workingSetMb      = $workingSetMb
    processors        = [Environment]::ProcessorCount
    visible           = $visible + [ordered]@{ fps = [math]::Round($visible.frames / $visible.seconds, 2) }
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
Exit-WithVerdict $result
