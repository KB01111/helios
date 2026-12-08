<#
.SYNOPSIS
Installs Helios Launcher and optionally makes it the Windows Xbox mode home app.

.DESCRIPTION
Helios ships in two channels built from one source (scripts/Set-PackageChannel.ps1):

- Desktop (stable): the everyday Helios Desktop package. It declares no custom capability, so it installs as a
  standard user with Developer Mode off. Administrator rights are needed only to trust a -Certificate; a package
  signed by a publicly trusted certificate needs neither.
- Xbox (preview): adds the windows.gamingApp extension and the Microsoft.appCategory.gamingHome custom capability,
  which list Helios under Settings > Gaming > Xbox mode > Choose home app. Windows accepts that capability's
  developer descriptor (CustomCapability.SCCD) only while Developer Mode is on, so the script turns Developer Mode on
  for the install and restores the previous setting afterwards. Run it elevated, signed in as the user who will play.

The channel of a -Package is read from the package itself. An -AppInstaller install is Desktop unless -Channel Xbox
or -SetAsXboxHome says otherwise.

Install from a release's Helios-Desktop.appinstaller (-AppInstaller) to keep the copy updated: Windows registers the file as
the update source and installs later releases signed with the same certificate in place. A bare -Package install does
not update itself.

.EXAMPLE
.\Install-Helios.ps1 -AppInstaller https://github.com/KB01111/helios/releases/latest/download/Helios-Desktop.appinstaller

.EXAMPLE
.\Install-Helios.ps1 -Package .\Helios-Desktop-0.5.0-x64.msix

.EXAMPLE
.\Install-Helios.ps1 -Package .\Helios-Launcher-0.5.0-x64.msix -Certificate .\Helios-Preview.cer -SetAsXboxHome

.EXAMPLE
.\Install-Helios.ps1 -HomeOnly -StartInXboxMode

.EXAMPLE
.\Install-Helios.ps1 -RestoreXboxApp
#>
[CmdletBinding(DefaultParameterSetName = 'Install')]
param(
    [Parameter(ParameterSetName = 'Install')]
    [string] $Package,

    # A Helios-Desktop.appinstaller file or URL. Installing through it registers the update feed.
    [Parameter(ParameterSetName = 'Install')]
    [string] $AppInstaller,

    [Parameter(ParameterSetName = 'Install')]
    [string] $Certificate,

    # Which package an -AppInstaller feed installs. A -Package says for itself.
    [Parameter(ParameterSetName = 'Install')]
    [ValidateSet('Desktop', 'Xbox')]
    [string] $Channel,

    [Parameter(ParameterSetName = 'Install')]
    [switch] $SetAsXboxHome,

    [Parameter(ParameterSetName = 'Install')]
    [Parameter(ParameterSetName = 'Home')]
    [switch] $StartInXboxMode,

    [Parameter(ParameterSetName = 'Home', Mandatory)]
    [switch] $HomeOnly,

    [Parameter(ParameterSetName = 'Restore', Mandatory)]
    [switch] $RestoreXboxApp
)

$ErrorActionPreference = 'Stop'
$PackageName = 'KB01111.HeliosLauncher'
$XboxApp = 'Microsoft.GamingApp_8wekyb3d8bbwe!Microsoft.Xbox.App'
$GamingKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\GamingConfiguration'
$UnlockKey = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock'

if ($PSCmdlet.ParameterSetName -eq 'Install') {
    if ([bool]$Package -eq [bool]$AppInstaller) {
        throw 'Give either -Package (a one-off install) or -AppInstaller (an install that follows releases).'
    }
    if ($StartInXboxMode -and -not $SetAsXboxHome) {
        throw '-StartInXboxMode requires -SetAsXboxHome when installing Helios.'
    }
}

function Test-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Set-GamingHome([string] $AppId, [Nullable[bool]] $Startup) {
    if (-not (Test-Path $GamingKey)) { New-Item -Path $GamingKey -Force | Out-Null }
    Set-ItemProperty -Path $GamingKey -Name GamingHomeApp -Value $AppId -Type String
    if ($null -ne $Startup) {
        Set-ItemProperty -Path $GamingKey -Name StartupToGamingHome -Value ([int]$Startup) -Type DWord
    }
    Write-Host "Xbox mode home set to $AppId$(if ($null -ne $Startup) { ", start in Xbox mode: $Startup" })."
}

# The Xbox channel is the one that declares the gaming home custom capability (and so needs Developer Mode).
function Get-PackageChannel([string] $Path) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $entry = $archive.GetEntry('AppxManifest.xml')
        if (-not $entry) { throw "$Path is not an MSIX package." }
        $reader = [IO.StreamReader]::new($entry.Open())
        try { [xml]$manifest = $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally {
        $archive.Dispose()
    }
    $capability = $manifest.SelectSingleNode('//*[local-name()="CustomCapability" and starts-with(@Name, "Microsoft.appCategory.gamingHome")]')
    if ($capability) { 'Xbox' } else { 'Desktop' }
}

function Get-HeliosAppId {
    $installed = Get-AppxPackage -Name $PackageName | Select-Object -First 1
    if (-not $installed) { throw 'Helios Launcher is not installed for this user.' }
    "$($installed.PackageFamilyName)!App"
}

switch ($PSCmdlet.ParameterSetName) {
    'Restore' {
        Set-GamingHome $XboxApp $null
        Write-Host 'Xbox mode will open the Xbox app again. Helios stays installed.'
        return
    }
    'Home' {
        Set-GamingHome (Get-HeliosAppId) $(if ($StartInXboxMode) { $true } else { $null })
        return
    }
}

if ($Package) {
    $Package = (Resolve-Path $Package).Path
    $packaged = Get-PackageChannel $Package
    if ($Channel -and $Channel -ne $packaged) { throw "$Package is the $packaged package, not $Channel." }
    $Channel = $packaged
} else {
    if ($AppInstaller -notmatch '^https://') { $AppInstaller = (Resolve-Path $AppInstaller).Path }
    # The stable feed (Helios-Desktop.appinstaller) installs the Desktop package.
    if (-not $Channel) { $Channel = if ($SetAsXboxHome -and $AppInstaller -notmatch 'Helios-Desktop') { 'Xbox' } else { 'Desktop' } }
}
if ($SetAsXboxHome -and $Channel -ne 'Xbox') {
    throw 'Only the Xbox channel package can be the Xbox mode home app. The Desktop package runs Helios Desktop.'
}
$needsDeveloperMode = $Channel -eq 'Xbox'
if (($Certificate -or $needsDeveloperMode) -and -not (Test-Administrator)) {
    throw 'Run this script from an elevated PowerShell prompt. Trusting a certificate and the Xbox channel''s Developer Mode need administrator rights.'
}

if ($Certificate) {
    $Certificate = (Resolve-Path $Certificate).Path
    Import-Certificate -FilePath $Certificate -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
    Write-Host 'Trusted the Helios preview certificate (Local Machine > Trusted People).'
}

$previous = (Get-ItemProperty -Path $UnlockKey -Name AllowDevelopmentWithoutDevLicense -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense
$enabledHere = $needsDeveloperMode -and $previous -ne 1
try {
    if ($enabledHere) {
        if (-not (Test-Path $UnlockKey)) { New-Item -Path $UnlockKey -Force | Out-Null }
        Set-ItemProperty -Path $UnlockKey -Name AllowDevelopmentWithoutDevLicense -Value 1 -Type DWord
        Write-Host 'Developer Mode turned on for the install.'
    }
    if ($AppInstaller) {
        # The App Installer parameter set has no -ForceApplicationShutdown; this is its equivalent.
        Add-AppxPackage -AppInstallerFile $AppInstaller -ForceTargetApplicationShutdown
        Write-Host 'Helios Launcher installed. Windows checks the release feed for updates.'
    } else {
        Add-AppxPackage -Path $Package -ForceApplicationShutdown
        Write-Host 'Helios Launcher installed. This copy does not update itself; use -AppInstaller for that.'
    }
}
finally {
    if ($enabledHere) {
        if ($null -eq $previous) {
            Remove-ItemProperty -Path $UnlockKey -Name AllowDevelopmentWithoutDevLicense -ErrorAction SilentlyContinue
        } else {
            Set-ItemProperty -Path $UnlockKey -Name AllowDevelopmentWithoutDevLicense -Value $previous -Type DWord
        }
        Write-Host 'Developer Mode restored to its previous setting.'
    }
}

if ($SetAsXboxHome) {
    # What a feed installs is only known now: never point Xbox mode at a package without the gaming home extension.
    $installed = Get-AppxPackage -Name $PackageName | Select-Object -First 1
    [xml]$manifest = Get-Content (Join-Path $installed.InstallLocation 'AppxManifest.xml') -Raw
    if (-not $manifest.SelectSingleNode('//*[local-name()="AppExtension" and @Name="windows.gamingApp"]')) {
        throw 'The installed package is the Desktop channel, which cannot be the Xbox mode home app. Install the Xbox preview package for that.'
    }
    Set-GamingHome (Get-HeliosAppId) $(if ($StartInXboxMode) { $true } else { $null })
    Write-Host 'Check Settings > Gaming > Xbox mode: Helios should be the selected home app.'
} elseif ($Channel -eq 'Desktop') {
    Write-Host 'Open Helios Launcher from Start and select Open Helios Desktop. If anything goes wrong, Helios Recovery (or helios-recover) gives Windows its taskbar back.'
} else {
    Write-Host 'Choose Helios under Settings > Gaming > Xbox mode > Choose home app if the picker is available.'
}
