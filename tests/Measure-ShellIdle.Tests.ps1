$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../scripts/Measure-ShellIdle.ps1'
$folder = Join-Path ([IO.Path]::GetTempPath()) "helios-measure-tests-$PID"
New-Item -ItemType Directory -Force $folder | Out-Null

# Judges a report like the one CI wrote on 2026-12-07, with some numbers replaced ($null removes one), against the
# budgets passed in $budgets.
function Test-Verdict([string] $name, [hashtable] $change, [hashtable] $budgets, [int] $expected, [string] $says) {
    $report = [ordered]@{
        startMilliseconds = 166
        visible           = [ordered]@{ seconds = 12.0; frames = 18; cpuPercent = 0.4; fps = 1.5 }
        hidden            = [ordered]@{ seconds = 12.0; frames = 0; cpuPercent = 0.0 }
    }
    foreach ($key in $change.Keys) {
        $part, $field = $key -split '\.'
        if ($null -eq $change[$key]) { $report[$part].Remove($field) }
        elseif ($field) { $report[$part][$field] = $change[$key] }
        else { $report[$part] = $change[$key] }
    }
    $path = Join-Path $folder "$name.json"
    $report | ConvertTo-Json | Set-Content $path -Encoding utf8
    $output = (& $script -Evaluate $path @budgets *>&1 | Out-String)
    if ($LASTEXITCODE -ne $expected) { throw "${name}: exit $LASTEXITCODE, expected $expected. $output" }
    if ($output -notlike "*$says*") { throw "${name}: expected '$says' in: $output" }
}

try {
    Test-Verdict 'quiet' @{} @{} 0 'Within budget.'
    Test-Verdict 'slow-start' @{ startMilliseconds = 5200 } @{} 1 'start took 5200 ms'
    Test-Verdict 'busy-visible' @{ 'visible.fps' = 11.33 } @{} 1 '11.33 fps on the quiet visible desktop'
    # The budgets are ceilings: one frame for the minimize itself is within budget, two are not.
    Test-Verdict 'one-hidden-frame' @{ 'hidden.frames' = 1 } @{} 0 'Within budget.'
    Test-Verdict 'drawing-hidden' @{ 'hidden.frames' = 2 } @{} 1 '2 frames drawn while hidden'
    Test-Verdict 'busy-hidden' @{ 'hidden.cpuPercent' = 0.3 } @{} 1 'of the machine while hidden'
    # The software-rendering runner's visible CPU: over the PC budget, within the one CI passes.
    Test-Verdict 'warp-pc' @{ 'visible.cpuPercent' = 1.17 } @{} 1 '1.17% of the machine on the quiet visible desktop'
    Test-Verdict 'warp-ci' @{ 'visible.cpuPercent' = 1.17 } @{ MaxVisibleCpuPercent = 3 } 0 'Within budget.'

    # A saved report is judged against the budgets its run used (its "budgets" block), unless one is passed.
    $ciRun = @{ 'visible.cpuPercent' = 1.17; budgets = [ordered]@{ visibleCpuPercent = 3 } }
    Test-Verdict 'report-budget' $ciRun @{} 0 'Within budget.'
    Test-Verdict 'explicit-budget-wins' $ciRun @{ MaxVisibleCpuPercent = 0.5 } 1 '1.17% of the machine on the quiet visible desktop'
    Test-Verdict 'report-budget-tighter' @{ 'hidden.frames' = 1; budgets = [ordered]@{ hiddenFrames = 0 } } @{} 1 '1 frames drawn while hidden (budget 0)'

    # A report without a measured value cannot be judged, and must not pass as if the value were within budget.
    Test-Verdict 'no-hidden-frames' @{ 'hidden.frames' = $null } @{} 1 'the report has no hidden.frames'

    # A stretch with no length would divide by zero: refused before any shell starts. It must be the range check
    # that refuses it, so a renamed parameter (also a binding error) does not pass.
    $refused = $false
    try { & $script -Shell 'not-started.exe' -MeasureSeconds 0 }
    catch [System.Management.Automation.ParameterBindingException] {
        $refused = $_.Exception.InnerException -is [System.Management.Automation.ValidationMetadataException]
    }
    if (-not $refused) { throw 'zero-second stretch: expected a parameter error.' }
}
finally {
    Remove-Item $folder -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Output 'Budget verdict checks passed.'
