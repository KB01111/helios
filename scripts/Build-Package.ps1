<#
.SYNOPSIS
Builds the Helios Launcher MSIX for one channel and checks what is in it.

.DESCRIPTION
Desktop is the stable everyday package: no Xbox custom capability, so it installs as a standard user with
Developer Mode off. Xbox is the preview package that can be the Xbox mode home app. Both come from
src/Helios.Launcher: the Desktop build runs scripts/Set-PackageChannel.ps1 over Package.appxmanifest for the
duration of the build (the original is put back afterwards) and leaves CustomCapability.SCCD out. Build Helios Core
and Desktop first (scripts/Build-Native.ps1 -Desktop). The package is unsigned; signing is the release workflows' job.

.EXAMPLE
./scripts/Build-Package.ps1 -Channel Desktop -Output artifacts/Helios-Desktop-0.5.3-x64.msix
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Desktop', 'Xbox')][string] $Channel,
    [Parameter(Mandatory)][string] $Output
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$project = Join-Path $root 'src/Helios.Launcher/Helios.Launcher.csproj'
$manifest = Join-Path $root 'src/Helios.Launcher/Package.appxmanifest'
$packages = Join-Path $root 'src/Helios.Launcher/AppPackages'
# The build rewrites the manifest and clears AppPackages in this checkout, so two builds at once would package each
# other's manifest. One build per checkout: a second one stops instead of producing a wrong package.
$key = [BitConverter]::ToString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($root.ToLowerInvariant()))).Replace('-', '').Substring(0, 16)
$lock = [Threading.Mutex]::new($false, "Local\HeliosBuildPackage-$key")
$locked = $false
try { $locked = $lock.WaitOne(0) } catch [Threading.AbandonedMutexException] { $locked = $true }
if (-not $locked) { throw 'Another package build is running in this checkout. Run Desktop and Xbox builds one after the other.' }
try {
    $original = [IO.File]::ReadAllBytes($manifest)
    try {
        if (Test-Path $packages) { Remove-Item $packages -Recurse -Force }
        & (Join-Path $PSScriptRoot 'Set-PackageChannel.ps1') -Manifest $manifest -Channel $Channel -Output $manifest
        dotnet build $project -c Release -p:Platform=x64 -p:HeliosChannel=$Channel -p:SelfContained=true `
            -p:WindowsAppSDKSelfContained=true -p:GenerateAppxPackageOnBuild=true -p:AppxBundle=Never `
            -p:UapAppxPackageBuildMode=SideloadOnly -p:AppxSymbolPackageEnabled=false
        if ($LASTEXITCODE -ne 0) { throw "The $Channel package build failed ($LASTEXITCODE)." }
    } finally {
        [IO.File]::WriteAllBytes($manifest, $original)
    }
    $built = @(Get-ChildItem $packages -Recurse -Filter 'Helios.Launcher_*_x64.msix')
    if ($built.Count -ne 1) { throw "Expected one launcher MSIX, found $($built.Count)." }
    & (Join-Path $PSScriptRoot 'Test-PackageContents.ps1') -Package $built[0].FullName -Channel $Channel -VerifyBuild

    $folder = Split-Path $Output -Parent
    if ($folder) { New-Item -ItemType Directory -Force $folder | Out-Null }
    Copy-Item $built[0].FullName $Output -Force
} finally {
    $lock.ReleaseMutex()
    $lock.Dispose()
}
