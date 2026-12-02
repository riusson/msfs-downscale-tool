#Requires -Version 7.0
# Opt-in native fixture. Run in a separate elevated PowerShell process.
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'SKIP: creating loopback SMB shares requires an elevated process.'
    exit 77
}
if ((Get-Service LanmanServer -ErrorAction SilentlyContinue).Status -ne 'Running') {
    Write-Host 'SKIP: the SMB server service is not running.'
    exit 77
}

$tag = 'msfs-test-' + [guid]::NewGuid().ToString('N')
$temp = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) $tag)
$shares = @()
$mapped = $null
try {
    $fixture = New-Item -ItemType Directory -Path (Join-Path $temp 'fixture')
    $package = New-Item -ItemType Directory -Path (Join-Path $fixture 'package')
    [IO.File]::WriteAllText((Join-Path $package 'manifest.json'), '{"package_version":"1"}')
    [IO.File]::WriteAllText((Join-Path $package 'layout.json'), '{"content":[{"path":"test.cfg","size":3}]}')
    [IO.File]::WriteAllText((Join-Path $package 'test.cfg'), 'abc')
    foreach ($dir in @($fixture, $package)) {
        $name = "$tag-$($dir.Name)$"
        $share = New-SmbShare -Name $name -Path $dir.FullName -ReadAccess $identity.Name -Temporary
        $shares += $share.Name
    }
    $parentShare = "\\localhost\$($shares[0])"
    $used = @(Get-PSDrive -PSProvider FileSystem | ForEach-Object Name)
    $letter = 90..68 | ForEach-Object { [string][char]$_ } |
        Where-Object { $_ -notin $used } | Select-Object -First 1
    if (-not $letter) { throw 'No free drive letter for the synthetic SMB mapping.' }
    $mapping = New-SmbMapping -LocalPath "${letter}:" -RemotePath $parentShare -Persistent $false
    $mapped = $mapping.LocalPath

    $env:MSFS_TEST_LOCAL_PACKAGE = $package.FullName
    $env:MSFS_TEST_PARENT_SHARE = $parentShare
    $env:MSFS_TEST_PACKAGE_SHARE = "\\localhost\$($shares[1])"
    $env:MSFS_TEST_MAPPED_PARENT = "$mapped\"
    $manifest = Join-Path $PSScriptRoot '..\Cargo.toml'
    cargo test --locked --manifest-path $manifest --target-dir (Join-Path $temp 'target') --test windows-roots -- --ignored --exact loopback_shares_and_mapped_drive
    if ($LASTEXITCODE -ne 0) { throw 'SMB containment/inventory test failed.' }
} finally {
    try {
        if ($mapped) { Remove-SmbMapping -LocalPath $mapped -Force }
    } finally {
        foreach ($name in $shares) { Remove-SmbShare -Name $name -Force }
        Remove-Item -LiteralPath $temp.FullName -Recurse -Force
    }
}
