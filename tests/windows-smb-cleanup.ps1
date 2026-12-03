#Requires -Version 7.0
# Synthetic lifecycle checks: no SMB service, UAC, drive mapping or Cargo.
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
