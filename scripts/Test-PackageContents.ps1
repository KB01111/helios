<#
.SYNOPSIS
Checks a built Helios Launcher MSIX: Helios Desktop, the taskbar guard, Helios Recovery and the channel's capabilities.

.DESCRIPTION
Both channels carry the hub, Helios Desktop (helios-gpui-shell.exe), the taskbar guard, PixelPerch (the bar's island), the opt-in sign-in startup
task, the Helios Recovery Start entry and its helios-recover alias. The Xbox channel adds the gaming home custom
capability, the windows.gamingApp extension and CustomCapability.SCCD; the Desktop channel must have none of them,
or a standard user could not install it with Developer Mode off. Throws on the first problem.

.EXAMPLE
./scripts/Test-PackageContents.ps1 -Package artifacts/Helios-Desktop-0.5.3-x64.msix -Channel Desktop
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Package,
    [Parameter(Mandatory)][ValidateSet('Desktop', 'Xbox')][string] $Channel
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead((Resolve-Path $Package).Path)
try {
    foreach ($file in 'HeliosDesktop/helios-gpui-shell.exe', 'HeliosDesktop/helios-guard.exe',
        'HeliosDesktop/pixelperch.exe', 'HeliosDesktop/PixelPerch-LICENSE.txt') {
        $entry = $archive.GetEntry($file)
        if (-not $entry -or $entry.Length -eq 0) { throw "$file is missing from $Package." }
    }
    $reader = [IO.StreamReader]::new($archive.GetEntry('AppxManifest.xml').Open())
    try { [xml]$manifest = $reader.ReadToEnd() } finally { $reader.Dispose() }
    $sccd = [bool]($archive.Entries | Where-Object { $_.FullName -match '(^|/)CustomCapability\.SCCD$' })
} finally {
    $archive.Dispose()
}

function Find([string] $xpath) { [bool]$manifest.SelectSingleNode($xpath) }
if (-not (Find '//*[local-name()="StartupTask" and @TaskId="HeliosDesktopSignIn" and @Enabled="false"]')) {
    throw 'The opt-in Helios Desktop startup task is missing.'
}
# Helios Recovery: a Start entry and the helios-recover alias that run the guard with GPUI and WinUI closed.
if (-not (Find '//*[local-name()="Application" and @Id="Recovery" and @Executable="HeliosDesktop\helios-guard.exe"]')) {
    throw 'The Helios Recovery entry is missing.'
}
if (-not (Find '//*[local-name()="ExecutionAlias" and @Alias="helios-recover.exe"]')) { throw 'The helios-recover alias is missing.' }

$gaming = @{
    'the gaming home custom capability' = Find '//*[local-name()="CustomCapability" and starts-with(@Name, "Microsoft.appCategory.gamingHome")]'
    'the windows.gamingApp extension' = Find '//*[local-name()="AppExtension" and @Name="windows.gamingApp"]'
    'CustomCapability.SCCD' = $sccd
}
foreach ($item in $gaming.GetEnumerator()) {
    if ($Channel -eq 'Desktop' -and $item.Value) { throw "The Desktop package must not carry $($item.Key)." }
    if ($Channel -eq 'Xbox' -and -not $item.Value) { throw "The Xbox package is missing $($item.Key)." }
}
$identity = $manifest.Package.Identity
Write-Output "$Channel package checks passed: $($identity.Name) $($identity.Version), publisher $($identity.Publisher)."
