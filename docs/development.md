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

Before merging a PR, follow [Local checks with Podman and WinBoat](arch-winboat.md) for GUI-enabled tests on both platforms and the additional native checks for packaging or converter changes.

## Desktop interface

On a Windows or Linux desktop, run:

```sh
cargo run --locked --features gui --bin msfs-downscale-gui
```

For a Windows GUI that can also resize textures, run `./scripts/package-windows.ps1 -Gui` in PowerShell 7 with the x64 MSVC toolchain. GUI packaging needs Rust 1.100.1 and Python 3.9+ (`python` on PATH) to generate embedded notices. The script checksums the pinned DirectXTex executable and upstream notice files, builds the GUI, and prints its path. The resulting GUI needs no Python, separate converter path or runtime download. Windows conversion requires the x64 Microsoft Visual C++ runtime.

1. Select **Choose package folder…** and choose the folder containing `manifest.json` and `layout.json`. The page shows the add-on name, its path and the packages included automatically.
2. Choose a texture size. At **2K**, the longest side is limited to 2,048 pixels. Smaller textures stay as they are; lower settings can make cockpit labels harder to read.
3. Select **Preview changes** on **Overview**. The GUI shows a new folder beside the selected aircraft, for example `inibuilds-aircraft-a350-downscaled-textures-2K`. Changing the aircraft or size updates the destination. If the parent folder is read-only or the pack already exists, use **Change save location…** to choose another parent. Review the counts, compressed payload estimate, blockers and destination. In **Textures**, expand a package to page through its reviewed paths, dimensions and decisions.
4. Select **Create texture pack**. The builder checks that the source still matches the preview, verifies the files in staging, then publishes a new, inactive pack. It never writes to the original aircraft. The separate `.msfs-downscale-staging` folder beside the destination is not installable.

The job phase and **Cancel** stay at the bottom of the window on every tab.
During staging, the bar counts completed texture writes for the current pack or replacement group. Sidecars and unchanged textures do not increment the count.
Verification follows the last write; wait for **Pack created and verified**
before using the output.

**Logs** keeps the last 512 lines in this session, including failures and cancellations across retries. Scroll back to read older entries, or return to the bottom to follow new ones. **Copy log** copies the retained text.

To check a saved pack, choose the original aircraft and size, then **Verify an existing pack…** and select its folder. No MSFS installation or converter is needed for existing mips. See [manual activation and rollback](#resolution-cap-cli) below.

**Collections:** Select **Choose Community or add-on library…**, then choose the cap and preview. Community includes its linked add-ons; a custom library also includes packages stored under category folders. Discovery stops at package roots and processes each related group once. Preview explains skips and shows file decisions and a separate destination per group. Choose a save location outside the collection and simulator-managed folders. **Create all reviewed inactive packs** does not change sources or Community links. The final report lists each group and the locations of completed packs; a failure in one overlay does not invalidate already completed packs.

Collection discovery skips retained backups, including links into them. If a folder named `originals` contains package copies, it can look like a backup whose `BACKUP-COMPLETE` marker is missing. Preview skips that folder and explains why. If it is your own add-on category, rename the category before previewing again.

**Replace installed textures (desktop only):** Close MSFS and the add-on updater. Select **Replace installed textures** beside the resolution cap. Choose a backup location outside MSFS, preview the files and space requirements, then explicitly confirm backup and replacement. Every affected package gets a full copy under `originals/<package>` in its group's backup, including files absent from its layout. In a collection, **all groups' backups** are published and verified before the first installed write. Allow space for all staged replacements together. A cancellation or failure stops further installed writes; verified backups are retained even for groups not started. Select the reported original package folder to restore that group independently. The tool will not overwrite an existing backup. Keep the backups and the per-user `msfs-downscale/replacements` directory in place.

To undo a replacement, select the same add-on folder and **Replace installed textures → Restore originals**. No preview, converter or matching cap is needed. Use the same action after a cancellation or crash. Restore verifies the backup and checks for conflicting installed files before writing. It leaves unrelated user files and the full backup in place. Restore before applying another cap or updating the aircraft.

An active backup cannot be used as a replacement target or a build destination. On Windows, replacement rejects entries with named NTFS data streams because a plain file copy would omit them. On Linux the published full backup is accessible only to its owner. If another program replaces a file during the final swap, the tool stops and reports the recovery directory that holds the displaced file. Keep that directory until the conflict is resolved.

On Linux, apply and restore keep the actual displaced files in `.msfs-downscale-retained` beside the resolved package folder. A program with the previous file open can still write there, even after the operation finishes. Each JSON index identifies the package, target, direction and recovery name. These files use space on the installation volume, separate from the verified full backup. Remove them manually only after finishing recovery, closing the simulator and updater, and checking for edits you need.

An aircraft on a read-only Linux mount can still supply an inactive texture pack. When the library links to several views of the same family, preview tries them until one can build the requested pack or replace the affected files. Confirmation uses that reviewed view. For installed replacement, each affected package and its retention directory must share a writable mount. Bind mounts of the same filesystem share one free-space budget.

If a reinstall recreated a package folder, or you uninstalled the optional Fenix expansion, choose **Review previous replacement or preparation**. For expansion removal, select the original A320 with its common package present. Check the packages and recovery locations, then confirm to archive the previous folder records. Use **Restore originals** afterward for the members still active. An inaccessible or disconnected package is not proof of uninstall.

After an interruption during preparation, select **Restore originals**. Recovery checks the complete backup, including `BACKUP-COMPLETE`, against the digest saved before publication. It can finish a pending move without overwriting the destination, or recognize a verified backup that already arrived even if the private staging child is gone. If the contents changed, a directory was substituted, or an older pending publication has no digest, recovery reports the paths and preserves the files and record. None of these preparation steps changes the installation.

If a backup cannot be verified before activation, or an older preparation cannot publish its backup because its destination is inside a private workspace such as `.msfs-downscale-retained`, choose **Review previous replacement or preparation**. Check the reason, package, staging path and backup destination, then confirm archival. This archives only the preparation record. It does not approve the backup or remove any files. Preview again with a fresh backup destination outside the workspace.

If cleanup reports an unverified staged copy, move that copy to a separate safe location, then retry **Restore originals**. For a legacy preparation that cannot identify its staged copies, move the **entire workspace** at the reported path instead. Leave the installed package, published backup and recovery record in place.

Apply checks the full backup before activation and before reporting success, and checks each backed-up original again before replacing its installed file. If verification fails before activation, leave the rejected backup in place and preview again with a fresh backup destination.

Keep the published backup at its recorded location. If staging moves after an installed write, **Restore originals** can still restore from the verified backup. A separate cleanup warning identifies the workspace; return it to its original location and use **Restore originals** again to retry cleanup. Replacement refuses to swap files with multiple hard links because exchanging one name would separate it from its aliases.

**Textures** identifies textures that need resizing or mip generation. When building the pack, the Windows GUI runs the converter in a private local workspace and records its identity. When verifying a saved pack, the GUI and CLI compare resized texture checksums with the digest in the manifest (or the hashes in a legacy bundle’s build report). A match confirms that the files agree with that record; the converter identity remains unknown. Verification does not rerun the converter or require separate build logs.

The selected output folder is the MSFS package: it contains the textures, their sidecars, `manifest.json` and `layout.json`. Both the GUI and CLI save `plan.json` and `build-report.json` in a separate directory for each build under `%LOCALAPPDATA%\msfs-downscale\logs` on Windows or `$XDG_STATE_HOME/msfs-downscale/logs` on Linux (default: `~/.local/state/msfs-downscale/logs`). You can move the pack or remove the logs without losing the ability to verify it.

The GUI uses `eframe` for the OpenGL window and `rfd` for native folder selection. On Linux, run in a Wayland session with a desktop portal and file-chooser backend. The GUI reuses the portal stack (`ashpd` and `futures-lite`) to follow desktop light/dark changes. On Windows, the window system supplies the preference. Use Tab and Shift+Tab to move focus, Enter or Space to activate, and Ctrl+plus/minus to zoom. Plain `cargo run --locked -- --help` runs the CLI without GUI dependencies.

### Desktop smoke checks

Use synthetic packages on a spaced Unicode path. Preview at 2K, build a new bundle, and verify it again. Try previewing to the same output: the window should explain that a new directory is required. With a larger source, cancel an active job and confirm that the controls become available again and no new bundle was published.

| Environment | Result |
| --- | --- |
| Arch Linux / Wayland | Passed in a headless labwc Wayland session with `DISPLAY` unset and a GTK portal picker. Keyboard-only operation covered selecting a spaced Unicode aircraft path, previewing, creating, verifying, rejecting an existing destination, changing cap to invalidate a preview, and cancelling a 512 MiB scan. Inspected light/dark switching, enlarged text, visible focus, and AT-SPI control names and statuses. Spoken output with a screen reader was not tested. |
| Windows desktop / tester report | The earlier cross-compiled standalone GUI ran on a physical PC without Rust, Cargo or Python installed. The tester selected an aircraft at a path containing spaces and Unicode, verified an existing pack, and cancelled a running job. After attempting to verify an empty folder, the GUI stayed responsive and successfully verified the valid pack in the same session. |
| Windows 11 / WinBoat | Native MSVC build passed; 70 tests passed, with the two opt-in SMB and second-volume tests ignored. The VM’s desktop smoke test stopped at window creation: `egui_glow requires opengl 2.0+`. |

### Portable Windows build

On the **Actions → Rust CI** page, select **Run workflow** and choose the branch to build. Open the successful run and download its Windows GUI artifact within seven days. The name identifies the Cargo version, Windows x64, source commit and run attempt. These are unsigned test builds, not public releases.

Extract the ZIP. It contains only `msfs-downscale-gui-v<version>-windows-x64.exe` and its matching `.exe.sha256` file. The run summary gives the SHA-256 of the **executable**. To verify version 1.0.0, for example, compare that value with `Get-FileHash .\msfs-downscale-gui-v1.0.0-windows-x64.exe -Algorithm SHA256` in PowerShell.

Double-click the executable on 64-bit Windows with an OpenGL 2.0+ graphics driver and the x64 Microsoft Visual C++ runtime. The executable includes the hash-checked Microsoft DirectXTex converter and MIT notice. No development tools, separate converter installation or runtime download are needed. To remove the app, close it and delete the executable. Generated packs and `%LOCALAPPDATA%\msfs-downscale\logs` remain; disable a pack in your add-on manager before deleting it.

Select **Third-party notices** in the packaged GUI. Search for a component (for example `DirectXTex`) or credit (`Source Foundry`), then expand the matching entry. **Back to texture pack** returns to the current workflow. The notices are part of the EXE; the link opens no website or external file.

The Windows packaging job pins the Rust compiler, Actions revisions, Cargo lockfile, converter and notice. The hosted `windows-2022` runner, MSVC linker and Windows SDK can change. Identify a tested binary by its run and checksum; rebuilding a commit does not guarantee identical bytes.

## Resolution cap CLI

The default cap is 2048 px. To choose another, pass the same `--cap` to `preview`, `build` and `verify`: `512`, `1024`, `2048` or `4096`.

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

Preview and build check the work and output locations before scanning the aircraft. Put the work directory on the output volume (on Linux, use the same mount, even for bind mounts of the same filesystem). Neither directory needs to exist yet. On Windows, each build creates its staging and log-record directories with a protected access control list. Only the current user, SYSTEM and Administrators receive access, including to files created inside. A shared work folder's permissions do not pass through to staged textures or metadata.

The packaged `target\x86_64-pc-windows-msvc\release\msfs-downscale.exe` embeds Microsoft's [DirectXTex may2026 x64 texconv](https://github.com/microsoft/DirectXTex/releases/tag/may2026) and its MIT notice (see `--help`). When resizing, the CLI extracts the pinned converter to a private per-user directory, not the selected work directory, and checks its SHA-256 before launch. Users need only the packaged executable and the x64 Microsoft Visual C++ runtime: no `--texconv` flag or runtime converter download.

Both launch modes create a fresh, protected converter workspace under Windows' LocalAppData known folder. Only if LocalAppData is on a network volume does the CLI try the user-profile known folder instead. It checks the resolved volume, directory owner, permissions and separation from the source before creating anything. An unsafe local directory stops resizing. With `--texconv`, the CLI copies only the verified executable from its locked input handle into the empty workspace. Both modes check space for the executable and scratch files, then recheck the SHA-256 of the private executable and keep it locked while it runs. A cleanup error names the remaining workspace and blocks publication.

If no stored mip fits, resizing uses the smallest stored mip, scales the longest side to the cap, and rounds the other side to the nearest pixel (at least one). Partial chains get a complete chain below the resized top. Single-level sources stay single-level unless the sidecar requires mipmaps. If the last stored mip fits and the sidecar requires mipmaps, copy its compressed blocks unchanged and generate the smaller levels through 1×1. Both output modes preserve KTX2 DFD/KVD or the DDS header dialect and leave declared sidecars unchanged. Unsupported transfer/alpha combinations block conversion. Linux can preview conversion and verify converted bundles, but cannot build a plan requiring texconv. Verification checks the approved dimensions, mip count, source metadata, any copied top and the recorded output SHA-256.

Preview writes nothing. It lists changes, kept textures, exclusions, blockers, and estimated compressed mip bytes. That estimate excludes sidecars, headers, padding and package metadata. Build checks the reviewed plan ID during its own source scan, then stages and independently verifies the files before publishing a new bundle.

If files listed in `layout.json` are missing locally, preview lists missing textures in **Textures** and other missing files under **Reviewed file operations and exclusions** on Overview. You can still build from the available textures. A texture whose declared sidecar is missing stays in the base package. If you install the missing content later, preview again before building.

Verify checks the current plan against the plan ID in the manifest, then checks retained mip bytes, package files and full source hashes. The overlay manifest must declare `"content_type": "MISC"`. If the sources have changed, review a fresh preview and build to a new output directory. To verify an older nested bundle, select its outer folder. Verification does not modify either directory.

Progress and diagnostics go to stderr; reports and the `Plan ID:` line go to stdout. Press Ctrl+C to request cancellation. Exit codes: `0` success, `1` operational error (for example insufficient disk space), `2` argument error, `3` invalid paths, source, blocked or stale plan, `4` verification mismatch, `130` cancelled. A cancelled build before publication leaves no installable bundle. Never install from the work directory.

**Manual activation:** Close MSFS. Leave the base package enabled and disable competing texture overlays. In your add-on manager, enable the output folder containing `manifest.json`, then start MSFS. For an older nested bundle, enable its inner package folder. To roll back, close MSFS, disable that overlay and restart. The CLI never enables anything. Verification proves package integrity on disk. Evidence of simulator loading and rollback requires checking the same texture's effective virtual path in MSFS: base → overlay → base.

## Linux agents

No paid aircraft, MSFS installation, Windows converter, Wine or proprietary fixtures are required for normal development. Generate filesystem fixtures in temporary directories from format specifications; never extract a real texture to make a fixture.

The scaffold tests cover the serialized models and CLI arguments. Extend the portable suite as each feature lands: generate malformed containers and mip boundaries for the parser, colliding or escaping paths for inventory, and fabricated package layouts for the planner. Test cancellation, source mutation and failed staging with the builder. When the converter interface lands, use a deterministic fake for timeout/failure/cancellation on both platforms.

Use POSIX and simulated Windows-path cases. Actual junction, case-insensitive volume, long-path and GUI tests belong on Windows. Keep the shared engine buildable on Linux; check for Windows tools only when requesting the corresponding capability.

## GitHub Actions coverage

Hosted checks run only on manual dispatch. Pushing a commit, opening a PR or merging to `master` does not start a build.

[Rust CI](../.github/workflows/ci.yml) runs the documented Cargo commands on fresh GitHub-hosted Ubuntu and Windows MSVC runners. The portable checkout includes only the Cargo manifests, Rust sources and synthetic tests. The job fetches the locked crates before running Cargo offline. Tests must generate their own inputs without network access or account credentials. Do not add private installs, `vendor/` or user-supplied paths to the job. The read-only checkout credential is not persisted. Only the packaging job uploads the two files listed above; never include private paths or inventories in diagnostics.

On Windows, CI copies the built CLI into a synthetic directory on the runner's temporary volume and launches it through a junction using a spaced Unicode path and different filename case. Linux explicitly skips this check. This demonstrates native path lookup; it does not test source/output containment. Add native containment cases with #2, including roots aliased through junctions. UNC shares, long paths and case-sensitive Windows directories are not exercised by the scaffold.

A separate Windows job builds the packaged CLI and GUI with the pinned converter, checks decoded channels and alpha using synthetic textures, and runs preview, build and verification through the GUI worker. Portable fake-backend tests do not establish native conversion or simulator compatibility.

## Windows verification

A packaged Windows smoke test must launch in a clean environment without a development toolchain. Check Unicode/spaced paths, cancellation, source immutability, failed staging cleanup and clear dependency errors. The CLI exercises the same service as the desktop interface.

## Manual simulator checks

For the first milestone, use the [A350 Aggressive 2K load and rollback run sheet](a350-validation.md).

**A350 2K load and rollback ([#14](https://github.com/riusson/msfs-downscale-tool/issues/14)): user-confirmed pass.** On Windows with MSFS 2024 **1.9.24.0** and the iniBuilds A350 **1.2.8**, the tester observed the same texture resolve to the original A350 package, then to the enabled 2K overlay, then back to the original after disabling the overlay. The exact `.ktx2` virtual path was not recorded.

On the owner's Windows machine, use a livery shipped with the aircraft to check effective VFS paths, aircraft/engine/wing variants, standard/HD cabins, text readability, glass, lighting, normals, markings, distant mips, package loading and rollback. Third-party livery compatibility checks belong to the later livery milestone.

For memory comparisons, match simulator version, aircraft version, graphics texture setting, resolution, location, camera, weather/time, traffic, livery, cabin and aircraft state. Include the simulator's native texture quality options as controls. Warm loading, repeat measurements and report variability. Capture process/scene GPU memory rather than interpreting disk savings as VRAM savings.

Keep raw aircraft assets and detailed extracted reports private. Publish only reviewed non-asset results if appropriate. Our earlier single screenshot readings are exploratory observations and are not acceptance evidence for this tool.

## Work sequencing

Start with bootstrap/contracts. Then parsing/path safety, adapters and converter interfaces can proceed in separate PRs with synthetic tests. Planning precedes transactional building; output verification follows building. CLI integrates those components. GUI/Windows packaging follow a working CLI. Release readiness requires real Windows and manual simulator evidence plus unresolved permission/licence decisions to be addressed.

The GitHub issue backlog supplies the authoritative task dependencies and acceptance criteria.
