<#
.SYNOPSIS
Writes Helios.appinstaller for a release, so installed copies update themselves.

.DESCRIPTION
The file points at the versioned MSIX of this release and is itself published under a stable "latest" URL. Windows
App Installer checks it when Helios starts (at most every 12 hours) and in the background, and installs a newer
version in place. In-place updates need every release to be signed with the same certificate (the
HELIOS_SIGNING_PFX secret in release.yml); without it each release has its own throwaway certificate and Windows
refuses the update.

.PARAMETER Manifest
Package.appxmanifest, for the package name and publisher.

.PARAMETER Version
The release version (Major.Minor.Patch); the package version is Version.0.

.PARAMETER Repository
owner/name on GitHub.

.PARAMETER Output
Where to write the .appinstaller file.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Manifest,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[\w.-]+/[\w.-]+$')][string]$Repository,
    [Parameter(Mandatory)][string]$Output
)

$ErrorActionPreference = 'Stop'
[xml]$package = Get-Content $Manifest -Raw
$identity = $package.Package.Identity
if (-not $identity.Name -or -not $identity.Publisher) { throw 'The manifest has no package identity.' }

$base = "https://github.com/$Repository/releases"
$self = "$base/latest/download/Helios.appinstaller"
$msix = "$base/download/v$Version/Helios-Launcher-$Version-x64.msix"
$escape = { param($text) [Security.SecurityElement]::Escape($text) }

$xml = @"
<?xml version="1.0" encoding="utf-8"?>
<AppInstaller xmlns="http://schemas.microsoft.com/appx/appinstaller/2021" Version="$Version.0" Uri="$(& $escape $self)">
  <MainPackage Name="$(& $escape $identity.Name)" Publisher="$(& $escape $identity.Publisher)" Version="$Version.0"
    ProcessorArchitecture="x64" Uri="$(& $escape $msix)" />
  <UpdateSettings>
    <OnLaunch HoursBetweenUpdateChecks="12" ShowPrompt="false" UpdateBlocksActivation="false" />
    <AutomaticBackgroundTask />
    <ForceUpdateFromAnyVersion>false</ForceUpdateFromAnyVersion>
  </UpdateSettings>
</AppInstaller>
"@
Set-Content -Path $Output -Value $xml -Encoding utf8
Write-Host "Helios.appinstaller: $msix"
