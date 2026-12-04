#Requires -Version 7.0
param([switch]$NativeShares)

. (Join-Path $PSScriptRoot 'windows-smb.ps1')

function Test-FixtureCleanup($setupFailure, $cleanupFailure) {
    $directory = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))
    $calls = [Collections.Generic.List[string]]::new()
    function Invoke-FixtureShares([bool]$create) {
        if ($create) {
            $calls.Add('setup')
            if ($setupFailure) { throw $setupFailure }
        } else {
            $calls.Add('cleanup')
            if ($cleanupFailure) { throw $cleanupFailure }
        }
    }
    function Test-MappedInventory { $calls.Add('inventory') }

    try {
        $failure = $null
        try { Invoke-SmbFixture $directory } catch { $failure = $_.Exception.Message }
        $expected = if ($setupFailure) { 'setup,cleanup' } else { 'setup,inventory,cleanup' }
        if (($calls -join ',') -ne $expected) { throw "Expected $expected; got $calls" }

        $left = @(Get-ChildItem -LiteralPath $directory -Force)
        if ($cleanupFailure) {
            if ($left.Count -ne 1 -or -not (Test-Path (Join-Path $left[0] 'package/test.cfg'))) {
                throw 'Cleanup failed but the synthetic package was not preserved.'
            }
            $tag = $left[0].Name
            foreach ($detail in $left[0].FullName, "$tag-fixture$", "$tag-package$", $cleanupFailure) {
                if (-not $failure -or -not $failure.Contains($detail)) { throw "Missing recovery detail: $detail" }
            }
        } else {
            if ($left.Count -ne 0) { throw 'Cleanup succeeded but left fixture files.' }
            if ($failure -ne $setupFailure) { throw "Unexpected test result: $failure" }
        }
    } finally {
        Remove-Item -LiteralPath $directory.FullName -Recurse -Force
    }
}

Test-FixtureCleanup $null $null
Test-FixtureCleanup 'Second share creation failed' $null
Test-FixtureCleanup 'Share setup rollback failed' 'Parent share still exists'
Test-FixtureCleanup $null 'Cleanup elevation denied'
Test-FixtureCleanup $null 'Only one share was removed'

if ($NativeShares) {
    # Hosted Windows runners are already elevated. Exercise the real share helper,
    # but never map a drive or invoke Cargo from that token.
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'The native share lifecycle check requires an elevated Windows runner.'
    }
    $output = pwsh -NoProfile -File (Join-Path $PSScriptRoot 'windows-smb.ps1')
    if ($LASTEXITCODE -ne 77 -or -not ($output -match 'SKIP: run this script from a non-elevated shell')) {
        throw "Expected an elevated shell to skip before setup; got $LASTEXITCODE`: $output"
    }
    function Test-MappedInventory($tag, $package) {
        $script:nativeFixture = $package.Parent
        foreach ($kind in 'fixture', 'package') {
            $name = "$tag-$kind$"
            $share = Get-SmbShare -Name $name -IncludeHidden
            $expected = if ($kind -eq 'package') { $package } else { $package.Parent }
            if (-not $share.Temporary -or $share.Path -ne $expected.FullName) {
                throw "Incorrect temporary share: $name"
            }
            $access = @(Get-SmbShareAccess -Name $name)
            if ($access.Count -ne 1 -or $access[0].AccountName -ne $identity.Name -or
                $access[0].AccessControlType -ne 'Allow' -or $access[0].AccessRight -ne 'Read') {
                throw "Expected read-only access for the invoking user: $name"
            }
        }
    }
    Invoke-SmbFixture ([Environment]::GetFolderPath('CommonApplicationData'))
    $tag = $nativeFixture.Name
    if ((Test-Path -LiteralPath $nativeFixture.FullName) -or
        (Get-SmbShare -IncludeHidden | Where-Object { $_.Name -in "$tag-fixture$", "$tag-package$" })) {
        throw "Native cleanup left a fixture directory or share for $tag."
    }
    Write-Host 'Elevated entry skipped; both temporary read-only shares and the fixture were checked and removed.'
    exit 0
}
