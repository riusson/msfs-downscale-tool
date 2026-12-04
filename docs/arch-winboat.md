# Local checks with Podman and WinBoat

Before merging a PR, test its head commit in the Linux container and in WinBoat. For packaging or converter changes, also run the [packaged conversion checks](#windows-packaging-and-native-conversion). Record the commit SHA, toolchain versions, pass counts, and any failures or skips on the PR. These checks use synthetic data and no GitHub Actions minutes.

## Check the Arch host

Follow the [upstream WinBoat prerequisites and setup](https://github.com/TibixDev/winboat#prerequisites). Install `podman`, `podman-compose`, `freerdp` and `git` from the Arch repositories. Run these checks as the user who will start WinBoat:

```sh
test -c /dev/kvm && test -r /dev/kvm && test -w /dev/kvm && echo "KVM accessible"
nproc
free -h
df -h "$HOME"  # Substitute the intended VM storage directory if different.
podman info --format 'rootless={{.Host.Security.Rootless}}'
podman --version
podman-compose --version
xfreerdp3 /version  # Use xfreerdp if installed under that name.
xfreerdp3 /buildconfig
```

Look for accessible KVM, at least two CPU threads and 4 GiB RAM, rootless Podman 4 or newer, and FreeRDP 3.x with sound support (PulseAudio or ALSA). If the KVM check prints nothing, check firmware virtualization, the KVM kernel module and your user's access to `/dev/kvm`. Upstream's 32 GB free-space minimum covers the VM setup; a Windows development guest also needs room for updates, MSVC, the SDK and Cargo. Budget around 100 GB for the guest disk, check the host volume has room for it to grow, and compare guest free space against the Visual Studio Installer's estimate before installing.

## Linux: build a read-only checkout

From a clean checkout of the PR, record `git rev-parse HEAD`. Run without `sudo`:

```sh
image=docker.io/library/rust@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94
podman run --rm -v "$PWD:/src:ro" -w /src -e CARGO_TARGET_DIR=/tmp/target "$image" sh -ec '
  rustup component add rustfmt clippy
  rustc -Vv
  cargo -V
  cargo fmt --version
  cargo clippy --version
  cargo fetch --locked
  export CARGO_NET_OFFLINE=true
  cargo build --locked --features gui
  cargo fmt --all -- --check
  cargo clippy --locked --workspace --all-targets --features gui
  cargo test --locked --workspace --features gui
  cargo run --locked -- --help
  cargo run --locked -- --version
'
```

The image digest pins the tested Bookworm image. Components and locked dependencies download inside the disposable container; the target directory is there too. The read-only mount prevents writes to the checkout.

## Windows: build on guest-local NTFS

1. Start WinBoat, choose the **Podman** backend, allocate the guest disk and complete Windows setup. Open the Windows desktop.
2. In the guest, install Git for Windows and Microsoft's **Visual Studio Build Tools**. Select **Desktop development with C++**, including the x64/x86 MSVC build tools and a Windows SDK.
3. Use [rustup for Windows](https://rustup.rs/) with stable x64 MSVC, rustfmt and Clippy. Open PowerShell 7.4 or newer (`pwsh`) for the commands below.
4. Clone onto the guest's own disk. For the private repository, use Git Credential Manager (included with Git for Windows). In guest PowerShell:

   ```powershell
   Get-Volume -DriveLetter C | Select-Object DriveLetter, FileSystem, SizeRemaining
   git credential-manager github login --device --no-ui
   git clone https://github.com/riusson/msfs-downscale-tool.git C:\src\msfs-downscale-tool
   ```

   Enter the displayed code at <https://github.com/login/device> in your host browser and authorize the account with repository access before cloning.

   Alternatively, keep GitHub credentials out of the guest: from the host checkout run `git bundle create "$HOME/review.bundle" HEAD`. Copy it to the guest's Downloads directory, then run `git clone "$HOME\Downloads\review.bundle" C:\src\msfs-downscale-tool`. For subsequent runs, transfer a fresh bundle and run `git fetch "$HOME\Downloads\review.bundle" HEAD` from the guest checkout.

   For either clone, verify the revision and toolchain:

   ```powershell
   Set-Location C:\src\msfs-downscale-tool
   $ErrorActionPreference = 'Stop'
   $PSNativeCommandUseErrorActionPreference = $true
   $sha = Read-Host 'Commit SHA tested on Linux'
   git checkout --detach $sha
   git rev-parse HEAD
   rustc -Vv
   cargo -V
   cargo fmt --version
   cargo clippy --version
   ```

   Confirm `C:` is NTFS, the checkout is clean, the SHA matches Linux, and `rustc -Vv` reports `x86_64-pc-windows-msvc`. Keep the checkout, `target` and `$env:TEMP` on guest-local NTFS; redirected drives exercise different filesystem semantics.
5. Run the portable checks and launch the CLI through a junction using different filename case:

   ```powershell
   $env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
   $env:CARGO_NET_OFFLINE = 'false'
   cargo fetch --locked
   $env:CARGO_NET_OFFLINE = 'true'
   cargo build --locked --features gui
   cargo fmt --all -- --check
   cargo clippy --locked --workspace --all-targets --features gui
   cargo test --locked --workspace --features gui
   cargo run --locked -- --help
   cargo run --locked -- --version

   $dir = New-Item -ItemType Directory -Path (Join-Path $env:TEMP "msfs-check-$([guid]::NewGuid())")
   $package = New-Item -ItemType Directory -Path "$dir\Synthetic package"
   Copy-Item target/debug/msfs-downscale.exe "$package\Tool.EXE"
   $alias = New-Item -ItemType Junction -Path "$dir\Alias été" -Target $package.FullName
   & "$alias\tool.exe" --version
   ```

## Windows packaging and native conversion

In the same guest PowerShell session, with Python 3.9+ on `PATH`, run the checks below. Packaging fetches and verifies the pinned converter and notice files. The Rust documentation component supplies the standard-library notices.

```powershell
$env:RUSTUP_TOOLCHAIN = '1.100.1'
rustup toolchain install $env:RUSTUP_TOOLCHAIN --profile minimal --component rust-docs
rustc -Vv
./tests/package-windows.ps1
$gui = ./scripts/package-windows.ps1 -Gui
python -c "from pathlib import Path; import sys; doc = Path('target/windows-notices/THIRD-PARTY-NOTICES.txt').read_bytes(); sys.exit(0 if doc and doc in Path(sys.argv[1]).read_bytes() else 'Missing GUI notices')" $gui
$cli = ./scripts/package-windows.ps1
if (!((& $cli --help) -match 'Copyright \(c\) Microsoft Corporation')) { throw 'Missing CLI notice' }
$env:MSFS_TEST_PACKAGED_CLI = Join-Path $dir.FullName 'standalone msfs-downscale.exe'
Copy-Item -LiteralPath $cli -Destination $env:MSFS_TEST_PACKAGED_CLI
cargo test --locked --release --workspace --features gui,bundled-texconv --target x86_64-pc-windows-msvc
```

Confirm `tests/native_conversion.rs` ran tests and the standalone CLI passed with and without a converter override. Report opt-in skips separately. After testing, delete the temporary `$dir` created in step 5 and close this shell to discard the test-specific environment variables. A successful VM run does not establish GUI rendering, MSFS loading or rollback.

## Verification record

Scaffold revision: `09b75931c1872d8ed0db8ddb407a0d162cad78ca` (issue #1).

| Environment | Toolchain | Build / fmt / Clippy | Tests | CLI `--help` |
| --- | --- | --- | --- | --- |
| Arch, rootless Podman 6.2.1, Linux x86_64 | rustc and Cargo 1.100.0, rustfmt 1.11.0-stable, Clippy 0.1.100 | All exited 0 | 6 model tests and 1 CLI test passed | Exit 0: `Usage: msfs-downscale [--help \| --version]` |
| WinBoat 0.9.2, Windows 11 Enterprise LTSC Evaluation (build 26100), guest-local NTFS | rustc and Cargo 1.100.0 (`x86_64-pc-windows-msvc`), rustfmt 1.11.0-stable, Clippy 0.1.100; MSVC 14.44.35207, SDK 10.0.26100.0 | All exited 0 | 6 model tests and 1 CLI test passed | Exit 0: `Usage: msfs-downscale [--help \| --version]` |

For the Windows run, the guest had no GitHub credentials. We transferred a Git bundle over FreeRDP 3.33.1, fetched it into `C:\src\msfs-downscale-tool` and verified the SHA before building there. `--version` printed `msfs-downscale 0.1.0`. These scaffold checks do not test MSFS loading or rollback.
