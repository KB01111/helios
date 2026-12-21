<#
.SYNOPSIS
Runs the GPUI shell windowed with the real pixelperch.exe and checks how the island is supervised.

.DESCRIPTION
A non-interactive smoke test for a development PC: no keys are sent, nothing is installed, and the Windows taskbar is not
touched. It is NOT the installed-preview test (docs/release/desktop-daily-driver-checklist.md): the shell is windowed, so
the island is not drawn in the bar. It checks what a unit test with stand-in processes cannot:

  ready      The real island is up (its own window, a look file newer than the start) within 10 s.
  keys       PixelPerch leaves GPUI's in-window Ctrl+Shift+F free system-wide while registering Ctrl+Shift+F9.
             GPUI holds Ctrl+Space even when PixelPerch is gone. The saved config stays unchanged.
  restart    Ending the island's process starts a new one with a window; exactly one is left.
  crash      Ending the shell leaves no pixelperch.exe of this build behind (the job object).
  stuck      A program that never shows an island is tried three times, given up (the shell says so on stderr) and
             nothing it started is left running, also after the shell is ended.

Only processes of the pixelperch.exe next to the shell are ended; a PixelPerch installed on its own is not touched. The
script refuses (BLOCKED) when a Helios shell is already running, when a pixelperch.exe of this build is, or when one of
the two keys is already held by another program (it could not tell the cases apart).

.PARAMETER Bin
The folder with helios-gpui-shell.exe and pixelperch.exe (native/shell/target/release).

.PARAMETER Report
Where to write the JSON report.

.OUTPUTS
Exit code 0 when every check passed, 1 when any failed, 3 when blocked.
#>
[CmdletBinding()]
param(
    [string] $Bin = (Join-Path (Split-Path -Parent $PSScriptRoot) 'native\shell\target\release'),
    [string] $Report = 'pixelperch-smoke.json'
)

$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class PerchSmoke {
  delegate bool Cb(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(Cb cb, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] static extern bool RegisterHotKey(IntPtr h, int id, uint mods, uint vk);
  [DllImport("user32.dll")] static extern bool UnregisterHotKey(IntPtr h, int id);
  public static bool Overlay(uint pid) {
    bool found = false;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid) { var sb = new StringBuilder(64); GetClassNameW(h, sb, 64); if (sb.ToString() == "PixelPerchOverlay") found = true; } return true; }, IntPtr.Zero);
    return found;
  }
  // True when nobody holds the chord.
  public static bool Free(uint mods, uint vk) { bool ok = RegisterHotKey(IntPtr.Zero, 77, mods, vk); if (ok) UnregisterHotKey(IntPtr.Zero, 77); return ok; }
}
'@

$shell = Join-Path $Bin 'helios-gpui-shell.exe'
$perch = Join-Path $Bin 'pixelperch.exe'
foreach ($exe in $shell, $perch) { if (-not (Test-Path $exe)) { throw "$exe is missing: build with scripts/Build-Native.ps1 -Desktop" } }
$shell = (Resolve-Path $shell).Path
$perch = (Resolve-Path $perch).Path
function Mine { Get-Process pixelperch -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $perch } }
function Sleepers { @(Get-CimInstance Win32_Process -Filter "Name='ping.exe'" | Where-Object { $_.CommandLine -match '127\.0\.0\.1' -and $_.CommandLine -match '-n 120' }).Count }
function Wait-Until([scriptblock] $Condition, [int] $Seconds) {
    $limit = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $limit) { if (& $Condition) { return $true }; Start-Sleep -Milliseconds 100 }
    $false
}

$CTRL = 2; $SHIFT = 4; $VK_SPACE = 0x20; $VK_F = 0x46; $VK_F9 = 0x78
$checks = [ordered]@{}
$blocked = @()
$scratch = Join-Path ([IO.Path]::GetTempPath()) ("helios-perch-smoke-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $scratch | Out-Null

if (Get-Process helios-gpui-shell -ErrorAction SilentlyContinue) { $blocked += 'a Helios shell is already running (a second one would hand off to it)' }
if (Mine) { $blocked += 'a pixelperch.exe of this build is already running' }
if (-not [PerchSmoke]::Free($CTRL, $VK_SPACE)) { $blocked += 'Ctrl+Space is held by another program' }
if (-not [PerchSmoke]::Free($CTRL -bor $SHIFT, $VK_F)) { $blocked += 'Ctrl+Shift+F is held by another program' }
if (-not [PerchSmoke]::Free($CTRL -bor $SHIFT, $VK_F9)) { $blocked += 'Ctrl+Shift+F9 is held by another program' }

$p = $null
function Start-Shell([string] $Data, [string] $Stderr) {
    # Start-Process joins the arguments without quoting them: quote the folder.
    Start-Process $shell -ArgumentList '--windowed', '--data-dir', "`"$Data`"" -PassThru -RedirectStandardError $Stderr
}

try {
    if (-not $blocked) {
        # ---- A real island ----
        $data = Join-Path $scratch 'real'
        New-Item -ItemType Directory "$data\PixelPerch" | Out-Null
        $config = Join-Path $data 'PixelPerch\config.toml'
        Set-Content $config -Encoding utf8 -Value @'
[general]
start_with_windows = false
updates = false
follow = "primary"

[island]
shape = "floating"
top_offset = 8.0

[taskbar]
enabled = false
shape = "island"

[search]
key = "ctrl+shift+f"

[screenshots]
key = "ctrl+shift+f9"
'@
        $hash = (Get-FileHash $config).Hash
        $err = Join-Path $scratch 'real.err.log'
        $started = Get-Date
        $p = Start-Shell $data $err
        $look = "$data\PixelPerch\helios-look.json"
        $first = $null
        $ready = Wait-Until {
            $script:first = Mine | Select-Object -First 1
            $script:first -and [PerchSmoke]::Overlay([uint32]$script:first.Id) -and (Test-Path $look) -and ((Get-Item $look).LastWriteTime -ge $started)
        } 15
        $checks.ready = [ordered]@{ pass = [bool]$ready; seconds = [math]::Round(((Get-Date) - $started).TotalSeconds, 1); limit = 10 }
        if ($ready -and $checks.ready.seconds -gt 10) { $checks.ready.pass = $false }
        if ($ready) {
            Start-Sleep -Seconds 2
            $reservedFree = [PerchSmoke]::Free($CTRL -bor $SHIFT, $VK_F)
            $appsHeld = -not [PerchSmoke]::Free($CTRL, $VK_SPACE)
            $controlHeld = -not [PerchSmoke]::Free($CTRL -bor $SHIFT, $VK_F9)
            $checks.keys = [ordered]@{
                pass = ($appsHeld -and $reservedFree -and $controlHeld -and ((Get-FileHash $config).Hash -eq $hash))
                reservedKeyStillFree = $reservedFree; controlKeyHeldByIsland = $controlHeld
                configUnchanged = ((Get-FileHash $config).Hash -eq $hash)
            }
            $old = $first.Id
            Stop-Process -Id $old -Force
            # Probe during the restart gap, after the island has released the control key.
            $released = Wait-Until { [PerchSmoke]::Free($CTRL -bor $SHIFT, $VK_F9) } 2
            $checks.keys.appsHeldWithoutIsland = $released -and -not [PerchSmoke]::Free($CTRL, $VK_SPACE)
            $checks.keys.pass = $checks.keys.pass -and $checks.keys.appsHeldWithoutIsland
            $new = $null
            $restarted = Wait-Until { $script:new = Mine | Where-Object { $_.Id -ne $old } | Select-Object -First 1; [bool]$script:new } 20
            $up = $restarted -and (Wait-Until { [PerchSmoke]::Overlay([uint32]$script:new.Id) } 20)
            $checks.restart = [ordered]@{ pass = ($up -and @(Mine).Count -eq 1); restarted = $restarted; hasWindow = $up; processes = @(Mine).Count }
            Stop-Process -Id $p.Id -Force
            $checks.crash = [ordered]@{ pass = (Wait-Until { -not (Mine) } 10) }
        }
        else { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
        Mine | Stop-Process -Force
        $checks.shellStderr = @(Get-Content $err -ErrorAction SilentlyContinue | Where-Object { $_ -match 'PixelPerch' })

        # ---- An island that never shows ----
        $data = Join-Path $scratch 'stuck'
        New-Item -ItemType Directory "$data\PixelPerch" | Out-Null
        $bat = Join-Path $scratch 'sleep-island.bat'
        Set-Content $bat -Encoding ascii -Value "@echo off`r`nping -n 120 127.0.0.1 >nul"
        $err = Join-Path $scratch 'stuck.err.log'
        $env:HELIOS_PIXELPERCH = $bat
        try { $p = Start-Shell $data $err } finally { Remove-Item Env:HELIOS_PIXELPERCH -ErrorAction SilentlyContinue }
        # Three tries of 10 s and two short waits, then the clock.
        $gave = Wait-Until { [bool](Select-String -Path $err -Pattern 'given up \(NotReady\)' -Quiet -ErrorAction SilentlyContinue) } 50
        $left = Sleepers
        Stop-Process -Id $p.Id -Force
        Start-Sleep -Seconds 1
        $checks.stuck = [ordered]@{ pass = ($gave -and $left -eq 0 -and (Sleepers) -eq 0); givenUp = $gave; leftAfterGiveUp = $left; leftAfterShellEnded = (Sleepers) }
    }
}
finally {
    # A blocked preflight must never stop an existing desktop or its island.
    if ($p -and -not $p.HasExited) { Stop-Process -InputObject $p -Force -ErrorAction SilentlyContinue }
    Remove-Item $scratch -Recurse -Force -ErrorAction SilentlyContinue
}

$failed = @($checks.GetEnumerator() | Where-Object { $_.Value -is [System.Collections.IDictionary] -and -not $_.Value.pass })
$verdict = if ($blocked) { 'BLOCKED' } elseif ($failed -or $checks.Count -eq 0) { 'FAIL' } else { 'PASS' }
$result = [ordered]@{
    verdict = $verdict; blocked = $blocked; checks = $checks
    environment = [ordered]@{ os = [Environment]::OSVersion.VersionString; shell = $shell; windowed = $true; installed = $false }
}
$result | ConvertTo-Json -Depth 5 | Set-Content $Report -Encoding utf8
$result | ConvertTo-Json -Depth 5
switch ($verdict) { 'PASS' { exit 0 } 'BLOCKED' { exit 3 } default { exit 1 } }
