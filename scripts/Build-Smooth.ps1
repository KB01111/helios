# Build the independent GPL companion and ship the exact patched source with it.
[CmdletBinding()]
param([switch]$DebugBuild, [switch]$Check)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$revision = '0b93af734ee2cc3ff02f89d10e24eb874bd22107'
$target = Join-Path $root 'native\shell\target'
$patch = Join-Path $root 'native\smooth\helios.patch'
$hash = (Get-FileHash $patch).Hash.Substring(0, 12)
$source = Join-Path $target "smooth-$($revision.Substring(0, 10))-$hash"
$profile = if ($DebugBuild) { 'debug' } else { 'release' }
$out = Join-Path $target $profile
New-Item -ItemType Directory -Force $source, $out | Out-Null
function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE) { throw "$Program $Arguments failed ($LASTEXITCODE)" }
}
Push-Location $source
try {
    if (!(Test-Path .git)) { Invoke-Checked git @('init', '-q') }
    if (!(Test-Path .git/helios-tree)) {
        Invoke-Checked git @('fetch', '--depth=1', 'https://github.com/KB01111/smooth.git', $revision)
        Invoke-Checked git @('-c','core.autocrlf=false','checkout','--detach',$revision)
        Invoke-Checked git @('-c','core.autocrlf=false','apply','--index',$patch)
        $tree = Invoke-Checked git @('write-tree')
        Set-Content .git/helios-tree $tree -Encoding ascii
    }
    $tree = Get-Content .git/helios-tree
    Invoke-Checked git @('diff','--exit-code',$tree,'--')
    $envBefore = $env:CARGO_TARGET_DIR
    try {
        $env:CARGO_TARGET_DIR = Join-Path $target 'smooth-build'
        if ($Check) { Invoke-Checked cargo @('test','--locked','--workspace') }
        $build = @('build','--locked','-p','smooth-shell')
        if (!$DebugBuild) { $build += '--release' }
        Invoke-Checked cargo $build
        Copy-Item "$env:CARGO_TARGET_DIR\$profile\smooth.exe" "$out\helios-smooth.exe" -Force
    } finally { $env:CARGO_TARGET_DIR = $envBefore }
    Invoke-Checked git @('archive','--format=zip', "--output=$out\Smooth-source.zip", $tree)
    Copy-Item LICENSE "$out\Smooth-LICENSE.txt" -Force
} finally { Pop-Location }
