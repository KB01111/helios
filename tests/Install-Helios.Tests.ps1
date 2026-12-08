$ErrorActionPreference = 'Stop'
$installer = Join-Path $PSScriptRoot '../scripts/Install-Helios.ps1'
$writes = [System.Collections.Generic.List[object]]::new()

function Get-AppxPackage { @{ PackageFamilyName = 'TestHelios_sample' } }
function Test-Path { $true }
function Set-ItemProperty($Path, $Name, $Value, $Type) {
    $writes.Add(@{ Path = $Path; Name = $Name; Value = $Value })
}

& $installer -HomeOnly
if ($writes.Count -ne 1 -or $writes[0].Value -ne 'TestHelios_sample!App') {
    throw '-HomeOnly should select Helios without touching startup.'
}

$writes.Clear()
& $installer -HomeOnly -StartInXboxMode
if ($writes.Count -ne 2 -or $writes[1].Name -ne 'StartupToGamingHome' -or $writes[1].Value -ne 1) {
    throw '-StartInXboxMode should enable Xbox-mode startup only when requested.'
}

$writes.Clear()
try {
    & $installer -Package 'unused.msix' -StartInXboxMode
    throw 'Install accepted a startup flag without a home change.'
} catch {
    if ($_.Exception.Message -notlike '*requires -SetAsXboxHome*') { throw }
}
if ($writes.Count -ne 0) { throw 'Invalid usage changed Windows settings.' }

foreach ($arguments in @(@{}, @{ Package = 'a.msix'; AppInstaller = 'Helios.appinstaller' })) {
    try {
        & $installer @arguments
        throw 'Install accepted neither or both of -Package and -AppInstaller.'
    } catch {
        if ($_.Exception.Message -notlike 'Give either -Package*') { throw }
    }
}
if ($writes.Count -ne 0) { throw 'Invalid usage changed Windows settings.' }

# The Desktop channel never touches Xbox mode, and a package's own manifest decides its channel.
try {
    & $installer -AppInstaller 'https://example.invalid/Helios.appinstaller' -Channel Desktop -SetAsXboxHome
    throw 'A Desktop install accepted -SetAsXboxHome.'
} catch {
    if ($_.Exception.Message -notlike 'Only the Xbox channel*') { throw }
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$folder = Join-Path ([IO.Path]::GetTempPath()) "helios-install-tests-$PID"
New-Item -ItemType Directory -Force $folder | Out-Null
try {
    $manifest = Join-Path $PSScriptRoot '../src/Helios.Launcher/Package.appxmanifest'
    & (Join-Path $PSScriptRoot '../scripts/Set-PackageChannel.ps1') -Manifest $manifest -Channel Desktop -Output "$folder/desktop.xml" | Out-Null
    foreach ($case in @(@{ Name = 'xbox'; Source = $manifest; Is = 'Xbox'; Ask = 'Desktop' },
            @{ Name = 'desktop'; Source = "$folder/desktop.xml"; Is = 'Desktop'; Ask = 'Xbox' })) {
        $msix = Join-Path $folder "$($case.Name).msix"
        $archive = [IO.Compression.ZipFile]::Open($msix, 'Create')
        try { [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, (Resolve-Path $case.Source), 'AppxManifest.xml') | Out-Null }
        finally { $archive.Dispose() }
        try {
            & $installer -Package $msix -Channel $case.Ask
            throw "The $($case.Is) package installed as $($case.Ask)."
        } catch {
            if ($_.Exception.Message -notlike "*is the $($case.Is) package, not $($case.Ask).") { throw }
        }
    }
} finally {
    Remove-Item $folder -Recurse -Force -ErrorAction SilentlyContinue
}
if ($writes.Count -ne 0) { throw 'Invalid usage changed Windows settings.' }

# Every Add-AppxPackage call must bind: its parameters have to share one of the cmdlet's parameter sets (the App
# Installer set, for one, has no -ForceApplicationShutdown).
$sets = (Get-Command Add-AppxPackage).ParameterSets
$script = [System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path $installer), [ref] $null, [ref] $null)
$calls = $script.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and $node.GetCommandName() -eq 'Add-AppxPackage'
}, $true)
if (@($calls).Count -lt 2) { throw 'Expected the -Package and -AppInstaller installs to call Add-AppxPackage.' }
foreach ($call in $calls) {
    $used = @($call.CommandElements | Where-Object { $_ -is [System.Management.Automation.Language.CommandParameterAst] } |
        ForEach-Object ParameterName)
    $fits = $sets | Where-Object { $names = $_.Parameters.Name; -not ($used | Where-Object { $names -notcontains $_ }) }
    if (-not $fits) { throw "No Add-AppxPackage parameter set takes $($used -join ', '): $($call.Extent.Text)" }
}

Write-Output 'Installer argument checks passed.'
