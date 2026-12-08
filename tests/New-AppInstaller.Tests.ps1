$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../scripts/New-AppInstaller.ps1'
$manifest = Join-Path $PSScriptRoot '../src/Helios.Launcher/Package.appxmanifest'
$output = Join-Path ([IO.Path]::GetTempPath()) "helios-appinstaller-$PID.xml"

try {
    & $script -Manifest $manifest -Version '0.5.7' -Repository 'owner/helios-xbox' -Output $output | Out-Null
    [xml]$file = Get-Content $output -Raw
    $root = $file.AppInstaller
    if ($root.Version -ne '0.5.7.0') { throw "Unexpected file version $($root.Version)." }
    if ($root.Uri -ne 'https://github.com/owner/helios-xbox/releases/latest/download/Helios-Desktop.appinstaller') {
        throw "The appinstaller must point at its stable latest URL, not $($root.Uri)."
    }
    $main = $root.MainPackage
    if ($main.Name -ne 'KB01111.HeliosLauncher' -or $main.Publisher -ne 'CN=Helios Launcher') {
        throw 'The package identity must match Package.appxmanifest, or Windows treats it as another app.'
    }
    if ($main.Uri -ne 'https://github.com/owner/helios-xbox/releases/download/v0.5.7/Helios-Desktop-0.5.7-x64.msix') {
        throw "The MSIX URL must name this release's asset, not $($main.Uri)."
    }
    if (-not $root.UpdateSettings.OnLaunch -or $null -eq $root.UpdateSettings.AutomaticBackgroundTask) {
        throw 'Updates must be checked on launch and in the background.'
    }
    try {
        & $script -Manifest $manifest -Version 'v1' -Repository 'owner/x' -Output $output
        throw 'An invalid version was accepted.'
    } catch {
        if ($_.Exception.Message -like 'An invalid version*') { throw }
    }
} finally {
    Remove-Item $output -ErrorAction SilentlyContinue
}
Write-Output 'App Installer file checks passed.'
