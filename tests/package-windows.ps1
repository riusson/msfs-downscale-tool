#Requires -Version 7.0
# No network, Cargo, or real converter required.
$ErrorActionPreference = 'Stop'
$sandbox = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
$repo = Join-Path $sandbox 'checkout [7]'
$scripts = [IO.Directory]::CreateDirectory((Join-Path $repo 'scripts'))
$script = Join-Path $scripts.FullName 'package-windows.ps1'
$cache = Join-Path $repo 'target/directxtex-may2026'

function Invoke-WebRequest($Uri, $OutFile) {
    if ($case -eq 'existing') { throw 'Tried to replace an existing asset' }
    if ([IO.Path]::GetDirectoryName($OutFile) -ne $cache) { throw 'Wrong download directory' }
    [IO.File]::WriteAllText($OutFile, 'incomplete')
    if ($case -eq 'interrupt') { throw 'Injected interruption' }
}
function cargo { throw 'Tried to build with an invalid asset' }

Push-Location -LiteralPath $sandbox
try {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../scripts/package-windows.ps1') -Destination $script
    foreach ($case in 'interrupt', 'retry', 'existing') {
        $expected = 'Unexpected SHA-256'
        if ($case -eq 'interrupt') { $expected = 'Injected interruption' }
        $asset = Join-Path $cache 'texconv.exe'
        if ($case -eq 'existing') { [IO.File]::WriteAllText($asset, 'already corrupt') }
        try {
            & $script
            throw 'Packaging unexpectedly succeeded'
        } catch {
            if ($_.Exception.Message -notlike "$expected*") { throw }
        }
        if ($case -eq 'existing') {
            if ([IO.File]::ReadAllText($asset) -ne 'already corrupt') { throw 'Replaced existing asset' }
        } elseif ([IO.Directory]::GetFileSystemEntries($cache).Length -ne 0) {
            throw "Left a partial or published asset after $case"
        }
    }
} finally {
    Pop-Location
    Remove-Item -LiteralPath $sandbox -Recurse -Force
}
