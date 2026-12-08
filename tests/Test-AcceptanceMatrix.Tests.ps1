$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../scripts/Test-AcceptanceMatrix.ps1'
$catalog = (Get-Content (Join-Path $PSScriptRoot '../docs/release/acceptance-gates.json') -Raw | ConvertFrom-Json).gates
$folder = Join-Path ([IO.Path]::GetTempPath()) "helios-matrix-tests-$PID"
New-Item -ItemType Directory -Force $folder | Out-Null
$sha = 'a' * 40

function New-Matrix([scriptblock] $change) {
    $matrix = [ordered]@{
        sha = $sha
        version = '0.5.3'
        environments = [ordered]@{
            ci = [ordered]@{ kind = 'ci'; os = 'Windows Server 2025'; gpu = 'none'; displays = 'none' }
            pc = [ordered]@{ kind = 'hardware'; os = 'Windows 11 26100'; gpu = 'Radeon'; displays = '1x 2560x1600' }
        }
        gates = @($catalog | ForEach-Object {
            [ordered]@{
                id = $_.id; result = 'PASS'; environment = $(if ($_.evidence -contains 'hardware') { 'pc' } else { 'ci' })
                steps = 'as documented'; artifacts = @('https://example.invalid/report'); measured = $(if ($_.measured) { '42 ms' } else { '' })
            }
        })
    }
    if ($change) { & $change $matrix }
    $path = Join-Path $folder "matrix-$([guid]::NewGuid().ToString('N')).json"
    $matrix | ConvertTo-Json -Depth 6 | Set-Content $path -Encoding utf8
    $path
}

function Test-Exit([string] $name, [int] $expected, [string] $path, [string[]] $more) {
    $output = & powershell -NoProfile -File $script -Matrix $path @more 2>&1 | Out-String
    if ($LASTEXITCODE -ne $expected) { throw "$name`: expected exit $expected, got $LASTEXITCODE.`n$output" }
    $output
}

function Set-Gate($matrix, [string] $id, [hashtable] $values) {
    $gate = $matrix.gates | Where-Object { $_.id -eq $id }
    foreach ($key in $values.Keys) { $gate[$key] = $values[$key] }
}

try {
    $all = New-Matrix
    $markdown = Join-Path $folder 'matrix.md'
    Test-Exit 'all pass' 0 $all @('-Sha', $sha, '-ForPromotion', '-Markdown', $markdown) | Out-Null
    $text = Get-Content $markdown -Raw
    if ($text -notmatch [regex]::Escape("# Acceptance matrix for $sha") -or $text -notmatch '\| perf-palette \| PASS \| yes \|') {
        throw "The Markdown matrix is missing its header or rows.`n$text"
    }

    # Another commit's matrix is never accepted.
    Test-Exit 'other sha' 2 $all @('-Sha', ('b' * 40), '-ForPromotion') | Out-Null

    # A benchmark on a CI runner is not a pass, however it reads.
    $ci = New-Matrix { param($m) Set-Gate $m 'perf-game-fps' @{ environment = 'ci' } }
    $output = Test-Exit 'ci benchmark' 1 $ci @('-Sha', $sha, '-ForPromotion')
    if ($output -notmatch 'perf-game-fps') { throw 'The CI benchmark was not named.' }

    # A missing gate is NOT RUN; BLOCKED, a PASS without artifacts and a measured gate without a value all block.
    foreach ($case in @(
            @{ Name = 'missing'; Change = { param($m) $m.gates = @($m.gates | Where-Object { $_.id -ne 'rollback' }) } },
            @{ Name = 'blocked'; Change = { param($m) Set-Gate $m 'takeover-live' @{ result = 'BLOCKED' } } },
            @{ Name = 'no artifact'; Change = { param($m) Set-Gate $m 'upgrade' @{ artifacts = @() } } },
            @{ Name = 'no measurement'; Change = { param($m) Set-Gate $m 'perf-palette' @{ measured = '' } } })) {
        $path = New-Matrix $case.Change
        Test-Exit $case.Name 1 $path @('-Sha', $sha, '-ForPromotion') | Out-Null
        # Without -ForPromotion the same matrix is a valid report.
        Test-Exit "$($case.Name) report" 0 $path @() | Out-Null
    }

    foreach ($case in @(
            @{ Name = 'unknown gate'; Change = { param($m) $m.gates += [ordered]@{ id = 'vibes'; result = 'PASS'; environment = 'pc' } } },
            @{ Name = 'bad result'; Change = { param($m) Set-Gate $m 'uninstall' @{ result = 'OK' } } },
            @{ Name = 'short sha'; Change = { param($m) $m.sha = 'abc123' } },
            @{ Name = 'unlisted environment'; Change = { param($m) Set-Gate $m 'accessibility' @{ environment = 'laptop' } } },
            @{ Name = 'environment without gpu'; Change = { param($m) $m.environments.pc.Remove('gpu') } })) {
        Test-Exit $case.Name 2 (New-Matrix $case.Change) @() | Out-Null
    }
}
finally {
    Remove-Item $folder -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Output 'Acceptance matrix checks passed.'
