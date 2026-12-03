# MSFS Downscale Tool

A **Rust desktop app for Windows and Linux** for downscaling aircraft textures in Microsoft Flight Simulator 2024. Pick an installed aircraft, choose a resolution cap, preview the changes and build a local texture pack. If you enable the pack in MSFS, disable it to return to the original textures.

## What we want to achieve

Reduce texture-memory demand and texture-loading overhead while giving users control over visual quality. One engine applies the same resolution cap across aircraft. Package metadata identifies where replacements belong; texture dimensions determine which files exceed the cap.

This is a **code-only tool**: no aircraft textures, paintkits, extracted configurations, simulator metadata or generated texture packs belong in this repository, CI artifacts or releases. Each user supplies their own installation and generates output locally. Developer approval for public distribution of a converter has **not** been established; code-only packaging is not a blanket legal clearance.

## Planned behaviour

1. Select a detected local aircraft installation or browse to its package folder.
2. Inventory package versions, static textures, formats, dimensions, mip chains and sidecars.
3. Choose a resolution cap. Preview changed files, exclusions, processing method and estimated file sizes. If the package metadata does not establish where to put replacements, show the inventory and explain why an overlay cannot be built.
4. Build a separate overlay in a folder named for the aircraft and resolution cap. The folder itself is the MSFS package; build logs are saved separately. Choose another save location if the aircraft is in a simulator-managed folder.
5. Validate its files, metadata, package layout and source integrity.
6. Explain how to enable exactly one overlay and roll back.

Resolution caps: **4K, 2K, 1K and 512**. No upscaling and no stretching rectangular textures into squares.

- **Resolution cap** is the only v1 policy. Downscale every supported static aircraft texture whose longest side exceeds the cap. Leave smaller and exact-cap textures unchanged. Cockpit lettering gets the same cap as exterior paint and may become harder to read.
- Prefer existing compressed mip levels without re-encoding.
- If an above-cap texture lacks a suitable mip, the packaged Windows GUI resizes it with its pinned DirectXTex converter. Linux can preview the resize and verify the resulting pack.
- Live instrument displays, browser UI and menu thumbnails are outside the initial static-texture scope.

Smaller files and estimated texture payload reductions are **not measured resident VRAM savings**. No guaranteed FPS improvement is claimed. Earlier experiments were single-scene observations, not controlled benchmarks for a general tool.

## Status

**Windows x64 test build:** Open [Rust CI](https://github.com/riusson/msfs-downscale-tool/actions/workflows/ci.yml). Choose **Run workflow** and the branch to build, or open a successful run from the last seven days. Download the `msfs-downscale-gui-…-windows-x64-…` artifact, extract the ZIP and open the versioned executable (for example, `msfs-downscale-gui-v0.1.0-windows-x64.exe`). No installer, terminal or separate converter is needed. See [runtime requirements, checksum and removal](docs/development.md#portable-windows-build).

Run `cargo run --locked --features gui --bin msfs-downscale-gui` on Windows or a Linux Wayland desktop. Choose the aircraft, preview which textures will change and where the pack will go, then create the inactive pack. The [desktop and CLI workflows](docs/development.md#desktop-interface) use existing mips without MSFS installed or a converter. Both automatically discover related Fenix packages. The default cap is 2K; your original aircraft files stay unchanged. The scripts in [reference/](reference/README.md) remain experimental; there is no supported release yet.

The [first milestone](docs/roadmap.md) is a 2K A350 overlay built from existing mip levels. It is complete when MSFS loads a replacement texture and disabling the overlay restores the original.

## Platform support

The shared engine, planners, adapters and synthetic tests must run on Linux and Windows without MSFS installed. Native Windows conversion, simulator loading, Addon Linker behaviour and GUI packaging need Windows validation. Linux agents must use a fake converter and must not claim that a mocked test proves Windows conversion works.

See [architecture](docs/architecture.md), [agent instructions](AGENTS.md), [development and validation](docs/development.md), and [release boundaries](docs/release-boundaries.md).

## Initial aircraft scope

Native MSFS 2024 packages normally use KTX2 for compiled textures; legacy packages used in MSFS 2024 can contain DDS (see the [SDK release notes](https://docs.flightsimulator.com/msfs2024/retail/introduction/sdk-release-notes/)). The first build target is supported 2D KTX2 textures. A file extension alone cannot tell us whether a texture is fuselage paint, a normal map or small cockpit lettering, or whether an overlay will load at the right path.

- Fenix family: selecting the A320 includes the base aircraft and its shared textures. The tool automatically includes the A319/A321 expansion if installed. An A320-only installation does not require the expansion.
- iniBuilds A350: adapters must validate actual local manifests and fingerprints; do not infer compatibility from the aircraft name alone.
- PMDG, BlueBird and other developers: validate package mapping, loading and rollback for specific versions before claiming support.
- Liveries shipped in the selected aircraft packages are in scope. Separately installed third-party liveries are deferred; they may override optimized shared textures when active.
- An unlisted version can use the resolution cap when the tool can map its packages to an overlay. Report unsupported formats and block ambiguous layouts; a successful build does not establish simulator compatibility. No DRM/decryption/licensing bypass.

## Working on the project

Choose an issue, respect its dependencies, and use a small `codex/<issue>-<topic>` branch and PR. Do not merge or publish releases unless separately authorized. Each PR should explain behaviour, meaningful tests and remaining Windows validation.

With stable Rust installed, run `cargo run --locked -- --help` from the repository root. See [development and validation](docs/development.md#rust-bootstrap-linux-and-windows) for the Linux and Windows build, test and lint commands.

## Licence

The [MIT licence](LICENSE) covers this project's independently written code and accompanying documentation. It grants no rights to aircraft assets or generated packs. Third-party components, including the bundled converter and fonts, retain their own licences. See the [release checklist and audited Windows build](docs/release-checklist.md).

Independent community project; not affiliated with Fenix Simulations, iniBuilds, Microsoft or Asobo.
