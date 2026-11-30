# Development and validation

## Rust bootstrap (Linux and Windows)

Use stable Rust (2024 edition) with Cargo, rustfmt and Clippy. With rustup, select `rustup default stable` and run `rustup component add rustfmt clippy`. Linux needs a C linker (for example GCC); the Windows MSVC toolchain needs Visual Studio Build Tools with **Desktop development with C++** and the Windows SDK.

From the repository root, run the same commands in a Linux terminal or Windows PowerShell:

```sh
cargo build --locked
cargo run --locked -- --help
cargo run --locked -- --version
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets
cargo test --locked --workspace
```

The CLI runs without MSFS, a converter or package inputs. The first build needs access to the crates in `Cargo.lock` unless they are already cached. Tests use synthetic data.

To run both platforms from Arch without installing Rust on the host, see [Local checks with Podman and WinBoat](arch-winboat.md).

## Linux agents

No paid aircraft, MSFS installation, Windows converter, Wine or proprietary fixtures are required for normal development. Generate filesystem fixtures in temporary directories from format specifications; never extract a real texture to make a fixture.

Unit tests cover pure models, parsing/writing, planning, adapters against fabricated package layouts, package validation and job state. Use a fake converter for timeout/failure/cancellation paths and an injectable platform boundary for Windows discovery/process logic.

Use POSIX and simulated Windows-path cases. Actual junction, case-insensitive volume, long-path and GUI tests belong on Windows. Keep the shared engine buildable on Linux; check for Windows tools only when requesting the corresponding capability.

## Windows verification

Run a CI matrix on Linux and Windows. A dedicated Windows integration lane validates a pinned real DirectXTex converter using synthetic BC textures. It must not fetch aircraft assets or require user licences. Linux runners must skip this lane with an explicit reason, never a false pass.

A packaged Windows smoke test must launch in a clean environment without a development toolchain. Check Unicode/spaced paths, cancellation, source immutability, failed staging cleanup and clear dependency errors. The CLI exercises the same service as the desktop interface.

## Manual simulator checks

On the owner's Windows machine, use a livery shipped with the aircraft to check effective VFS paths, aircraft/engine/wing variants, standard/HD cabins, text readability, glass, lighting, normals, markings, distant mips, package loading and rollback. Third-party livery compatibility checks belong to the later livery milestone.

For memory comparisons, match simulator version, aircraft version, graphics texture setting, resolution, location, camera, weather/time, traffic, livery, cabin and aircraft state. Include the simulator's native texture quality options as controls. Warm loading, repeat measurements and report variability. Capture process/scene GPU memory rather than interpreting disk savings as VRAM savings.

Keep raw aircraft assets and detailed extracted reports private. Publish only reviewed non-asset results if appropriate. Our earlier single screenshot readings are exploratory observations and are not acceptance evidence for this tool.

## Work sequencing

Start with bootstrap/contracts and reference review. Then parsing/path safety, adapters and converter interfaces can proceed in separate PRs with synthetic tests. Planning precedes transactional building; output verification follows building. CLI integrates those components. GUI/Windows packaging follow a working CLI. Release readiness requires real Windows and manual simulator evidence plus unresolved permission/licence decisions to be addressed.

The GitHub issue backlog supplies the authoritative task dependencies and acceptance criteria. Agents should not assume experimental reference scripts are already a production implementation.
