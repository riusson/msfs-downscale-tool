# MSFS Downscale Tool

A planned Python application for **Windows** that builds reversible MSFS 2024 aircraft texture overlays from the user's own local installation. Development agents may work entirely on **Linux**.

## What we want to achieve

Reduce texture-memory demand and texture-loading overhead while giving users control over visual quality. Start with the Fenix A319/A320/A321 V3 and iniBuilds A350. Use a common processing engine with separate, versioned aircraft adapters.

This is a **code-only tool**: no aircraft textures, paintkits, extracted configurations, simulator metadata or generated texture packs belong in this repository, CI artifacts or releases. Each user supplies their own installation and generates output locally. Developer approval for public distribution of a converter has **not** been established; code-only packaging is not a blanket legal clearance.

## Planned behaviour

1. Select an aircraft installation and an output directory.
2. Inventory package versions, static textures, formats, dimensions, mip chains and sidecars.
3. Preview a deterministic plan: changed files, exclusions, processing method and estimated file sizes.
4. Build a separate overlay, preserving the original installation.
5. Validate its files, metadata, package layout and source integrity.
6. Explain how to enable exactly one profile, switch profiles and roll back.

Resolution caps: **4K, 2K, 1K and 512**. No upscaling and no stretching rectangular textures into squares.

- **Conservative:** aircraft-specific protections for readable cockpit labels, controls, glass, lighting and ambiguous materials.
- **Aggressive:** process every supported static aircraft texture above the cap, including previously protected families. Explicitly disclose visual risks.
- Prefer existing compressed mip levels without re-encoding.
- When an aggressive texture lacks a suitable mip, use a validated Windows converter backend, preserving compression/channel semantics and metadata.
- Live instrument displays, browser UI and menu thumbnails are outside the initial static-texture scope.

Smaller files and estimated texture payload reductions are **not measured resident VRAM savings**. No guaranteed FPS improvement is claimed. Earlier experiments were single-scene observations, not controlled benchmarks for a general tool.

## Status

Project brief, agent guidance, reference implementations and an issue backlog are provided. **There is no production CLI, GUI or supported release yet.** The scripts in [reference/](reference/README.md) are experimental implementations to study and refactor, not a finished application.

## Windows product, Linux development

The shared engine, planners, adapters and synthetic tests must run on Linux and Windows without MSFS installed. Native Windows conversion, simulator loading, Addon Linker behaviour and GUI packaging need Windows validation. Linux agents must use a fake converter and must not claim that a mocked test proves Windows conversion works.

See [architecture](docs/architecture.md), [agent instructions](AGENTS.md), [development and validation](docs/development.md), and [release boundaries](docs/release-boundaries.md).

## Initial aircraft scope

- Fenix family: prototype source version **3.0.0.7454**, native MSFS 2024, three base packages.
- iniBuilds A350: adapters must validate actual local manifests and fingerprints; do not infer compatibility from the aircraft name alone.
- Third-party liveries may override optimized shared textures; do not alter them silently.
- Missing expansion packages must be handled explicitly. Do not repeat the prototype's unnecessary blanket family-dependency assumption without testing.
- Unknown versions, formats or layouts fail closed, with an explanation. No DRM/decryption/licensing bypass.

## Working on the project

Choose an issue, respect its dependencies, and use a small `codex/<issue>-<topic>` branch and PR. Do not merge or publish releases unless separately authorized. Each PR should explain behaviour, meaningful tests and remaining Windows validation.

Python 3.11+ is the initial baseline. Packaging, CLI commands and developer setup are defined by the bootstrap issue; README commands must be updated when executable functionality exists.

## Licence

No project licence has been selected yet. Do not assume this repository or third-party tools are MIT-licensed. Choosing a source-code licence and reviewing third-party notices are release tasks. No licence granted here covers aircraft assets.

Independent community project; not affiliated with Fenix Simulations, iniBuilds, Microsoft or Asobo.
