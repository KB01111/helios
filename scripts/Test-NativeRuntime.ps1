# Hosted runners have the VC++ redistributable installed. A launch test there
# cannot detect a missing runtime on a clean Windows desktop or during recovery.
param([Parameter(Mandatory)][string[]] $Executables)

$ErrorActionPreference = 'Stop'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$dumpbin = & $vswhere -prerelease -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
    -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
if (-not $dumpbin) { throw 'MSVC dumpbin.exe is required to inspect Windows runtime dependencies.' }

foreach ($exe in $Executables) {
    $path = (Resolve-Path -LiteralPath $exe).Path
    $imports = & $dumpbin /nologo /dependents $path
    if ($LASTEXITCODE -ne 0 -or -not ($imports -match '^\s*\S+\.dll\s*$')) {
        throw "Cannot read DLL dependencies of $path."
    }
    $runtime = $imports -match '^\s*(vcruntime|msvcp|concrt|vcomp|vccorlib)14\w*\.dll\s*$'
    if ($runtime) { throw "$path requires the VC++ redistributable ($($runtime.Trim() -join ', '))." }
    Write-Host "$exe has no VC++ redistributable imports."
}
