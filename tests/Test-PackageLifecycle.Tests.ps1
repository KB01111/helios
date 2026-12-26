$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../scripts/Test-PackageLifecycle.ps1'

# Without -Disposable it refuses before touching anything.
$output = & powershell -NoProfile -File $script -Previous 'missing-a.msix' -Current 'missing-b.msix' 2>&1 | Out-String
if ($LASTEXITCODE -ne 2 -or $output -notmatch 'Refusing') { throw "Expected a refusal (exit 2), got $LASTEXITCODE.`n$output" }

# Every gate the script reports is one the acceptance matrix knows.
$known = (Get-Content (Join-Path $PSScriptRoot '../docs/release/acceptance-gates.json') -Raw | ConvertFrom-Json).gates.id
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path $script), [ref] $null, [ref] $null)
$ids = $ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and $node.GetCommandName() -eq 'Add-Gate'
}, $true) | ForEach-Object { $_.CommandElements[1].Value }
if (@($ids).Count -ne 6) { throw "Expected six lifecycle gates, found $(@($ids).Count)." }
foreach ($id in $ids) { if ($id -notin $known) { throw "Gate '$id' is not in acceptance-gates.json." } }

# Every Add-AppxPackage call binds to one of the cmdlet's parameter sets.
$sets = (Get-Command Add-AppxPackage).ParameterSets
foreach ($call in $ast.FindAll({ param($node)
            $node -is [System.Management.Automation.Language.CommandAst] -and $node.GetCommandName() -eq 'Add-AppxPackage' }, $true)) {
    $used = @($call.CommandElements | Where-Object { $_ -is [System.Management.Automation.Language.CommandParameterAst] } | ForEach-Object ParameterName)
    $fits = $sets | Where-Object { $names = $_.Parameters.Name + 'ErrorAction'; -not ($used | Where-Object { $names -notcontains $_ }) }
    if (-not $fits) { throw "No Add-AppxPackage parameter set takes $($used -join ', '): $($call.Extent.Text)" }
}
# Exercise the file preparation alone without running an installer.
$copy = $ast.Find({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Copy-PartialPackage'
}, $true)
if ($null -eq $copy) { throw "Copy-PartialPackage was not found in $script." }
. ([scriptblock]::Create($copy.Extent.Text))
$sourcePath = [IO.Path]::GetTempFileName()
$destination = "$sourcePath.msix"
try {
    [IO.File]::WriteAllBytes($sourcePath, [byte[]](9, 8, 7, 6, 5))
    Copy-PartialPackage $sourcePath $destination
    if (([IO.File]::ReadAllBytes($destination) -join ',') -ne '9,8') { throw 'Expected a truncated prefix.' }
    if (([IO.File]::ReadAllBytes($sourcePath) -join ',') -ne '9,8,7,6,5') { throw 'Original package changed.' }
} finally {
    Remove-Item -LiteralPath $sourcePath, $destination -Force -ErrorAction SilentlyContinue
}
Write-Output 'Package lifecycle harness checks passed.'
