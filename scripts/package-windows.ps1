#Requires -Version 7.0
# Build the single-file x64 Windows CLI or GUI from the repository root.
param([switch]$Gui)
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetDirectoryName($PSScriptRoot)
Push-Location -LiteralPath $repo
try {
    $assets = [IO.Directory]::CreateDirectory((Join-Path $repo 'target/directxtex-may2026'))
    function Get-PinnedAsset($name, $url, $sha256, $directory = $assets.FullName) {
        $path = Join-Path $directory $name
        if (!(Test-Path -LiteralPath $path)) {
            $partial = "$path.$([Guid]::NewGuid()).partial"
            try {
                Invoke-WebRequest -Uri $url -OutFile $partial
                if ((Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash -ne $sha256) {
                    throw "Unexpected SHA-256 downloading $name."
                }
                try {
                    [IO.File]::Move($partial, $path)
                } catch [IO.IOException] {
                    # A concurrent packager may have published first; verify its file below.
                    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw }
                }
            } finally {
                [IO.File]::Delete($partial)
            }
        }
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $sha256) {
            throw "Unexpected SHA-256 for $path. Remove the file and retry."
        }
    }
    Get-PinnedAsset 'texconv.exe' 'https://github.com/microsoft/DirectXTex/releases/download/may2026/texconv.exe' 'dcfdec10244e02cf5037fba089c55fb7e1326b1c8181742d77d15fa5cb5eef06'
    Get-PinnedAsset 'LICENSE' 'https://raw.githubusercontent.com/microsoft/DirectXTex/may2026/LICENSE' 'c2cfccb812fe482101a8f04597dfc5a9991a6b2748266c47ac91b6a5aae15383'
    # Only use release redistributables from Visual Studio, never the system DLL directory.
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Visual Studio with x64 C++ build tools is required for packaging' }
    $redistVersion = [IO.File]::ReadAllText("$vs\VC\Auxiliary\Build\Microsoft.VCRedistVersion.default.txt").Trim()
    $runtime = [IO.Directory]::CreateDirectory((Join-Path $repo 'target/windows-runtime'))
    foreach ($group in 'CRT', 'OpenMP') {
        $dirs = @(Get-ChildItem -LiteralPath "$vs\VC\Redist\MSVC\$redistVersion\x64" -Directory -Filter "Microsoft.VC*.$group")
        if ($dirs.Count -ne 1) { throw "Expected one x64 $group redistributable directory" }
        $names = if ($group -eq 'CRT') { 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll' } else { 'vcomp140.dll' }
        foreach ($name in $names) {
            $dest = Join-Path $runtime.FullName $name
            [IO.File]::Copy((Join-Path $dirs[0].FullName $name), $dest, $true)
            $signature = Get-AuthenticodeSignature -LiteralPath $dest
            if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
                throw "Expected Microsoft-signed $name from the Visual Studio redistributable"
            }
            Write-Host "$name ($redistVersion) SHA-256: $((Get-FileHash -LiteralPath $dest).Hash)"
        }
    }
    if ($Gui) {
        # These workspace-level notices were omitted from the published crates.
        $notices = [IO.Directory]::CreateDirectory((Join-Path $repo 'target/windows-notices')).FullName
        $raw = 'https://raw.githubusercontent.com'
        Get-PinnedAsset 'egui-mit' "$raw/emilk/egui/44cdd653e2317d300fb8a6c9c36b03f23991e803/LICENSE-MIT" '95ca92f5f8ea5231f1580b3a2a799e8260af3114b900e1def5355a7f44bcf60c' $notices
        Get-PinnedAsset 'accesskit-mit' "$raw/AccessKit/accesskit/0b6901a8c8e6fb1cb5a2dc7c19dc7bee1cc5ad09/LICENSE-MIT" '23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3' $notices
        Get-PinnedAsset 'chromium' "$raw/AccessKit/accesskit/0b6901a8c8e6fb1cb5a2dc7c19dc7bee1cc5ad09/LICENSE.chromium" '845022e0c1db1abb41a6ba4cd3c4b674ec290f3359d9d3c78ae558d4c0ed9308' $notices
        Get-PinnedAsset 'profiling-mit' "$raw/aclysma/profiling/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-MIT" 'c8167fdeeed46d3f244d3f85c5bf998ce889343691c32be2c61a8bc4b5c08333' $notices
        Get-PinnedAsset 'lyon-mit' "$raw/nical/lyon/b5a567694bda0e33648f2763467d330de122711e/LICENSE-MIT" '80f275e90d799911ed3830a7f242a2ef5a4ade2092fe0aa07bfb2d2cf2f2b95e' $notices
        python scripts/windows-notices.py
        if ($LASTEXITCODE -ne 0) { throw 'Windows GUI notice generation failed' }
    }
    $bin = if ($Gui) { 'msfs-downscale-gui' } else { 'msfs-downscale' }
    $features = if ($Gui) { 'gui,bundled-texconv' } else { 'bundled-texconv' }
    cargo build --config "target.x86_64-pc-windows-msvc.rustflags=['-Ctarget-feature=+crt-static']" --locked --release --bin $bin --features $features --target x86_64-pc-windows-msvc --target-dir target | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Windows package build failed' }
    $exe = Join-Path $repo "target\x86_64-pc-windows-msvc\release\$bin.exe"
    if (![IO.File]::Exists($exe)) { throw "Missing packaged executable: $exe" }
    $toolset = [IO.File]::ReadAllText("$vs\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt").Trim()
    $imports = & "$vs\VC\Tools\MSVC\$toolset\bin\Hostx64\x64\dumpbin.exe" /nologo /dependents $exe
    if ($LASTEXITCODE -ne 0 -or $imports -match '^\s*(vcruntime|msvcp|vcomp)\d+.*\.dll\s*$') {
        throw 'Packaged executable must start without the Visual C++ Redistributable'
    }
    $exe
} finally {
    Pop-Location
}
