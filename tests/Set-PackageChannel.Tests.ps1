$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../scripts/Set-PackageChannel.ps1'
$manifest = Join-Path $PSScriptRoot '../src/Helios.Launcher/Package.appxmanifest'
$folder = Join-Path ([IO.Path]::GetTempPath()) ("helios-channel-tests-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $folder | Out-Null

function Read-Manifest([string] $path) { [xml](Get-Content $path -Raw) }
function Has([xml] $xml, [string] $xpath) { [bool]$xml.SelectSingleNode($xpath) }
$gamingHome = '//*[local-name()="CustomCapability" and starts-with(@Name, "Microsoft.appCategory.gamingHome")]'
$gamingApp = '//*[local-name()="AppExtension" and @Name="windows.gamingApp"]'

try {
    $original = Read-Manifest $manifest
    if (-not (Has $original $gamingHome) -or -not (Has $original $gamingApp)) {
        throw 'The repository manifest is the Xbox package: it should declare both Xbox-only items.'
    }

    $desktop = Join-Path $folder 'desktop.xml'
    & $script -Manifest $manifest -Channel Desktop -Output $desktop | Out-Null
    $xml = Read-Manifest $desktop
    if (Has $xml $gamingHome) { throw 'Desktop still declares the gaming home custom capability.' }
    if (Has $xml $gamingApp) { throw 'Desktop still declares the gaming app extension.' }
    # Everything else stays: identity (so it upgrades either channel in place), both apps, the startup task, the
    # recovery alias and the other capabilities.
    $ns = @{ m = 'http://schemas.microsoft.com/appx/manifest/foundation/windows10' }
    if ($xml.Package.Identity.Name -ne $original.Package.Identity.Name -or
        $xml.Package.Identity.Publisher -ne $original.Package.Identity.Publisher) { throw 'Desktop changed the package identity.' }
    foreach ($xpath in @(
            '//*[local-name()="Application" and @Id="App"]',
            '//*[local-name()="Application" and @Id="Recovery"]',
            '//*[local-name()="ExecutionAlias" and @Alias="helios-recover.exe"]',
            '//*[local-name()="Extension" and @Executable="HeliosDesktop\helios.exe"]//*[local-name()="ExecutionAlias" and @Alias="helios.exe"]',
            '//*[local-name()="StartupTask" and @TaskId="HeliosDesktopSignIn"]',
            '//*[local-name()="Capability" and @Name="runFullTrust"]',
            '//*[local-name()="DeviceCapability" and @Name="radios"]')) {
        if (-not (Has $xml $xpath)) { throw "Desktop lost $xpath" }
    }
    # Only the Xbox-only lines differ.
    $before = (Get-Content $manifest) | Where-Object { $_ -notmatch 'gamingHome|gamingApp|gaming home|Xbox mode > Choose home app|windows\.appExtension|Windows gaming home and library' }
    $after = Get-Content $desktop
    $difference = Compare-Object $before $after | Where-Object { $_.InputObject.Trim() -notin @('</uap3:Extension>') }
    if ($difference) { throw "Desktop changed more than the Xbox-only lines: $($difference | Out-String)" }

    # Idempotent, and a byte-for-byte no-op for Xbox.
    $again = Join-Path $folder 'again.xml'
    & $script -Manifest $desktop -Channel Desktop -Output $again | Out-Null
    if ((Get-FileHash $again).Hash -ne (Get-FileHash $desktop).Hash) { throw 'Desktop is not idempotent.' }
    $xbox = Join-Path $folder 'xbox.xml'
    & $script -Manifest $manifest -Channel Xbox -Output $xbox | Out-Null
    if ((Get-FileHash $xbox).Hash -ne (Get-FileHash $manifest).Hash) { throw 'Xbox changed the manifest.' }

    # Verify a scratch package against its own build tree. Updating the CLI
    # after packaging must make the release check fail even if the alias exists.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $scripts = New-Item -ItemType Directory -Path (Join-Path $folder 'scripts')
    $verify = Join-Path $scripts.FullName 'Test-PackageContents.ps1'
    Copy-Item (Join-Path $PSScriptRoot '../scripts/Test-PackageContents.ps1') $verify
    $files = @{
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
    $package = Join-Path $folder 'fixture.msix'
    $zip = [IO.Compression.ZipFile]::Open($package, 'Create')
    try {
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $desktop, 'AppxManifest.xml') | Out-Null
        foreach ($file in $files.Keys) {
            $source = Join-Path $folder $files[$file]
            New-Item -ItemType Directory -Force (Split-Path $source -Parent) | Out-Null
            Set-Content -LiteralPath $source -Value $file -Encoding ascii
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $source, $file) | Out-Null
        }
    } finally { $zip.Dispose() }
    & $verify -Package $package -Channel Desktop -VerifyBuild
    Set-Content -LiteralPath (Join-Path $folder $files['HeliosDesktop/helios.exe']) -Value 'changed'
    try {
        & $verify -Package $package -Channel Desktop -VerifyBuild
        throw 'A stale CLI was accepted.'
    } catch {
        if ($_.Exception.Message -notlike 'HeliosDesktop/helios.exe differs*') { throw }
    }
}
finally {
    Remove-Item $folder -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Output 'Package channel checks passed.'
