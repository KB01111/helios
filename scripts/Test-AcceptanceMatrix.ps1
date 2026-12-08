<#
.SYNOPSIS
Checks a Helios acceptance matrix against the stable gates, and says whether that exact build can be called stable.

.DESCRIPTION
The matrix is a JSON file recorded for one commit:

  {
    "sha": "<40 hex>", "version": "0.5.3",
    "environments": {
      "ci":  { "kind": "ci", "os": "...", "gpu": "none", "displays": "none", "link": "<run URL>" },
      "pc1": { "kind": "hardware", "os": "Windows 11 26100.x", "gpu": "...", "displays": "1x 2560x1440@144" }
    },
    "gates": [
      { "id": "takeover-recovery", "result": "PASS", "environment": "pc1", "steps": "...",
        "artifacts": ["<link>"], "measured": "max 812 ms", "notes": "" }
    ]
  }

Gates and the evidence each accepts come from docs/release/acceptance-gates.json. A result is PASS, FAIL, BLOCKED
or NOT RUN; a gate missing from the matrix is NOT RUN. A PASS counts only when its environment's kind is evidence
the gate accepts, it names its steps and at least one artifact, and (for measured gates) records the measured value.
Measured results are kept apart from targets: the target comes from the gate list, never from the matrix.

Exit codes: 0 the matrix is valid (and, with -ForPromotion, every gate counts as PASS for -Sha); 1 with
-ForPromotion, some gate does not; 2 the matrix is malformed or for another commit.

.EXAMPLE
./scripts/Test-AcceptanceMatrix.ps1 -Matrix acceptance-matrix.json -Sha $sha -ForPromotion -Markdown matrix.md
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Matrix,
    [ValidatePattern('^[0-9a-f]{40}$')][string] $Sha,
    # Defaults to docs/release/acceptance-gates.json.
    [string] $Gates,
    [switch] $ForPromotion,
    [string] $Markdown
)

$ErrorActionPreference = 'Stop'
if (-not $Gates) { $Gates = Join-Path $PSScriptRoot '../docs/release/acceptance-gates.json' }
$results = 'PASS', 'FAIL', 'BLOCKED', 'NOT RUN'
$kinds = 'ci', 'vm', 'hardware'

function Stop-Malformed([string] $why) {
    Write-Output "Malformed acceptance matrix: $why"
    exit 2
}

$catalog = (Get-Content $Gates -Raw | ConvertFrom-Json).gates
try { $data = Get-Content $Matrix -Raw | ConvertFrom-Json } catch { Stop-Malformed "not JSON ($($_.Exception.Message))" }
if ($data.sha -notmatch '^[0-9a-f]{40}$') { Stop-Malformed 'sha must be the full 40-character commit.' }
if ($Sha -and $data.sha -ne $Sha) { Stop-Malformed "it is for $($data.sha), not $Sha." }

$environments = @{}
if ($data.environments) {
    foreach ($property in $data.environments.PSObject.Properties) {
        $environment = $property.Value
        if ($environment.kind -notin $kinds) { Stop-Malformed "environment '$($property.Name)' kind must be one of $($kinds -join ', ')." }
        foreach ($field in 'os', 'gpu', 'displays') {
            if (-not $environment.$field) { Stop-Malformed "environment '$($property.Name)' has no $field." }
        }
        $environments[$property.Name] = $environment
    }
}

$recorded = @{}
foreach ($gate in @($data.gates)) {
    if (-not $gate) { continue }
    if ($gate.id -notin $catalog.id) { Stop-Malformed "unknown gate '$($gate.id)'." }
    if ($recorded.ContainsKey($gate.id)) { Stop-Malformed "gate '$($gate.id)' is recorded twice." }
    if ($gate.result -notin $results) { Stop-Malformed "gate '$($gate.id)' result must be one of $($results -join ', ')." }
    if ($gate.result -in 'PASS', 'FAIL' -and -not $environments.ContainsKey([string]$gate.environment)) {
        Stop-Malformed "gate '$($gate.id)' names environment '$($gate.environment)', which is not listed."
    }
    $recorded[$gate.id] = $gate
}

$rows = foreach ($gate in $catalog) {
    $entry = $recorded[$gate.id]
    $result = if ($entry) { $entry.result } else { 'NOT RUN' }
    $environment = if ($entry -and $entry.environment) { $environments[[string]$entry.environment] } else { $null }
    $why = @()
    if ($result -eq 'PASS') {
        if ($environment.kind -notin $gate.evidence) { $why += "$($environment.kind) evidence does not count (needs $($gate.evidence -join ' or '))" }
        if (-not $entry.steps) { $why += 'no steps' }
        if (-not @($entry.artifacts | Where-Object { $_ }).Count) { $why += 'no artifact' }
        if ($gate.measured -and -not $entry.measured) { $why += 'no measured result' }
    }
    [pscustomobject]@{
        Gate = $gate.id
        Result = $result
        Counts = $result -eq 'PASS' -and -not $why
        Evidence = if ($environment) { "$($environment.kind) ($($entry.environment))" } else { '' }
        Target = [string]$gate.target
        Measured = if ($entry) { [string]$entry.measured } else { '' }
        Problem = ($why -join '; ')
        Steps = if ($entry) { [string]$entry.steps } else { '' }
        Artifacts = if ($entry) { @($entry.artifacts | Where-Object { $_ }) -join ' ' } else { '' }
        Notes = if ($entry) { [string]$entry.notes } else { '' }
        Title = $gate.title
    }
}

$rows | Format-Table Gate, Result, Counts, Evidence, Target, Measured, Problem -AutoSize | Out-String -Width 220 | Write-Output

if ($Markdown) {
    $cell = { param($text) ([string]$text) -replace '\|', '\|' -replace "`r?`n", ' ' }
    $lines = @("# Acceptance matrix for $($data.sha)", '')
    if ($data.version) { $lines += "Version $($data.version)."; $lines += '' }
    $lines += '| Environment | Kind | OS | GPU | Displays | Link |', '|---|---|---|---|---|---|'
    foreach ($name in $environments.Keys | Sort-Object) {
        $e = $environments[$name]
        $lines += "| $name | $($e.kind) | $(& $cell $e.os) | $(& $cell $e.gpu) | $(& $cell $e.displays) | $(& $cell $e.link) |"
    }
    $lines += '', '| Gate | Result | Counts for stable | Evidence | Target | Measured | Steps | Artifacts | Notes |', '|---|---|---|---|---|---|---|---|---|'
    foreach ($row in $rows) {
        $counts = if ($row.Counts) { 'yes' } elseif ($row.Problem) { "no: $($row.Problem)" } else { 'no' }
        $lines += "| $($row.Gate) | $($row.Result) | $(& $cell $counts) | $($row.Evidence) | $(& $cell $row.Target) | $(& $cell $row.Measured) | $(& $cell $row.Steps) | $(& $cell $row.Artifacts) | $(& $cell $row.Notes) |"
    }
    Set-Content -Path $Markdown -Value $lines -Encoding utf8
}

$missing = @($rows | Where-Object { -not $_.Counts })
if ($ForPromotion -and $missing) {
    Write-Output "Not stable: $($missing.Count) of $($rows.Count) gate(s) do not count as PASS ($($missing.Gate -join ', '))."
    exit 1
}
if ($ForPromotion) { Write-Output "Every gate passes with accepted evidence for $($data.sha)." }
exit 0
