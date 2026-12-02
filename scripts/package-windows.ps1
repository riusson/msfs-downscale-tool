#Requires -Version 7.0
# Build the single-file x64 Windows CLI or GUI from the repository root.
param([switch]$Gui)
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetDirectoryName($PSScriptRoot)
Push-Location -LiteralPath $repo
try {
    $assets = [IO.Directory]::CreateDirectory((Join-Path $repo 'target/directxtex-may2026'))
    function Get-PinnedAsset($name, $url, $sha256) {
        $path = Join-Path $assets.FullName $name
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
    $bin = if ($Gui) { 'msfs-downscale-gui' } else { 'msfs-downscale' }
    $features = if ($Gui) { 'gui,bundled-texconv' } else { 'bundled-texconv' }
    cargo build --locked --release --bin $bin --features $features --target x86_64-pc-windows-msvc --target-dir target | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Windows package build failed' }
    $exe = Join-Path $repo "target\x86_64-pc-windows-msvc\release\$bin.exe"
    if (![IO.File]::Exists($exe)) { throw "Missing packaged executable: $exe" }
    $exe
} finally {
    Pop-Location
}
