---
description: Fix resize disk accounting and handle converter cleanup before publishing
mode: subagent
---

Work from the current `codex/7-pinned-converter` working tree. Own `src/build/mod.rs`, `src/build/tests.rs`, and planner or format changes needed for the estimate. Leave `src/converter*`, Windows ACLs and packaging to their owners.

1. Charge scratch for the one validated source mip exported to DDS, all output DDS levels, headers and slack. Use the largest simultaneous per-texture requirement, plus the bundled executable once; charge no executable bytes for an override. Keep the full-chain source byte count for preview and preserve existing plan IDs and bundle verification. Reuse validated KTX2 level lengths or existing format math; do not make a new scan of pixel data for the estimate.
2. Check output and scratch separately on different volumes and sum them on a shared volume. Identify the affected location, bytes required and bytes available in a failure. Add boundary tests with a partial mip chain where charging the entire chain would incorrectly fail, and where the executable alone fits but the DDS files do not. Exercise both volume arrangements without requiring two physical disks in CI.
3. Consume `Converter::close(self) -> io::Result<()>` from the `windows-converter` agent immediately after the final use and before publication. Save the converter ID for the report. Arrange scope so ordinary failures and cancellation after preparation also get explicit cleanup. If both build and cleanup fail, retain the original error and its classification and surface the leftover path. Test that cleanup failure never produces a completed bundle.

Run the portable checks. Leave the final integrated packaged Windows run to the parent; do not commit, push or release.
