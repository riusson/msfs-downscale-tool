# Development and validation

## Rust bootstrap (Linux and Windows)

Use stable Rust (2024 edition) with Cargo, rustfmt and Clippy. With rustup, select `rustup default stable` and run `rustup component add rustfmt clippy`. Linux needs a C linker (for example GCC); the Windows MSVC toolchain needs Visual Studio Build Tools with **Desktop development with C++** and the Windows SDK.

Windows packaging and tests require [PowerShell 7 (`pwsh`)](https://learn.microsoft.com/powershell/scripting/install/installing-powershell-on-windows) on PATH. The packaged CLI does not need PowerShell to run.

From the repository root, run the same commands in a Linux terminal or PowerShell 7 on Windows:

```sh
cargo build --locked
cargo run --locked -- --help
cargo run --locked -- --version
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets
cargo test --locked --workspace
```

These plain Cargo builds omit the bundled converter. Help, preview and mip-only builds need no converter; a Windows development build can use `build --texconv PATH` with the pinned version for resizing. The first build needs access to the crates in `Cargo.lock` unless they are already cached. Tests use synthetic data.

To run both platforms from Arch without installing Rust on the host, see [Local checks with Podman and WinBoat](arch-winboat.md).

## Aggressive 2K CLI

Set `source` below to the **package directory containing `manifest.json` and `layout.json`**. Use a new output bundle and a separate work directory on the same local filesystem, outside the source and simulator-managed folders. Keep the aircraft installation unchanged while running these commands.

For Fenix, set `source` to `fnx-aircraft-320`. The CLI looks beside that folder for the required `fnx-aircraft-a32x-common` and optional `fnx-aircraft-319-321`. Preview lists their declared versions. A present but invalid member blocks the build; if you install or remove the expansion, run preview again. All detected family members are overlay dependencies, even when their textures are already within the cap.

Linux (Bash, plain development build from the repository root):

```bash
cargo build --locked --target-dir target
cli=./target/debug/msfs-downscale
source="$HOME/Aircraft/Test package"
output="$HOME/Overlays/Test 2K"
work="$HOME/Overlay staging"
"$cli" preview --source "$source" --output "$output" --work "$work"
# Review the changes, then paste the Plan ID printed by a successful preview.
read -r -p 'Reviewed Plan ID: ' plan
"$cli" build --source "$source" --output "$output" --work "$work" --expect-plan "$plan" &&
  "$cli" verify --source "$source" --output "$output"
```

x64 Windows (PowerShell 7, from the repository root with the MSVC tools above): run the packaging script first. It downloads the pinned converter and licence if not already cached, verifies both hashes and prints the absolute path to the packaged executable. Capture that path so every command uses the same file, even if `CARGO_TARGET_DIR` points elsewhere.

```powershell
$cli = .\scripts\package-windows.ps1
& $cli --help
$source = 'D:\Aircraft\Test package'
$output = 'D:\Overlays\Test 2K'
$work = 'D:\Overlay staging'
& $cli preview --source $source --output $output --work $work
if ($LASTEXITCODE -ne 0) { throw 'Preview failed; see reason above.' }
$plan = Read-Host 'Reviewed Plan ID'
& $cli build --source $source --output $output --work $work --expect-plan $plan
if ($LASTEXITCODE -eq 0) { & $cli verify --source $source --output $output }
```

Preview and build check the work and output locations before scanning the aircraft. Put the work directory on the output volume (on Linux, use the same mount, even for bind mounts of the same filesystem). Neither directory needs to exist yet.

The packaged `target\x86_64-pc-windows-msvc\release\msfs-downscale.exe` embeds Microsoft's [DirectXTex may2026 x64 texconv](https://github.com/microsoft/DirectXTex/releases/tag/may2026) and its MIT notice (see `--help`). When resizing, the CLI extracts the pinned converter to a private per-user directory, not the selected work directory, and checks its SHA-256 before launch. Users need only the packaged executable and the x64 Microsoft Visual C++ runtime: no `--texconv` flag or runtime converter download.

Both launch modes create a fresh, protected converter workspace under Windows' LocalAppData known folder. Only if LocalAppData is on a network volume does the CLI try the user-profile known folder instead. It checks the resolved volume, directory owner, permissions and separation from the source before creating anything. An unsafe local directory stops resizing; the CLI never substitutes shared staging. An explicit `--texconv` runs the verified executable in place; only its scratch files go in the private workspace. A cleanup error names the remaining workspace and blocks publication.

Resizing uses the smallest stored mip, scales the longest side to the cap, and rounds the other side to the nearest pixel (at least one). A single-mip texture stays single-mip; a partial chain gets a complete chain below the resized top. DFD/KVD and sidecars are copied unchanged. Unsupported transfer/alpha combinations block the plan. Linux can preview resize rows and verify converted bundles, but cannot build a plan requiring texconv. Verification compares the result with the approved dimensions, mip count, source metadata and recorded KTX2 SHA-256; it does not rerun lossy compression.

Preview writes nothing. It lists changes, kept textures, exclusions, blockers, and estimated compressed mip bytes. That estimate excludes sidecars, headers, padding and package metadata. Build checks the reviewed plan ID during its own source scan, then stages and independently verifies the files before publishing a new bundle.

Verify compares the current source snapshot with the one recorded in the bundle. If they differ, review a fresh preview and build to a new output directory. With matching snapshots, verify checks the saved plan, retained mip bytes, package files and full source hashes. It does not modify either directory.

Progress and diagnostics go to stderr; reports and the `Plan ID:` line go to stdout. Press Ctrl+C to request cancellation. Exit codes: `0` success, `1` operational error (for example insufficient disk space), `2` argument error, `3` invalid paths, source, blocked or stale plan, `4` verification mismatch, `130` cancelled. A cancelled build before publication leaves no installable bundle. Never install from the work directory.

**Manual activation:** Close MSFS. Leave the base package enabled and disable competing texture overlays. Using your add-on manager, enable only the generated `msfs-downscale-…` package folder inside the output bundle (the exact folder name is in `README.txt`), then start MSFS. To roll back, close MSFS, disable that overlay and restart. The CLI never enables anything. Verification proves package integrity on disk. Evidence of simulator loading and rollback requires checking the same texture's effective virtual path in MSFS: base → overlay → base.

## Linux agents

No paid aircraft, MSFS installation, Windows converter, Wine or proprietary fixtures are required for normal development. Generate filesystem fixtures in temporary directories from format specifications; never extract a real texture to make a fixture.

The scaffold tests cover the serialized models and CLI arguments. Extend the portable suite as each feature lands: generate malformed containers and mip boundaries for the parser, colliding or escaping paths for inventory, and fabricated package layouts for the planner. Test cancellation, source mutation and failed staging with the builder. When the converter interface lands, use a deterministic fake for timeout/failure/cancellation on both platforms.

Use POSIX and simulated Windows-path cases. Actual junction, case-insensitive volume, long-path and GUI tests belong on Windows. Keep the shared engine buildable on Linux; check for Windows tools only when requesting the corresponding capability.

## GitHub Actions coverage

[Rust CI](../.github/workflows/ci.yml) runs the documented Cargo commands on fresh GitHub-hosted Ubuntu and Windows MSVC runners. The checkout includes only the Cargo manifests, Rust sources and synthetic tests. The job fetches the locked crates before running Cargo offline. Tests must generate their own inputs without network access or account credentials. Do not add private installs, `vendor/`, reference scripts or user-supplied paths to the job. The read-only checkout credential is not persisted. There is no cache or artifact upload; keep console diagnostics limited to build output and synthetic cases, never dump environments, private paths or inventories.

On Windows, CI copies the built CLI into a synthetic directory on the runner's temporary volume and launches it through a junction using a spaced Unicode path and different filename case. Linux explicitly skips this check. This demonstrates native path lookup; it does not test source/output containment. Add native containment cases with #2, including roots aliased through junctions. UNC shares, long paths and case-sensitive Windows directories are not exercised by the scaffold.

A separate Windows job runs the packaging script, then the native conversion and CLI tests with `bundled-texconv` enabled. The tests build without a converter path, verify the output and check decoded channels and alpha using synthetic BC textures. Portable fake-backend tests and Windows cross-compilation do not establish native conversion or simulator compatibility.

## Windows verification

A packaged Windows smoke test must launch in a clean environment without a development toolchain. Check Unicode/spaced paths, cancellation, source immutability, failed staging cleanup and clear dependency errors. The CLI exercises the same service as the desktop interface.

## Manual simulator checks

For the first milestone, use the [A350 Aggressive 2K load and rollback run sheet](a350-validation.md).

On the owner's Windows machine, use a livery shipped with the aircraft to check effective VFS paths, aircraft/engine/wing variants, standard/HD cabins, text readability, glass, lighting, normals, markings, distant mips, package loading and rollback. Third-party livery compatibility checks belong to the later livery milestone.

For memory comparisons, match simulator version, aircraft version, graphics texture setting, resolution, location, camera, weather/time, traffic, livery, cabin and aircraft state. Include the simulator's native texture quality options as controls. Warm loading, repeat measurements and report variability. Capture process/scene GPU memory rather than interpreting disk savings as VRAM savings.

Keep raw aircraft assets and detailed extracted reports private. Publish only reviewed non-asset results if appropriate. Our earlier single screenshot readings are exploratory observations and are not acceptance evidence for this tool.

## Work sequencing

Start with bootstrap/contracts and reference review. Then parsing/path safety, adapters and converter interfaces can proceed in separate PRs with synthetic tests. Planning precedes transactional building; output verification follows building. CLI integrates those components. GUI/Windows packaging follow a working CLI. Release readiness requires real Windows and manual simulator evidence plus unresolved permission/licence decisions to be addressed.

The GitHub issue backlog supplies the authoritative task dependencies and acceptance criteria. Agents should not assume experimental reference scripts are already a production implementation.
