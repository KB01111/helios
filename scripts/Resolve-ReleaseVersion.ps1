<#
.SYNOPSIS
Chooses the version for the next Helios release.

.DESCRIPTION
A tag already pointing at the commit wins, so a re-run cannot publish a second release. Otherwise the manifest
version (Major.Minor.Patch) is used when it is higher than every release or tag, and if not, the patch of the
highest existing version is bumped. Prints Major.Minor.Patch.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Current,
    [string[]] $Existing = @(),
    [string[]] $Tagged = @()
)

$ErrorActionPreference = 'Stop'

function ConvertTo-ReleaseVersion([string] $Value) {
    $text = "$Value".Trim() -replace '^v', ''
    if ($text -match '^\d+\.\d+\.\d+$') { [version]$text } else { $null }
}

function Get-Highest([string[]] $Values) {
    $Values | ForEach-Object { ConvertTo-ReleaseVersion $_ } | Where-Object { $_ } | Sort-Object | Select-Object -Last 1
}

$onCommit = Get-Highest $Tagged
if ($onCommit) { return $onCommit.ToString() }

$base = ConvertTo-ReleaseVersion $Current
if (-not $base) { throw "Invalid manifest version: $Current" }

$latest = Get-Highest $Existing
if ($latest -and $latest -ge $base) {
    return "$($latest.Major).$($latest.Minor).$($latest.Build + 1)"
}
$base.ToString()
