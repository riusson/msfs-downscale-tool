# MSFS aircraft downscaler: delivery plan

**First milestone: a 2K resolution cap for the iniBuilds A350, with no catalog entry or converter.** The supplied A350 has suitable compressed mip levels in every above-cap static aircraft texture inspected. Use this to test the generic Rust engine from a thin CLI. The milestone passes only when MSFS 2024 loads a replacement texture and disabling the overlay restores the original. This is a private validation milestone, not a release.

## Order of work

| Step | Deliverable | How we know it works |
| --- | --- | --- |
| 1. Preview the A350 at 2K | Read the selected package's manifest, layout and texture headers. Plan changes from dimensions and mip levels without looking up the aircraft name. | Repeated previews on the same source agree. Synthetic tests cover unknown texture names, below-cap textures and ambiguous overlay paths. |
| 2. Build from existing mips | Write a separate staged overlay, preserve compressed mip data and metadata, and validate it before marking it complete. If any supported above-cap texture needs re-encoding, report it and block the build. | Tests verify the retained bytes, reject overlapping paths and source changes, and show cancellation leaves the originals and previous overlays intact. |
| 3. Verify A350 loading and rollback | On Windows, use a bundled livery and identify one changed texture used by the loaded aircraft. Check its effective source in MSFS with the overlay disabled, enabled and disabled again. | Record the aircraft and sim versions and confirm the same virtual path resolves to the base package, then the overlay, then the base package again. A valid file on disk is insufficient. |
| 4. Exercise the same engine on Fenix | Discover the A320, shared package and installed expansions. Add the Windows converter for textures that lack a suitable mip. | Base-only and expanded installations yield the correct package dependencies. A complete build accounts for every supported above-cap texture, including those requiring conversion. Verify overlay loading and rollback on Windows. |
| 5. Deliver the desktop workflow | Use the same engine on Windows and Linux: choose aircraft and cap, preview, build, cancel or verify. Offer 4K, 2K, 1K and 512 caps. | Both desktops can build and verify an inactive overlay; activation and rollback in MSFS are manual Windows checks. |
| 6. Expand aircraft coverage | Inspect a specific PMDG or BlueBird model and version before choosing the next target; add DDS source processing only if needed. | Verify cockpit readability, package loading and rollback for each supported version. |

**Fenix discovery check:** test two synthetic installations. Selecting the A320 in a base-only installation must include the A320 and common packages and produce no A319/A321 dependency. With the expansion installed, the same selection must automatically include it in the preview and build. Neither case needs a separate package checkbox.

**Livery scope:** include liveries shipped inside the selected aircraft packages. Leave separately installed repaint packages out of discovery and builds. Third-party livery support is a later milestone.

**Resolution cap: the only v1 policy.** Within the selected aircraft packages, downscale every supported static texture above the cap regardless of its purpose. Test with an unlisted aircraft: given a valid layout and a 2K cap, an unnamed 4K texture and a 4K cockpit label must both be reduced, while a 1K texture stays untouched. If package metadata leaves the overlay destination ambiguous, explain the mapping problem instead of guessing.

For the Fenix conversion step, use a pinned Windows converter that preserves channel semantics and metadata. Test failures with a fake converter on Linux and validate actual conversion on Windows.

**Before public release:** validate the packaged app on clean Windows, review licensing and converter distribution, and document exactly which aircraft versions were tested. Report file-size estimates separately from any controlled in-simulator VRAM measurements.

## GitHub milestones and issue order

See the [live milestones](https://github.com/riusson/msfs-downscale-tool/milestones) for status and each issue's dependencies for prerequisites.

| Milestone | Issue order |
| --- | --- |
| A350 Aggressive 2K | Start with [#1 Rust bootstrap](https://github.com/riusson/msfs-downscale-tool/issues/1). Inventory (#2), KTX2 (#3) and CI (#11) can follow in parallel. Inventory and KTX2 feed planning (#6), staged build (#8), verification (#9) and CLI (#10). The CLI and CI lead to [#14 A350 simulator load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/14). |
| Fenix | After #14, installed-family discovery (#4) and conversion (#7) can proceed independently. Both feed [#16 Fenix simulator validation](https://github.com/riusson/msfs-downscale-tool/issues/16). |
| Desktop | Develop and test the cross-platform GUI (#12) alongside Windows simulator validation (#16); Windows installer and clean-machine packaging checks belong to #13. |
| Aircraft coverage | After #13, evaluate a specific PMDG or BlueBird aircraft (#17) using the same resolution cap. |
| Release readiness | Run controlled visual and VRAM comparisons (#18) on the resolution-cap builds. Review the tested candidate, licensing and notices (#15); publication remains an owner decision. |

Aircraft-specific Conservative profiles ([#5](https://github.com/riusson/msfs-downscale-tool/issues/5)) are deferred beyond v1. Revisit them if visual testing identifies a specific need. Separately installed third-party liveries are tracked in [#19](https://github.com/riusson/msfs-downscale-tool/issues/19), deferred without a milestone.

## Suggested agent prompt

> Implement issue #N in this repository. Read AGENTS.md, README.md and docs/architecture.md first. Check the issue's prerequisites and current PRs. Work on codex/N-short-topic. Reuse the agreed shared contracts; study reference/ only as experimental behaviour. Add meaningful synthetic tests runnable on Linux. Keep real aircraft assets out of Git, logs and CI artifacts. Explain remaining Windows/native-converter/simulator validation. Open a small reviewable PR referencing Closes #N; do not merge or publish a release.

## Evidence required

- Linux portable/fake-backend tests: agent-executable, no aircraft installation required.
- Windows native converter, filesystem and application packaging: Windows CI or a documented Windows run.
- MSFS loading, visuals, version compatibility, rollback and resident VRAM: licensed local Windows simulator validation.
- No false equivalence between compressed file sizes, disk savings and measured resident GPU memory.
