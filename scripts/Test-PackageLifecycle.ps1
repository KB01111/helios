<#
.SYNOPSIS
Installs, upgrades, interrupts, rolls back and uninstalls the Helios Desktop package, and records each step as an
acceptance gate. Run it only on a disposable machine or VM.

.DESCRIPTION
Give it two signed Desktop packages with the same identity and signing subject: -Previous (the last stable, or for
the first stable an earlier preview signed with the stable certificate) and -Current (the candidate). A renewed
certificate (same subject, new thumbprint) is the transition Windows allows, so it qualifies too. With Helios not installed, it:

  clean-install          installs -Current, the candidate, on the clean machine and checks the installed version
                         (then removes it and installs -Previous for the update steps)
  standard-user-install  passes only when that install ran unelevated with Developer Mode off
  interrupted-update     offers a truncated copy of -Current (it must fail), then kills the installing process while
                         an update to -Current is under way; either way one whole version stays installed and the
                         preferences survive. BLOCKED when the update finished before it could be interrupted
  upgrade                updates to -Current in place; the preferences survive
  rollback               goes back to -Previous with -ForceUpdateFromAnyVersion; the preferences survive
  uninstall              removes the package; nothing of Helios keeps running and the taskbar is visible

"Preferences" are every file in the package's LocalState (theme.json, shell-state.json, tiling-layouts.json, ...)
plus a marker the script writes, compared by hash. The report is JSON whose "gates" entries drop into an acceptance
matrix (scripts/Test-AcceptanceMatrix.ps1); add the environment and artifact links there.

It changes installed packages and so refuses to run without -Disposable. Exit codes: 0 every step passed, 1 a step
failed, 2 refused, 3 a step or the whole run was blocked (Helios already installed, the packages do not fit together,
an elevated run, or an update that could not be interrupted).

.EXAMPLE
./scripts/Test-PackageLifecycle.ps1 -Disposable -Previous Helios-Desktop-0.5.2-x64.msix -Current Helios-Desktop-0.5.3-x64.msix -Report lifecycle.json
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Previous,
    [Parameter(Mandatory)][string] $Current,
    [string] $Report = 'package-lifecycle.json',
    [switch] $Disposable
)

$ErrorActionPreference = 'Stop'
if (-not $Disposable) {
    Write-Output 'Refusing: this installs and removes Helios packages. Run it on a disposable machine or VM with -Disposable.'
    exit 2
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -Namespace HeliosLifecycle -Name Native -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string name);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
'@

function Read-PackageIdentity([string] $path) {
    $archive = [IO.Compression.ZipFile]::OpenRead($path)
    try {
        $reader = [IO.StreamReader]::new($archive.GetEntry('AppxManifest.xml').Open())
        try { [xml]$manifest = $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $archive.Dispose() }
    $gaming = [bool]$manifest.SelectSingleNode('//*[local-name()="CustomCapability" and starts-with(@Name, "Microsoft.appCategory.gamingHome")]')
    [pscustomobject]@{
        Name = $manifest.Package.Identity.Name
        Publisher = $manifest.Package.Identity.Publisher
        Version = [version]$manifest.Package.Identity.Version
        Channel = if ($gaming) { 'Xbox' } else { 'Desktop' }
        # Windows accepts an update signed by any certificate with the package's Publisher as its subject, so a
        # renewed certificate (new thumbprint) is a valid upgrade; the subject is what must match.
        Signer = (Get-AuthenticodeSignature $path).SignerCertificate.Subject
    }
}

$Previous = (Resolve-Path $Previous).Path
$Current = (Resolve-Path $Current).Path
$old = Read-PackageIdentity $Previous
$new = Read-PackageIdentity $Current
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$developerMode = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock' -Name AllowDevelopmentWithoutDevLicense -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense -eq 1
$gates = [Collections.Generic.List[object]]::new()
$verdict = 0

function Add-Gate([string] $id, [string] $result, [string] $steps, [double] $milliseconds, [string] $notes) {
    $gates.Add([ordered]@{ id = $id; result = $result; steps = $steps; measured = "$([math]::Round($milliseconds)) ms"; notes = $notes })
    Write-Output ('{0,-22} {1,-8} {2,7:n0} ms  {3}' -f $id, $result, $milliseconds, $notes)
    if ($result -eq 'FAIL') { $script:verdict = 1 }
    elseif ($result -eq 'BLOCKED' -and $script:verdict -eq 0) { $script:verdict = 3 }
}

function Write-Report {
    [ordered]@{
        sha = $env:GITHUB_SHA
        machine = [ordered]@{
            os = (Get-CimInstance Win32_OperatingSystem).Version
            build = [Environment]::OSVersion.Version.ToString()
            gpu = (@(Get-CimInstance Win32_VideoController | ForEach-Object Name) -join '; ')
            elevated = $elevated
            developerMode = $developerMode
        }
        previous = [ordered]@{ file = Split-Path $Previous -Leaf; version = "$($old.Version)"; sha256 = (Get-FileHash $Previous).Hash }
        current = [ordered]@{ file = Split-Path $Current -Leaf; version = "$($new.Version)"; sha256 = (Get-FileHash $Current).Hash }
        gates = $gates
    } | ConvertTo-Json -Depth 5 | Set-Content $Report -Encoding utf8
}

$problems = @()
if ($old.Name -ne $new.Name -or $old.Publisher -ne $new.Publisher) { $problems += 'the packages have different identities' }
if ($old.Signer -ne $new.Signer) { $problems += 'the packages are signed by different subjects' }
if ($old.Version -ge $new.Version) { $problems += "-Previous ($($old.Version)) is not older than -Current ($($new.Version))" }
if ($new.Channel -ne 'Desktop' -or $old.Channel -ne 'Desktop') { $problems += 'both packages must be the Desktop channel' }
if (Get-AppxPackage -Name $new.Name) { $problems += "$($new.Name) is already installed; start from a clean machine" }
if ($problems) {
    Write-Output "BLOCKED: $($problems -join '; ')."
    Write-Report
    exit 3
}

function Get-Installed { Get-AppxPackage -Name $new.Name | Select-Object -First 1 }
function Get-LocalState {
    $package = Get-Installed
    if (-not $package) { return $null }
    Join-Path $env:LOCALAPPDATA "Packages/$($package.PackageFamilyName)/LocalState"
}
function Get-Preferences {
    $folder = Get-LocalState
    $files = @{}
    if ($folder -and (Test-Path $folder)) {
        foreach ($file in Get-ChildItem $folder -File -Recurse) {
            $files[$file.FullName.Substring($folder.Length)] = (Get-FileHash $file.FullName).Hash
        }
    }
    $files
}
function Test-Preferences([hashtable] $before) {
    $after = Get-Preferences
    $lost = @($before.Keys | Where-Object { $after[$_] -ne $before[$_] })
    if ($lost) { "preferences changed or lost: $($lost -join ', ')" } else { $null }
}
function Measure-Step([scriptblock] $step) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    try { $problem = & $step } catch { $problem = $_.Exception.Message }
    [pscustomobject]@{ Problem = $problem; Milliseconds = $watch.Elapsed.TotalMilliseconds }
}

function Copy-PartialPackage([string] $sourcePath, [string] $destination) {
    # A PowerShell range over half an MSIX allocates millions of boxed objects.
    # Truncate a private copy on disk so the VM can still run the installer.
    $source = [IO.File]::OpenRead($sourcePath)
    try {
        $partial = [IO.File]::Open($destination, 'CreateNew', 'Write', 'None')
        try {
            $source.CopyTo($partial)
            $partial.SetLength($partial.Length -shr 1)
        } finally { $partial.Dispose() }
    } finally { $source.Dispose() }
}

# 1. Clean install of the candidate, and whether it proved a standard-user install.
$step = Measure-Step {
    Add-AppxPackage -Path $Current
    $installed = Get-Installed
    if (-not $installed -or [version]$installed.Version -ne $new.Version) { return "installed version is $($installed.Version), not $($new.Version)" }
}
Add-Gate 'clean-install' $(if ($step.Problem) { 'FAIL' } else { 'PASS' }) "Add-AppxPackage $(Split-Path $Current -Leaf) on a machine without Helios" $step.Milliseconds $step.Problem
if ($step.Problem) { Write-Report; exit 1 }
$standard = if ($elevated) { 'BLOCKED' } elseif ($developerMode) { 'BLOCKED' } else { 'PASS' }
Add-Gate 'standard-user-install' $standard 'The clean install above, run unelevated with Developer Mode off' $step.Milliseconds $(
    if ($elevated) { 'ran elevated: rerun as a standard user' } elseif ($developerMode) { 'Developer Mode is on: turn it off and rerun' } else { '' })

# The update steps start from the previous stable.
try {
    Get-Installed | Remove-AppxPackage
    Add-AppxPackage -Path $Previous
    if ([version](Get-Installed).Version -ne $old.Version) { throw "installed version is $((Get-Installed).Version)" }
} catch {
    Write-Output "Could not set up $($old.Version) for the update steps: $($_.Exception.Message)"
    Write-Report
    exit 1
}

# Preferences: a marker plus whatever the app keeps in LocalState.
$state = Get-LocalState
New-Item -ItemType Directory -Force $state | Out-Null
@{ written = (Get-Date).ToString('o'); by = 'Test-PackageLifecycle' } | ConvertTo-Json | Set-Content (Join-Path $state 'lifecycle-marker.json')
$preferences = Get-Preferences

# 2. An update that never completes: a damaged download, then a real update whose installer is killed part way.
$interrupted = $null
$step = Measure-Step {
    $damaged = Join-Path ([IO.Path]::GetTempPath()) "helios-damaged-$([guid]::NewGuid()).msix"
    try {
        Copy-PartialPackage $Current $damaged
        $failed = $false
        try { Add-AppxPackage -Path $damaged -ErrorAction Stop } catch { $failed = $true }
        if (-not $failed) { return 'a truncated package installed' }
    } finally { Remove-Item $damaged -Force -ErrorAction SilentlyContinue }
    if ([version](Get-Installed).Version -ne $old.Version) { return 'the damaged update changed the installed version' }
    $started = Join-Path ([IO.Path]::GetTempPath()) "helios-update-started-$PID"
    Remove-Item $started -ErrorAction SilentlyContinue
    $job = Start-Job {
        param($path, $marker)
        Import-Module Appx -ErrorAction SilentlyContinue
        Set-Content $marker 'started'
        Add-AppxPackage -Path $path -ForceApplicationShutdown
    } -ArgumentList $Current, $started
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    while (-not (Test-Path $started) -and $job.State -eq 'Running' -and $deadline.ElapsedMilliseconds -lt 30000) { Start-Sleep -Milliseconds 20 }
    Start-Sleep -Milliseconds 300
    # Only an installer still running when it is killed is an interruption; anything else is reported as such.
    $script:interrupted = (Test-Path $started) -and $job.State -eq 'Running'
    $errors = @($job.ChildJobs | ForEach-Object { $_.Error } | ForEach-Object { "$_" })
    Stop-Job $job; Remove-Job $job -Force
    Remove-Item $started -ErrorAction SilentlyContinue
    if ($errors -and -not $script:interrupted) { return "the update failed on its own: $($errors -join '; ')" }
    Start-Sleep -Seconds 2
    $installed = Get-Installed
    if (-not $installed) { return 'no version is installed after the cancelled update' }
    if ([version]$installed.Version -notin $old.Version, $new.Version) { return "unexpected version $($installed.Version)" }
    if ($installed.Status -ne 'Ok') { return "package status is $($installed.Status)" }
    Test-Preferences $preferences
}
$result = if ($step.Problem) { 'FAIL' } elseif (-not $interrupted) { 'BLOCKED' } else { 'PASS' }
$notes = if ($step.Problem) { $step.Problem } elseif (-not $interrupted) { 'the update finished (or never started) before the installer could be killed; rerun' } else { '' }
Add-Gate 'interrupted-update' $result 'Offer a truncated copy of -Current (must fail), then kill the process running Add-AppxPackage of -Current 300 ms after it starts; check one whole version and the preferences' $step.Milliseconds $notes

# 3. Upgrade in place (or confirm it if the cancelled update had already finished).
$step = Measure-Step {
    if ([version](Get-Installed).Version -ne $new.Version) { Add-AppxPackage -Path $Current -ForceApplicationShutdown }
    if ([version](Get-Installed).Version -ne $new.Version) { return "installed version is $((Get-Installed).Version)" }
    Test-Preferences $preferences
}
Add-Gate 'upgrade' $(if ($step.Problem) { 'FAIL' } else { 'PASS' }) "Add-AppxPackage $(Split-Path $Current -Leaf) over $($old.Version); compare LocalState hashes" $step.Milliseconds $step.Problem

# 4. Roll back to the previous stable, then forward again.
$step = Measure-Step {
    Add-AppxPackage -Path $Previous -ForceUpdateFromAnyVersion -ForceApplicationShutdown
    if ([version](Get-Installed).Version -ne $old.Version) { return "rollback left $((Get-Installed).Version) installed" }
    $problem = Test-Preferences $preferences
    if ($problem) { return "after rollback, $problem" }
    Add-AppxPackage -Path $Current -ForceApplicationShutdown
    if ([version](Get-Installed).Version -ne $new.Version) { return 'could not update again after the rollback' }
    Test-Preferences $preferences
}
Add-Gate 'rollback' $(if ($step.Problem) { 'FAIL' } else { 'PASS' }) "Add-AppxPackage -ForceUpdateFromAnyVersion $(Split-Path $Previous -Leaf), then update to $($new.Version) again" $step.Milliseconds $step.Problem

# 5. Uninstall: nothing of Helios keeps running and Windows has its taskbar.
$step = Measure-Step {
    Get-Installed | Remove-AppxPackage
    if (Get-Installed) { return 'the package is still installed' }
    $running = @(Get-Process -Name helios-gpui-shell, helios-guard, Helios.Launcher -ErrorAction SilentlyContinue)
    if ($running) { return "still running: $($running.ProcessName -join ', ')" }
    $taskbar = [HeliosLifecycle.Native]::FindWindowW('Shell_TrayWnd', $null)
    if ($taskbar -eq [IntPtr]::Zero -or -not [HeliosLifecycle.Native]::IsWindowVisible($taskbar)) { return 'the Windows taskbar is not visible' }
}
Add-Gate 'uninstall' $(if ($step.Problem) { 'FAIL' } else { 'PASS' }) 'Remove-AppxPackage; check processes and Shell_TrayWnd visibility' $step.Milliseconds $step.Problem

Write-Report
Write-Output "Report: $((Resolve-Path $Report).Path)"
exit $verdict
