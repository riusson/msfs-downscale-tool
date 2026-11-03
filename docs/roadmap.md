# Agent development roadmap

The production application is not implemented yet. Start from the contracts, then integrate small PRs. Experimental scripts are in reference/.

## Issue index

- [#1: [P0] Bootstrap the Python package and shared typed contracts](https://github.com/riusson/msfs-downscale-tool/issues/1) — no prerequisites
- [#2: [P0] Implement safe package discovery, inventory and source fingerprints](https://github.com/riusson/msfs-downscale-tool/issues/2) — depends on #1
- [#3: [P0] Extract and harden the portable KTX2 parser and mip writer](https://github.com/riusson/msfs-downscale-tool/issues/3) — depends on #1
- [#4: [P1] Add the Fenix A319/A320/A321 aircraft adapter and version policy](https://github.com/riusson/msfs-downscale-tool/issues/4) — depends on #2, #3
- [#5: [P1] Add the iniBuilds A350 aircraft adapter and version policy](https://github.com/riusson/msfs-downscale-tool/issues/5) — depends on #2, #3
- [#6: [P0] Build deterministic conservative/aggressive plans and size estimates](https://github.com/riusson/msfs-downscale-tool/issues/6) — depends on #1, #3
- [#7: [P1] Implement the converter protocol, Linux fake and Windows DirectXTex backend](https://github.com/riusson/msfs-downscale-tool/issues/7) — depends on #1, #3
- [#8: [P0] Build transactional reversible overlays without touching originals](https://github.com/riusson/msfs-downscale-tool/issues/8) — depends on #2, #3, #6, #7
- [#9: [P0] Independently verify generated overlays and source integrity](https://github.com/riusson/msfs-downscale-tool/issues/9) — depends on #8
- [#10: [P1] Deliver the cross-platform CLI over the shared application service](https://github.com/riusson/msfs-downscale-tool/issues/10) — depends on #4, #5, #6, #8, #9
- [#11: [P0] Establish Linux/Windows CI with synthetic assets only](https://github.com/riusson/msfs-downscale-tool/issues/11) — depends on #1
- [#12: [P2] Build a responsive Windows GUI for planning and local generation](https://github.com/riusson/msfs-downscale-tool/issues/12) — depends on #10
- [#13: [P2] Package a standalone Windows application and dependency notices](https://github.com/riusson/msfs-downscale-tool/issues/13) — depends on #10, #11, #7
- [#14: [P1] Define and execute Windows simulator validation and VRAM comparisons](https://github.com/riusson/msfs-downscale-tool/issues/14) — depends on #4, #5, #9, #10
- [#15: [P1] Resolve source-code licensing, developer clarification and public release readiness](https://github.com/riusson/msfs-downscale-tool/issues/15) — depends on #13, #14

## Suggested dispatch order

1. **Bootstrap #1 first.** Agree on typed models and boundaries before multiple agents invent incompatible APIs.
2. After #1, **#2 (inventory/paths), #3 (KTX2) and #11 (CI)** can proceed in parallel on separate branches.
3. After #3, start **#6 (planner) and #7 (converter)**. After #2 and #3, start **#4 (Fenix) and #5 (A350)** independently.
4. Integrate **#8 (transactional builder)** once its prerequisites land, then **#9 (independent verifier)**.
5. Deliver **#10 (CLI)** after both adapters and the processing pipeline are available.
6. **#12 (GUI), #13 (Windows packaging) and #14 (simulator validation)** can then progress in parallel within their stated dependencies. CLI-only packaging does not have to wait for the GUI.
7. Complete **#15 (release readiness)** against the exact candidate artifact and real validation evidence. Permission/licence research can start earlier; finishing technical work does not resolve those decisions.

Use issue dependencies rather than list order as the authority. A dependent agent may draft work against documented contracts, but must not mark integration complete before prerequisite changes are available.

## Suggested agent prompt

> Implement issue #N in this repository. Read AGENTS.md, README.md and docs/architecture.md first. Check the issue's prerequisites and current PRs. Work on codex/N-short-topic. Reuse the agreed shared contracts; study reference/ only as experimental behaviour. Add meaningful synthetic tests runnable on Linux. Keep real aircraft assets out of Git, logs and CI artifacts. Explain remaining Windows/native-converter/simulator validation. Open a small reviewable PR referencing Closes #N; do not merge or publish a release.

## Evidence required

- Linux portable/fake-backend tests: agent-executable, no aircraft installation required.
- Windows native converter, filesystem and application packaging: Windows CI or a documented Windows run.
- MSFS loading, visuals, version compatibility, rollback and resident VRAM: licensed local Windows simulator validation.
- No false equivalence between compressed file sizes, disk savings and measured resident GPU memory.
