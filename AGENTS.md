# Agent instructions

## Product and environment

Build a Python 3.11+ Windows application for locally generating reversible MSFS 2024 texture overlays. Initial adapters: Fenix A32X V3 and iniBuilds A350. Agents often run on Linux without MSFS or Windows executables.

Read README.md and docs/architecture.md before implementation. The GitHub issues define scope, prerequisites and acceptance criteria. Pick one issue per branch/PR; use codex/<issue>-<topic>. Do not merge other agents' work or publish releases without authorization.

## Boundaries

- Commit only independently written code, documentation, rules and synthetic fixtures.
- Never commit aircraft textures, paintkit files, models, copied aircraft configurations, extracted inventories, sidecars, generated overlays or private developer emails.
- Never alter a real source installation in tests. Use temporary synthetic packages.
- Source roots are read-only. Output/staging/work roots must be disjoint from source roots, including resolved junction/symlink paths and case-insensitive Windows comparisons.
- No DRM bypass, decryption, license circumvention, automatic uploads, silent installs or enabling Community links.
- Do not claim developer approval, guaranteed legal clearance, measured VRAM savings or universal aircraft/update compatibility.

## Implementation expectations

Keep binary parsing, planning, adapters and manifests platform-independent. Isolate OS integration, converter subprocesses, process detection and GUI actions behind explicit interfaces. No converter process at import time. Avoid global hard-coded user paths.

Use pathlib for filesystem paths and PurePosixPath for virtual package paths. Treat Windows paths, UNC roots, case collisions, junctions and long/unicode names as explicit design cases. Linux path semantics alone cannot prove Windows containment.

Use argument arrays, never shell-built commands, for subprocesses. Converter implementations need timeouts, cancellation, logs, capability checks and output validation. Verify trusted tool provenance; do not download or execute arbitrary binaries automatically.

Preserve BC1/BC3/BC4/BC5 SNORM/BC7 semantics. No blanket sRGB conversion for PBR or normal maps. Keep original KTX2 DFD/KVD and sidecars unless a documented format-aware migration is necessary. Metadata/mipmap flags must agree with actual mip policy. Reject unsupported topology/supercompression.

Atomic completion means failed/cancelled outputs are not presented as installable packs. Never overwrite a previous pack or delete source files during cleanup.

## Testing

Linux CI must use synthetic textures/configurations and fake converters, without Wine, paid aircraft, network or credentials. Test corruption, cap boundaries, signed formats, metadata, path escape, cancellation, source mutation and package consistency where relevant. Do not add superficial tests merely to mirror implementation.

Windows CI tests the actual pinned converter only with synthetic assets and respects its licence; simulator visuals and resident VRAM require a human Windows check. Clearly distinguish mocked, native and in-simulator evidence.

Run checks relevant to your changes and report what could not be tested. Never mark Windows or simulator validation passed from Linux mocks. Keep PRs reviewable and coordinate interface changes through the architecture/bootstrap work.

## Reference code

reference/ contains legacy, experimental scripts and original synthetic tests. Study them for behaviour, but refactor into the new package; do not extend their installation-specific defaults into production. Their imports, paths and CLI differ from the planned application. No existing source-version rule constitutes ongoing compatibility approval.
