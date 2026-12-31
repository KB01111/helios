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
    [Parameter(Mandatory)][ValidateSet('Desktop', 'Xbox')][string] $Channel,
    [switch] $VerifyBuild
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead((Resolve-Path $Package).Path)
try {
    $root = Split-Path $PSScriptRoot -Parent
    $payload = @{
        'HeliosCore/helios-core.exe' = 'native/target/release/helios-core.exe'
        'HeliosCore/helios-ai.exe' = 'native/target/release/helios-ai.exe'
        'HeliosDesktop/helios.exe' = 'native/target/release/helios.exe'
        'HeliosDesktop/helios-gpui-shell.exe' = 'native/shell/target/release/helios-gpui-shell.exe'
        'HeliosDesktop/helios-guard.exe' = 'native/shell/target/release/helios-guard.exe'
        'HeliosDesktop/helios-smooth.exe' = 'native/shell/target/release/helios-smooth.exe'
        'HeliosDesktop/Smooth-source.zip' = 'native/shell/target/release/Smooth-source.zip'
        'HeliosDesktop/Smooth-LICENSE.txt' = 'native/shell/target/release/Smooth-LICENSE.txt'
        'HeliosDesktop/pixelperch.exe' = 'native/shell/target/release/pixelperch.exe'
        'HeliosDesktop/PixelPerch-LICENSE.txt' = 'native/vendor/pixelperch/LICENSE'
        'HeliosDesktop/WinRust-LICENSE.txt' = 'native/shell/helios-gpui-shell/assets/WinRust-LICENSE.txt'
        'Plugins/focus/helios-plugin.toml' = 'plugins/focus/helios-plugin.toml'
        'Plugins/focus/plugin.wasm' = 'plugins/focus/plugin.wasm'
    }
    foreach ($file in $payload.Keys) {
        $entry = $archive.GetEntry($file)
        if (-not $entry -or $entry.Length -eq 0) { throw "$file is missing from $Package." }
        if ($VerifyBuild) {
            $inputHash = (Get-FileHash -LiteralPath (Join-Path $root $payload[$file]) -Algorithm SHA256).Hash
            $stream = $entry.Open()
            try { $packagedHash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
            finally { $stream.Dispose() }
            if ($inputHash -ne $packagedHash) {
                throw "$file differs from the release build. Finish native builds before packaging and rebuild the MSIX."
            }
        }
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
if (-not (Find '//*[local-name()="Extension" and @Executable="HeliosDesktop\helios.exe"]//*[local-name()="ExecutionAlias" and @Alias="helios.exe"]')) { throw 'The helios operator alias is missing.' }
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
