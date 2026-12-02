# Local checks with Podman and WinBoat

Run the Linux build in the official Rust container and the Windows build in a WinBoat VM on the same Arch host. Both use the scaffold's synthetic tests. No host Rust installation is needed.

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

From a clean repository root, record `git rev-parse HEAD`. To reproduce the run below, check out `09b75931c1872d8ed0db8ddb407a0d162cad78ca` in a clean clone. Run without `sudo`:

```sh
image=docker.io/library/rust@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94
podman run --rm -v "$PWD:/src:ro" -w /src -e CARGO_TARGET_DIR=/tmp/target "$image" sh -ec '
  rustup component add rustfmt clippy
  rustc -Vv
  cargo -V
  cargo fmt --version
  cargo clippy --version
  cargo build --locked
  cargo fmt --all -- --check
  cargo clippy --locked --workspace --all-targets
  cargo test --locked --workspace
  cargo run --locked -- --help
'
```

The image digest pins the tested Bookworm image. Components and locked dependencies download inside the disposable container; the target directory is there too. The read-only mount prevents writes to the checkout.

## Windows: build on guest-local NTFS

1. Start WinBoat, choose the **Podman** backend, allocate the guest disk and complete Windows setup. Open the Windows desktop.
2. In the guest, install Git for Windows and Microsoft's **Visual Studio Build Tools**. Select **Desktop development with C++**, including the x64/x86 MSVC build tools and a Windows SDK.
3. Install [rustup for Windows](https://rustup.rs/) and PowerShell 7 in the guest. Open `pwsh`, select `rustup default stable-x86_64-pc-windows-msvc` and run `rustup component add rustfmt clippy`. To match the recorded Linux compiler exactly, select `rustup default 1.100.0-x86_64-pc-windows-msvc` before adding the components.
4. Clone onto the guest's own disk. For the private repository, use Git Credential Manager (included with Git for Windows). In guest PowerShell:

   ```powershell
   Get-Volume -DriveLetter C | Select-Object DriveLetter, FileSystem, SizeRemaining
   git credential-manager github login --device --no-ui
   git clone https://github.com/riusson/msfs-downscale-tool.git C:\src\msfs-downscale-tool
   ```

   Enter the displayed code at <https://github.com/login/device> in your host browser and authorize the account with repository access before cloning.

   Alternatively, keep GitHub credentials out of the guest: from the host checkout at the revision to test, run `git bundle create "$HOME/scaffold.bundle" HEAD`. Copy that file through a redirected folder to the guest's Downloads directory. In place of the HTTPS clone, run `git clone "$HOME\Downloads\scaffold.bundle" C:\src\msfs-downscale-tool` in guest PowerShell.

   For either clone, verify the revision and toolchain:

   ```powershell
   Set-Location C:\src\msfs-downscale-tool
   git checkout --detach 09b75931c1872d8ed0db8ddb407a0d162cad78ca
   git rev-parse HEAD
   rustc -Vv
   cargo -V
   cargo fmt --version
   cargo clippy --version
   ```

   Confirm `C:` is NTFS, the SHA matches the Linux run (substitute that SHA for later runs), and `rustc -Vv` reports `x86_64-pc-windows-msvc`. Keep the checkout and Cargo target directory on the guest disk; WinBoat's shared Linux home and redirected drives exercise different filesystem semantics.
5. In that PowerShell window, run the [scaffold build, CLI, fmt, Clippy and test commands](development.md#rust-bootstrap-linux-and-windows) one at a time. Record each exit status (`$LASTEXITCODE`), test count and the CLI usage line with the SHA and toolchain versions.

## Verification record

Scaffold revision: `09b75931c1872d8ed0db8ddb407a0d162cad78ca` (issue #1).

| Environment | Toolchain | Build / fmt / Clippy | Tests | CLI `--help` |
| --- | --- | --- | --- | --- |
| Arch, rootless Podman 6.2.1, Linux x86_64 | rustc and Cargo 1.100.0, rustfmt 1.11.0-stable, Clippy 0.1.100 | All exited 0 | 6 model tests and 1 CLI test passed | Exit 0: `Usage: msfs-downscale [--help \| --version]` |
| WinBoat 0.9.2, Windows 11 Enterprise LTSC Evaluation (build 26100), guest-local NTFS | rustc and Cargo 1.100.0 (`x86_64-pc-windows-msvc`), rustfmt 1.11.0-stable, Clippy 0.1.100; MSVC 14.44.35207, SDK 10.0.26100.0 | All exited 0 | 6 model tests and 1 CLI test passed | Exit 0: `Usage: msfs-downscale [--help \| --version]` |

For the Windows run, the guest had no GitHub credentials. We transferred a Git bundle over FreeRDP 3.33.1, fetched it into `C:\src\msfs-downscale-tool` and verified the SHA before building there. `--version` printed `msfs-downscale 0.1.0`. These scaffold checks do not test MSFS loading or rollback.
