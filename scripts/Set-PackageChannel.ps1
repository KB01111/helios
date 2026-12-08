<#
.SYNOPSIS
Makes Package.appxmanifest the Desktop (stable) or Xbox (preview) package.

.DESCRIPTION
The Xbox package declares the windows.gamingApp extension and the Microsoft.appCategory.gamingHome custom capability,
which list Helios as an Xbox mode home app. Windows installs a package with that capability only while Developer
Mode is on (CustomCapability.SCCD), so it cannot be the stable package a standard user installs.

-Channel Desktop removes both, and nothing else: the package identity, the apps (Helios, Helios Recovery), the
startup task and every other capability stay, so Desktop installs as a standard user and upgrades a copy of either
channel in place with its settings. Build it with -p:HeliosChannel=Desktop, which also leaves CustomCapability.SCCD
out of the package.

-Channel Xbox leaves the manifest as it is in the repository. Both are idempotent.

.PARAMETER Manifest
The Package.appxmanifest to change in place (or to read, with -Output).

.PARAMETER Output
Write the result here instead of changing -Manifest.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Manifest,
    [Parameter(Mandatory)][ValidateSet('Desktop', 'Xbox')][string]$Channel,
    [string]$Output
)

$ErrorActionPreference = 'Stop'
$path = (Resolve-Path $Manifest).Path
$target = if ($Output) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output) } else { $path }
$bytes = [IO.File]::ReadAllBytes($path)
$bom = $bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF
$text = [Text.Encoding]::UTF8.GetString($bytes, $(if ($bom) { 3 } else { 0 }), $bytes.Length - $(if ($bom) { 3 } else { 0 }))

if ($Channel -eq 'Desktop') {
    # Text edits, so the rest of the file stays byte for byte as written; the XML check below fails loudly if a
    # change to the manifest's layout leaves an Xbox-only declaration behind.
    $patterns = @(
        # The comment above the capability, then the capability.
        '(?m)^[ \t]*<!--[^\r\n]*gaming home[^\r\n]*-->\r?\n(?=[ \t]*<uap4:CustomCapability)',
        '(?m)^[ \t]*<uap4:CustomCapability\s+Name="Microsoft\.appCategory\.gamingHome[^"]*"\s*/>[ \t]*\r?\n',
        # The comment above the gaming app extension, then the extension.
        '(?m)^[ \t]*<!--[^\r\n]*Xbox mode[^\r\n]*-->\r?\n(?=[ \t]*<uap3:Extension Category="windows\.appExtension">\s*<uap3:AppExtension\s+Name="windows\.gamingApp")',
        '(?ms)^[ \t]*<uap3:Extension Category="windows\.appExtension">\s*<uap3:AppExtension\s+Name="windows\.gamingApp".*?</uap3:Extension>[ \t]*\r?\n'
    )
    $removed = 0
    foreach ($pattern in $patterns) {
        $count = ([regex]::Matches($text, $pattern)).Count
        $text = [regex]::Replace($text, $pattern, '')
        $removed += $count
    }
    $check = [xml]$text
    if ($check.SelectSingleNode('//*[local-name()="CustomCapability" and starts-with(@Name, "Microsoft.appCategory.gamingHome")]') -or
        $check.SelectSingleNode('//*[local-name()="AppExtension" and @Name="windows.gamingApp"]')) {
        throw 'The manifest changed shape: an Xbox-only declaration is still there. Update Set-PackageChannel.ps1.'
    }
    Write-Host "Desktop channel: removed $removed Xbox-only item(s) (the gaming home capability, the gaming app extension and their comments)."
}

$out = [Text.Encoding]::UTF8.GetBytes($text)
if ($bom) { $out = [byte[]](0xEF, 0xBB, 0xBF) + $out }
[IO.File]::WriteAllBytes($target, $out)
