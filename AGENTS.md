# Agent instructions

## Product and environment

The Windows desktop app and CLI share a Rust engine for downscaling local MSFS 2024 add-on textures. Validate the selected package layout; the resolution-cap planner needs no aircraft catalog. Keep the engine, CLI and synthetic tests runnable on Linux without MSFS or Windows executables.

Read the [README](README.md) and the [engine overview](src/lib.rs) before implementation. The [GitHub issues](https://github.com/riusson/msfs-downscale-tool/issues) define scope, prerequisites and acceptance criteria. Pick one issue per branch/PR. Name branches by change type, for example `docs/73-engine-docs`, `fix/restore-path`, or `feat/batch-preview`. Do not merge other agents' work or publish releases without authorization.

## Boundaries

- Commit only independently written code, documentation, rules and synthetic fixtures.
- Treat `vendor/` as private, read-only local input. Tests must run without it; never copy its contents into Git, CI or release artifacts.
- Never commit aircraft textures, paintkit files, models, copied aircraft configurations, extracted inventories, sidecars, generated overlays or private developer emails.
- Never alter a real source installation in tests. Use temporary synthetic packages.
- Source roots are read-only except for explicitly confirmed installed-texture replacement and restoration. Verify full backups of all affected packages before any installed write. Backup/output/staging/work roots must be disjoint from source roots, including resolved junction/symlink paths and case-insensitive Windows comparisons.
- No DRM bypass, decryption, license circumvention, automatic uploads, silent installs or enabling Community links.
- Do not claim developer approval, guaranteed legal clearance, measured VRAM savings or universal aircraft/update compatibility.

## Rust coding conventions

- Keep texture operations independent of aircraft names. For example, “choose the largest mip that fits this cap” belongs in the engine; “include the installed Fenix expansion” belongs in package discovery. The CLI and GUI call the same planner and builder.
- Return `Result` for invalid input, I/O failures and unsupported formats. Use `?` to propagate errors; include the operation and affected package-relative path where known. Do not use `unwrap()`, `expect()` or panics for conditions a user's files can trigger.
- Parse binary fields from bounded byte slices using safe Rust. Check offset and length arithmetic and validate ranges against file size before allocating or reading a payload. A truncated mip table should produce an error, not a panic.
- Make plans reproducible: sort entries by validated virtual path before serializing. Do not rely on filesystem enumeration or hash-map iteration order.
- Prefer a direct function and standard-library types when they solve the problem. Reuse existing modules before adding a trait or crate; explain any new runtime dependency in the PR.

Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets` and `cargo test --workspace` for Rust changes. Put parser and planner edge cases next to the code they exercise; test CLI behaviour end to end with temporary synthetic packages.

## Implementation expectations

Keep binary parsing, planning, adapters and manifests platform-independent. Isolate OS integration, converter subprocesses, process detection and GUI actions behind explicit interfaces. Do not launch the converter during application initialization. Avoid global hard-coded user paths.

Use Rust's `Path` and `PathBuf` for filesystem paths. Validate virtual package paths as relative, slash-separated paths independently of the host OS. Treat Windows paths, UNC roots, case collisions, junctions and long/unicode names as explicit design cases. Linux path semantics alone cannot prove Windows containment.

Use argument arrays, never shell-built commands, for subprocesses. Converter implementations need timeouts, cancellation, logs, capability checks and output validation. Verify trusted tool provenance; do not download or execute arbitrary binaries automatically.

Preserve BC1/BC3/BC4/BC5 SNORM/BC7 semantics. No blanket sRGB conversion for PBR or normal maps. Keep original KTX2 DFD/KVD and sidecars unless a documented format-aware migration is necessary. Metadata/mipmap flags must agree with actual mip policy. Reject unsupported topology/supercompression.

Atomic completion means failed/cancelled outputs are not presented as installable packs. Never overwrite a previous pack or delete source files during cleanup.

## Testing

Linux CI must use synthetic textures/configurations and fake converters, without Wine, paid aircraft, network or credentials. Test corruption, cap boundaries, signed formats, metadata, path escape, cancellation, source mutation and package consistency where relevant. Do not add superficial tests merely to mirror implementation.

Windows CI tests the actual pinned converter only with synthetic assets and respects its licence; simulator visuals and resident VRAM require a human Windows check. Clearly distinguish mocked, native and in-simulator evidence.

Run checks relevant to your changes and report what could not be tested. Never mark Windows or simulator validation passed from Linux mocks. Keep PRs reviewable and coordinate interface changes through the architecture/bootstrap work.

## Reference code

The [historical Python prototypes, rules and synthetic tests](https://github.com/riusson/msfs-downscale-tool/tree/7e8bf870f7847012c35ba7bbc3357b0136c937e7/reference) are archived for design reference. They are not supported tools; do not carry their installation-specific defaults into production. No historical source-version rule constitutes ongoing compatibility approval.
