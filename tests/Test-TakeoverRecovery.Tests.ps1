$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../scripts/Test-TakeoverRecovery.ps1'
$folder = Join-Path ([IO.Path]::GetTempPath()) "helios-takeover-tests-$PID"
New-Item -ItemType Directory -Force $folder | Out-Null

# Judges a saved report: PASS only when scenarios ran and all passed; BLOCKED (exit 3) is never a pass.
function Test-Verdict([string] $name, [object] $report, [int] $expected, [string] $says) {
    $path = Join-Path $folder "$name.json"
    $report | ConvertTo-Json -Depth 5 | Set-Content $path -Encoding utf8
    $output = (& $script -Evaluate $path *>&1 | Out-String)
    if ($LASTEXITCODE -ne $expected) { throw "${name}: exit $LASTEXITCODE, expected $expected. $output" }
    if ($output -notlike "*$says*") { throw "${name}: expected '$says' in: $output" }
}

function Scenario([string] $name, [string] $result) { [ordered]@{ name = $name; result = $result; ms = 120 } }

try {
    Test-Verdict 'all-pass' ([ordered]@{ blocked = $false; scenarios = @((Scenario 'release' 'PASS'), (Scenario 'both-dead' 'PASS')) }) 0 'PASS'
    Test-Verdict 'one-fail' ([ordered]@{ blocked = $false; scenarios = @((Scenario 'release' 'PASS'), (Scenario 'both-dead' 'FAIL')) }) 1 'FAIL'
    Test-Verdict 'blocked' ([ordered]@{ blocked = $true; scenarios = @() }) 3 'BLOCKED'
    # A run that measured nothing is not a pass.
    Test-Verdict 'nothing-ran' ([ordered]@{ blocked = $false; scenarios = @() }) 1 'NOT RUN'

    # Without -Disposable the script refuses before it touches the taskbar.
    $output = (& $script -Guard $script *>&1 | Out-String)
    if ($LASTEXITCODE -ne 2) { throw "no -Disposable: exit $LASTEXITCODE, expected 2. $output" }
    if ($output -notlike '*Refusing*') { throw "no -Disposable: expected a refusal in: $output" }

    # Run only the cleanup helper with a simulated process exit. Never touch Explorer or a real guard.
    & {
        $ast = [System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path $script).Path, [ref]$null, [ref]$null)
        $helper = $ast.Find({ param($node)
            $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Clear-TestTakeover'
        }, $true)
        if ($null -eq $helper) { throw 'Clear-TestTakeover is missing.' }
        . ([scriptblock]::Create($helper.Extent.Text))
        # A missing Path under strict mode simulates a failed process inspection.
        Set-StrictMode -Version 2.0
        $Guard = 'test-guard.exe'
        $calls = [Collections.Generic.List[string]]::new()
        function Get-Process {
            [pscustomobject]@{ Id = 1; Path = $Guard }
            [pscustomobject]@{ Id = 2; Path = 'another-guard.exe' }
            [pscustomobject]@{ Id = 4 }
            [pscustomobject]@{ Id = 3; Path = $Guard }
        }
        function Stop-Process($InputObject) {
            $calls.Add("stop $($InputObject.Id)")
            if ($InputObject.Id -eq 1) { throw 'simulated guard exit' }
        }
        function Test-RecordGone { $false }
        function Invoke-Recover([string[]]$extra) {
            $calls.Add($extra[0])
            throw 'simulated journal failure'
        }
        try {
            Clear-TestTakeover
            throw 'The guard stop error was lost.'
        } catch {
            if ($_.Exception.Message -notlike '*simulated guard exit*inspect or stop guard 4*simulated journal failure*') { throw }
        }
        if (($calls -join ',') -ne 'stop 1,stop 3,--no-marker') { throw "Unexpected cleanup sequence: $calls" }
    }
}
finally {
    Remove-Item $folder -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Output 'Takeover recovery verdict checks passed.'
