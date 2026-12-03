#Requires -Version 7.0
# Opt-in native fixture. Run in a separate, non-elevated PowerShell process.
$ErrorActionPreference = 'Stop'
function Invoke-FixtureShares([bool]$create) {
    # Pass a fixed command in memory; the elevated process never opens a script from the checkout.
    $shareCommand = {
        param($create, $tag, $sid)
        $ErrorActionPreference = 'Stop'
        $env:PSModulePath = "$PSHOME\Modules"
        Import-Module "$PSHOME\Modules\SmbShare\SmbShare.psd1"
        $root = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) $tag
        $package = Join-Path $root 'package'
        $parentName = "$tag-fixture$"
        $packageName = "$tag-package$"
        if ($create) {
            $reader = ([Security.Principal.SecurityIdentifier]$sid).Translate([Security.Principal.NTAccount]).Value
            foreach ($path in $root, $package) {
                if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
                    throw "Refusing to share a reparse point: $path"
                }
            }
            $parent = New-SmbShare -Name $parentName -Path $root -ReadAccess $reader -Temporary
            try {
                New-SmbShare -Name $packageName -Path $package -ReadAccess $reader -Temporary | Out-Null
            } catch {
                $parent | Remove-SmbShare -Force
                throw
            }
        } else {
            function Remove-FixtureShare($name, $path) {
                $share = @(Get-SmbShare -IncludeHidden | Where-Object Name -eq $name)
                if ($share.Count -eq 0) { return }
                if ($share.Count -ne 1 -or -not $share[0].Temporary -or $share[0].Path -ne $path) {
                    throw "Refusing to remove unrelated share: $name"
                }
                $share | Remove-SmbShare -Force
            }
            try { Remove-FixtureShare $packageName $package }
            finally { Remove-FixtureShare $parentName $root }
            if (Get-SmbShare -IncludeHidden | Where-Object { $_.Name -in $packageName, $parentName }) {
                throw "SMB fixture shares still exist for $tag."
            }
        }
        exit 42 # Distinguish confirmed completion from PowerShell exiting early with its default 0.
    }
    # Only a Boolean, a generated GUID tag and the current Windows SID become command literals.
    $command = "& { $shareCommand } `$$create '$tag' '$($identity.User.Value)'"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    $system = [Environment]::SystemDirectory
    $process = Start-Process -Verb RunAs -Wait -PassThru -WorkingDirectory $system `
        -FilePath (Join-Path $system 'WindowsPowerShell\v1.0\powershell.exe') `
        -ArgumentList '-NoLogo', '-NoProfile', '-NonInteractive', '-EncodedCommand', $encoded
    if ($process.ExitCode -ne 42) { throw "SMB share operation failed for $tag (exit $($process.ExitCode))." }
}

function Test-MappedInventory($tag, $package) {
    $parentShare = "\\localhost\$tag-fixture$"
    $used = @(Get-PSDrive -PSProvider FileSystem | ForEach-Object Name)
    $letter = 90..68 | ForEach-Object { [string][char]$_ } |
        Where-Object { $_ -notin $used } | Select-Object -First 1
    if (-not $letter) { throw 'No free drive letter for the synthetic SMB mapping.' }
    $mapping = New-SmbMapping -LocalPath "${letter}:" -RemotePath $parentShare -Persistent $false
    try {
        $env:MSFS_TEST_LOCAL_PACKAGE = $package.FullName
        $env:MSFS_TEST_PARENT_SHARE = $parentShare
        $env:MSFS_TEST_PACKAGE_SHARE = "\\localhost\$tag-package$"
        $env:MSFS_TEST_MAPPED_PARENT = "$($mapping.LocalPath)\"
        $manifest = Join-Path $PSScriptRoot '..\Cargo.toml'
        cargo test --locked --manifest-path $manifest --test windows-roots -- --ignored --exact loopback_shares_and_mapped_drive
        if ($LASTEXITCODE -ne 0) { throw 'SMB containment/inventory test failed.' }
    } finally {
        Remove-SmbMapping -LocalPath $mapping.LocalPath -Force
    }
}

function Invoke-SmbFixture($directory) {
    $tag = 'msfs-test-' + [guid]::NewGuid().ToString('N')
    $fixture = New-Item -ItemType Directory -Path (Join-Path $directory $tag)
    $setupAttempted = $false
    try {
        $package = New-Item -ItemType Directory -Path (Join-Path $fixture 'package')
        [IO.File]::WriteAllText((Join-Path $package 'manifest.json'), '{"package_version":"1"}')
        [IO.File]::WriteAllText((Join-Path $package 'layout.json'), '{"content":[{"path":"test.cfg","size":3}]}')
        [IO.File]::WriteAllText((Join-Path $package 'test.cfg'), 'abc')
        Write-Host "Fixture: $($fixture.FullName); shares: $tag-fixture$, $tag-package$"
        $setupAttempted = $true
        Invoke-FixtureShares $true
        Test-MappedInventory $tag $package
    } finally {
        if ($setupAttempted) {
            try { Invoke-FixtureShares $false }
            catch {
                throw "Fixture preserved at $($fixture.FullName). Check temporary shares $tag-fixture$ and $tag-package$ before deleting it. Cleanup failed: $_"
            }
        }
        Remove-Item -LiteralPath $fixture.FullName -Recurse -Force
    }
}

if ($MyInvocation.InvocationName -eq '.') { return }
if (-not $IsWindows) {
    Write-Host 'SKIP: the loopback SMB test requires Windows.'
    exit 77
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'SKIP: run this script from a non-elevated shell so Cargo and the test run as a normal user.'
    exit 77
}
if ((Get-Service LanmanServer -ErrorAction SilentlyContinue).Status -ne 'Running') {
    Write-Host 'SKIP: the SMB server service is not running.'
    exit 77
}
Invoke-SmbFixture ([Environment]::GetFolderPath('CommonApplicationData'))
