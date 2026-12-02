# MSFS Downscale Tool

A planned **Windows desktop app written in Rust** for downscaling aircraft textures in Microsoft Flight Simulator 2024. The interface is inspired by [FSLTL Downscaler](https://github.com/lukas-em/fsltl-downscaler): pick an installed aircraft, choose a resolution cap, preview the changes and build a local overlay. Disable the overlay to return to the original textures.

## What we want to achieve

Reduce texture-memory demand and texture-loading overhead while giving users control over visual quality. One engine processes textures across aircraft. Each versioned aircraft profile identifies the packages to read, the textures to protect and where the simulator expects to find their replacements.

This is a **code-only tool**: no aircraft textures, paintkits, extracted configurations, simulator metadata or generated texture packs belong in this repository, CI artifacts or releases. Each user supplies their own installation and generates output locally. Developer approval for public distribution of a converter has **not** been established; code-only packaging is not a blanket legal clearance.

## Planned behaviour

1. Select a detected local aircraft installation or browse to its package folder.
2. Inventory package versions, static textures, formats, dimensions, mip chains and sidecars.
3. Choose a cap and mode. Preview changed files, exclusions, processing method and estimated file sizes. If the package metadata does not establish where to put replacements, show the inventory and explain why an overlay cannot be built.
4. Choose an output directory and build a separate overlay, preserving the original installation.
5. Validate its files, metadata, package layout and source integrity.
6. Explain how to enable exactly one profile, switch profiles and roll back.

Resolution caps: **4K, 2K, 1K and 512**. No upscaling and no stretching rectangular textures into squares.

- **Conservative:** requires a matching aircraft profile to protect readable cockpit labels, controls, glass, lighting and ambiguous materials.
- **Aggressive:** downscale every supported static aircraft texture above the cap in the selected packages. No catalog entry or material classification is required, and cockpit lettering gets the same cap as exterior paint.
- Prefer existing compressed mip levels without re-encoding.
- When an aggressive texture lacks a suitable mip, use a validated Windows converter backend, preserving compression/channel semantics and metadata.
- Live instrument displays, browser UI and menu thumbnails are outside the initial static-texture scope.

Smaller files and estimated texture payload reductions are **not measured resident VRAM savings**. No guaranteed FPS improvement is claimed. Earlier experiments were single-scene observations, not controlled benchmarks for a general tool.

## Status

The Rust CLI previews, builds and verifies inactive Aggressive 2K overlays. Linux and Windows can build from existing mips without a converter. The packaged Windows executable includes `texconv` for textures that need resizing; no separate converter download or flag is needed. Select one source folder; for the Fenix A320, the CLI also discovers its sibling family packages. See the [Linux and PowerShell commands](docs/development.md#aggressive-2k-cli). The scripts in [reference/](reference/README.md) remain experimental; there is no supported release yet.

The [first milestone](docs/roadmap.md) is an Aggressive 2K A350 overlay built from existing mip levels. It is complete when MSFS loads a replacement texture and disabling the overlay restores the original.

## Windows product, Linux development

The shared engine, planners, adapters and synthetic tests must run on Linux and Windows without MSFS installed. Native Windows conversion, simulator loading, Addon Linker behaviour and GUI packaging need Windows validation. Linux agents must use a fake converter and must not claim that a mocked test proves Windows conversion works.

See [architecture](docs/architecture.md), [agent instructions](AGENTS.md), [development and validation](docs/development.md), and [release boundaries](docs/release-boundaries.md).

## Initial aircraft scope

Native MSFS 2024 packages normally use KTX2 for compiled textures; legacy packages used in MSFS 2024 can contain DDS (see the [SDK release notes](https://docs.flightsimulator.com/msfs2024/retail/introduction/sdk-release-notes/)). The first build target is supported 2D KTX2 textures. A file extension alone cannot tell us whether a texture is fuselage paint, a normal map or small cockpit lettering, or whether an overlay will load at the right path.

- Fenix family: selecting the A320 includes the base aircraft and its shared textures. The tool automatically includes the A319/A321 expansion if installed. An A320-only installation does not require the expansion.
- iniBuilds A350: adapters must validate actual local manifests and fingerprints; do not infer compatibility from the aircraft name alone.
- PMDG, BlueBird and other developers: future profiles will target individual aircraft families and tested versions. None of these aircraft are verified yet.
- Liveries shipped in the selected aircraft packages are in scope. Separately installed third-party liveries are deferred; they may override optimized shared textures when active.
- An unlisted version may use aggressive mode when the tool can map its packages to an overlay. Report unsupported formats and block ambiguous layouts; a successful build does not establish simulator compatibility. No DRM/decryption/licensing bypass.

## Working on the project

Choose an issue, respect its dependencies, and use a small `codex/<issue>-<topic>` branch and PR. Do not merge or publish releases unless separately authorized. Each PR should explain behaviour, meaningful tests and remaining Windows validation.

With stable Rust installed, run `cargo run --locked -- --help` from the repository root. See [development and validation](docs/development.md#rust-bootstrap-linux-and-windows) for the Linux and Windows build, test and lint commands.

## Licence

No project licence has been selected yet. Do not assume this repository or third-party tools are MIT-licensed. Choosing a source-code licence and reviewing third-party notices are release tasks. No licence granted here covers aircraft assets.

Independent community project; not affiliated with Fenix Simulations, iniBuilds, Microsoft or Asobo.
