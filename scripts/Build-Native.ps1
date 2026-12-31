<#
.SYNOPSIS
Builds Helios Core and the bundled plugins so the launcher build can package them.

.DESCRIPTION
Builds native/ (helios-core.exe and the helios developer CLI) in release mode and each first-party plugin for
wasm32-wasip2, then copies each plugin module next to its manifest as plugin.wasm. The launcher project picks these
up as optional content; without them Helios still runs and reports plugins as unavailable.

.PARAMETER Check
Also runs cargo fmt --check, clippy with warnings as errors, and the Rust tests.

.PARAMETER Desktop
Builds the GPUI desktop, the pinned Smooth companion and its source archive, and the PixelPerch top indicator
for the launcher MSIX. The three programs are staged together beside helios-gpui-shell.exe.
#>
[CmdletBinding()]
param([switch]$Check, [switch]$Desktop)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Invoke-Cargo {
    param([string[]]$Arguments, [string]$Directory)
    Push-Location $Directory
    try {
        & cargo @Arguments
        if ($LASTEXITCODE -ne 0) { throw "cargo $($Arguments -join ' ') failed with exit code $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }
}

$native = Join-Path $root 'native'
if ($Check) {
    Invoke-Cargo @('fmt', '--all', '--check') $native
    Invoke-Cargo @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings') $native
}
Invoke-Cargo @('build', '--release', '--locked', '-p', 'helios-core', '-p', 'helios-cli', '-p', 'helios-ai') $native

foreach ($plugin in Get-ChildItem (Join-Path $root 'plugins') -Directory) {
    $cargo = Join-Path $plugin.FullName 'Cargo.toml'
    if (-not (Test-Path $cargo)) { continue }
    # Use native/rust-toolchain.toml, which installs wasm32-wasip2 even when the user's default toolchain lacks it.
    Invoke-Cargo @('build', '--release', '--locked', '--target', 'wasm32-wasip2', '--manifest-path', $cargo) $native
    $crate = ((Select-String -Path $cargo -Pattern '^name\s*=\s*"(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value) -replace '-', '_'
    $module = Join-Path $plugin.FullName "target\wasm32-wasip2\release\$crate.wasm"
    Copy-Item $module (Join-Path $plugin.FullName 'plugin.wasm') -Force
    $hash = (Get-FileHash (Join-Path $plugin.FullName 'plugin.wasm') -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host "$($plugin.Name): plugin.wasm $((Get-Item $module).Length) bytes, sha256 $hash"
}

if ($Check) {
    Invoke-Cargo @('test', '--workspace') $native
}
Write-Host "Helios Core: $(Join-Path $native 'target\release\helios-core.exe')"

if ($Desktop) {
    $shell = Join-Path $native 'shell'
    if ($Check) {
        Invoke-Cargo @('fmt', '--all', '--check') $shell
        Invoke-Cargo @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings') $shell
        Invoke-Cargo @('test', '--workspace', '--locked') $shell
    }
    Invoke-Cargo @('build', '--release', '--locked') $shell

    & (Join-Path $PSScriptRoot "Build-Smooth.ps1") -Check:$Check

    # The operator discovers the guard beside itself, just as in the installed package.
    Copy-Item (Join-Path $native 'target\release\helios.exe') (Join-Path $shell 'target\release\helios.exe') -Force

    $perch = Join-Path $native 'vendor\pixelperch'
    if ($Check) {
        # Both variants, as upstream asks: the Helios copy builds on the Store's.
        Invoke-Cargo @('test', '--locked', '--features', 'helios') $perch
        Invoke-Cargo @('test', '--locked') $perch
    }
    Invoke-Cargo @('build', '--release', '--locked', '--features', 'helios') $perch
    Copy-Item (Join-Path $perch 'target\release\pixelperch.exe') (Join-Path $shell 'target\release\pixelperch.exe') -Force
    Write-Host "PixelPerch: $(Join-Path $shell 'target\release\pixelperch.exe')"
}
