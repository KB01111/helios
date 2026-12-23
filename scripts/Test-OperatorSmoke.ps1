#requires -Version 7.4
<#
.SYNOPSIS
Exercises the unpackaged Hub, windowed shell and CLI together against a throwaway library.
Run after Build-Native.ps1 -Desktop and an unpackaged publish. Requires an interactive Windows session.
#>
[CmdletBinding()]
param(
    [string] $Hub = 'artifacts/r2r/Helios.Launcher.exe',
    [string] $Bin = 'native/shell/target/release'
)

$ErrorActionPreference = 'Stop'
if (Get-Process Helios.Launcher,helios-gpui-shell -ErrorAction SilentlyContinue) {
    throw 'Close existing Helios sessions before the operator smoke test.'
}
$launcher = (Resolve-Path $Hub).Path
$shell = (Resolve-Path (Join-Path $Bin 'helios-gpui-shell.exe')).Path
$cli = (Resolve-Path (Join-Path $Bin 'helios.exe')).Path
$scratch = [IO.Directory]::CreateTempSubdirectory('helios-operator-').FullName
$desktop = $null
$hubProcess = $null

function Invoke-Operator([string[]] $Command) {
    $reply = & $cli --data-dir $scratch --json @Command
    if ($LASTEXITCODE) { throw "helios $Command failed ($LASTEXITCODE) $reply" }
    $reply | ConvertFrom-Json
}
function Wait-ForState([string] $Description, [scriptblock] $MatchesState) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 30) {
        if ($desktop.HasExited) { throw "Desktop exited ($($desktop.ExitCode))" }
        if ($hubProcess -and $hubProcess.HasExited) { throw "Launcher exited ($($hubProcess.ExitCode))" }
        if (& $MatchesState) { return }
        Start-Sleep -Milliseconds 250
    }
    throw "Timeout waiting for $Description."
}

try {
    Set-Content -LiteralPath (Join-Path $scratch 'shell-state.json') -Value '{"windowed":true,"tiling":false,"island":false}' -Encoding utf8
    $desktop = Start-Process $shell -ArgumentList '--windowed','--data-dir',("`"$scratch`"") -WindowStyle Hidden -PassThru
    Wait-ForState 'windowed shell' {
        $state = (Invoke-Operator @('status')).shell
        $state.pid -eq $desktop.Id -and $state.windowed -and $state.takeover -eq 'Off'
    }
    $hubProcess = Start-Process $launcher -WindowStyle Hidden -PassThru -Environment @{
        HELIOS_INSPECT = $scratch
        HELIOS_DATA_DIR = $scratch
    }
    # Do not issue edits until this exact Hub has opened and published the scratch profile.
    Wait-ForState 'scratch library and workspace publication' {
        (Test-Path -LiteralPath (Join-Path $scratch 'library.db')) -and
            (Test-Path -LiteralPath (Join-Path $scratch 'shell-projects.json'))
    }
    Wait-ForState 'Launcher connection to the windowed shell' {
        $state = (Invoke-Operator @('status')).shell
        $state.pid -eq $desktop.Id -and $state.launcherConnected -eq $true
    }
    $created = Invoke-Operator @('workspace','create','Operator test')
    $id = $created.id
    if (-not $created.saved -or -not $id) { throw 'No saved workspace ID.' }
    Wait-ForState 'new workspace' { (Invoke-Operator @('workspace','list')).workspaces.id -contains $id }
    $renamed = Invoke-Operator @('workspace','rename',$id,'Renamed test')
    if (-not $renamed.saved) { throw 'Rename was not saved.' }
    Wait-ForState 'renamed workspace' {
        (Invoke-Operator @('workspace','list')).workspaces | Where-Object { $_.id -eq $id -and $_.name -eq 'Renamed test' }
    }
    if ((Invoke-Operator @('workspace','switch',$id)).selected -ne $id) { throw 'Switch failed.' }
    $deleted = Invoke-Operator @('workspace','delete',$id)
    if (-not $deleted.saved) { throw 'Delete was not saved.' }
    Wait-ForState 'active workspace fallback' {
        $list = Invoke-Operator @('workspace','list')
        $null -eq $list.active -and $list.workspaces.id -notcontains $id
    }
    Write-Output 'Operator smoke passed. Created, renamed, selected and deleted an empty workspace, then returned to Desktop.'
}
finally {
    foreach ($child in $hubProcess,$desktop) {
        if ($child -and -not $child.HasExited) {
            Stop-Process -InputObject $child -Force -ErrorAction SilentlyContinue
            $child.WaitForExit(5000) | Out-Null
        }
    }
    # Only the unique direct child created above can be removed.
    $path = [IO.Path]::GetFullPath($scratch)
    if ([IO.Path]::GetDirectoryName($path) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -and
        [IO.Path]::GetFileName($path).StartsWith('helios-operator-')) {
        Remove-Item -LiteralPath $path -Recurse -Force
    }
}
