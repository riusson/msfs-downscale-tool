# Architecture and contracts

## Processing pipeline

Discovery -> inventory -> plan -> staged build -> validation -> completed local overlay.

The plan is immutable, serializable and deterministic for a source fingerprint, adapter/rule revision, resolution cap and mode. It records every texture's action, reason, source identity, target dimensions, method and mip policy. Revalidate source identity before and after building; reject changes rather than mixing aircraft versions.

## Proposed Rust module boundaries

- `msfs_downscale::models` (`src/models.rs`): shared inventory, plan, progress and build report. The CLI is a binary in the same Cargo package. Capability queries will arrive with the converter.
- `core::paths`: safe roots, virtual paths and collision detection.
- `formats::ktx2`: strict bounded KTX2 parsing/writing and exact mip retention.
- `formats::dds`: bounded 2D BC DDS source reader, mip-tail writer and verifier; a separate canonical DX10 header is used for converter scratch files.
- adapters/: discovery/version policy/material classification/package mapping per aircraft.
- planning/: conservative/aggressive decisions, cap math and estimates.
- `converter`: canonical DX10 DDS scratch protocol, deterministic fake, Windows texconv and Linux DirectXTex CPU worker.
- build/: staged transactions, sidecars, reports, layouts and manifests.
- validation/: independent output/source verification.
- `workflow`: shared package discovery, path preflight, preview, reviewed-plan build and completed-bundle verification. The CLI keeps its command-line presentation and exit codes.
- `src/gui/`: optional Windows and Wayland desktop binary. Folder selection reads manifest titles for display; preview and build rediscover the package set through the shared workflow. A single job worker sends progress and results to the UI; cancellation is cooperative through engine checkpoints.
- tests/: programmatically generated fixtures only.

Inventory and plan documents use the required JSON field `"schema_version": "V1"`. Both identify the same source snapshot by fingerprint. Packages are keyed by identifier and their entries by package-relative virtual path; ordered maps serialize these keys deterministically. A decision records a reason and either keeps the source, retains a mip tail starting at a specified level, or blocks the build. These records do not authorize filesystem access: inventory and build code must validate paths before using them. Serde supplies the shared serialization contract; `serde_json` is used by tests to check its wire format.

## Container scope

Initial formats are plain 2D non-supercompressed KTX2: Vulkan 133 BC1 RGBA UNORM, 137 BC3 UNORM, 139 BC4 UNORM, 142 BC5 SNORM and 145 BC7 UNORM. Reject arrays, cubes, unsupported formats and supercompression until separately implemented. Validate all offsets, alignment, lengths, mip extents and size calculations before allocating or reading payloads.

Keep original DFD and KVD bytes when retaining the original format. Existing mip payloads must remain byte-identical after trimming. No suitable mip in conservative mode means retain with a documented exception; aggressive mode requires a supported converter or an explicit blocking error. Never silently skip above-cap textures while advertising complete aggressive coverage.

If a downscale would leave one mip but the sidecar requires multiple levels, generate a full chain from the selected top. Copy the top's stored compressed bytes when it already fits. Otherwise preserve the existing mip policy; within-cap textures stay unchanged.

## Converter boundary

A capability query reports supported input/output BC formats and platform availability. Conversion accepts structured paths, desired dimensions, transfer/alpha semantics and mip policy. It reports progress/logs, supports timeout/cancellation and returns validated intermediate metadata. Preserve signed BC5 normal channels and linear PBR channels.

The [Linux CPU build](development.md#linux-cpu-encoder) embeds a worker built from locked DirectXTex sources. Windows uses a pinned texconv executable. Both receive the selected source mip as a DX10 DDS, produce the requested surface, and share cancellation, timeout, staging and output verification. Linux tests exercise both real conversion and deterministic fake failures.

## Aircraft adapters

Discovery can inspect accessible local packages without an adapter. Report the texture containers found and any unreadable or unsupported entries. Conservative planning requires a matching profile. Aggressive planning uses the selected package roots and their metadata to map textures to overlay paths even without a profile. It ignores material protections and classification. If the mapping cannot be resolved unambiguously, stop at inventory and explain why.

The GUI presents each adapter as an aircraft profile. Adding a PMDG, BlueBird or other family that uses supported formats should reuse the format readers and planner. Validate its package mapping, cockpit protections, overlay loading and rollback for the specific aircraft version before marking it supported.

An adapter identifies installed base packages and declared versions, inventories only those roots (never neighbouring generated overlays), maps texture/material families, and produces per-variant package requirements and protection reasons. Relative texture.cfg fallbacks and native glTF/GLB MSFT_texture_dds and KHR_texture_basisu sources matter. Native MSFS 2024 KTX2 references can use the MSFT_texture_dds extension name.

The Fenix adapter groups `fnx-aircraft-320` and `fnx-aircraft-a32x-common` as the base installation. Automatically include `fnx-aircraft-319-321` when detected as an installed expansion; shared texture names alone are not evidence of installation. Use the detected package set for inventory, preview and overlay dependencies. Keep this family-specific discovery rule out of the texture processor.

Version and rule updates require review and new Windows checks. Runtime fingerprint information is local output, not a source-code fixture.

## Reversible output

Use separate output and staging roots, validate disk space, write a clear incomplete marker, then verify and atomically publish the package directory. The output contains only changed textures, their sidecars, `layout.json` and `manifest.json`. Store the reviewed plan and build report in the tool’s per-user log directory. Preserve originals and do not automatically activate output.

Manifests must reflect real base-package requirements and validated patch priority. Disable competing profiles. An overlay surviving an aircraft update on disk does not prove compatibility.

The desktop also offers confirmed replacement of installed textures. Plan writes by installed package and relative path; an overlay destination is not an installed-file destination. The replacement preview binds the cap, package roots and identities, backup location, texture plan and full affected directory trees to the confirmation. Back up ordinary files and directories independently of `layout.json`; refuse nested links and special files. Stage one package at a time outside the installation. Keep unchanged sidecars in place and preserve original layout and manifest fields.

Before any installed write, verify and publish the complete backup and persist the transaction in the user's `msfs-downscale/replacements` state directory. A per-user operating-system lock serializes apply/restore. Install each file by atomic replacement, textures before metadata. Restore uses the recorded package identities and hashes, validates the entire backup and preflights every target before the first write. Files already original are skipped; a third hash is a conflict. The same restore operation recovers an interrupted apply or restore. Keep the backup after restoration.

Overlay builders hold the shared operation lock while writing; replacement and restore hold it exclusively. Compare proposed writable paths against all active backups. Each installed swap has a separate `.swap` intent naming the operation, target and private same-volume recovery directory. Linux exchanges names; Windows uses `ReplaceFileW` with a backup name. Check the displaced file’s identity and contents before cleanup. Restore reconciles an unfinished intent first; older transactions without an intent remain readable.

Persist the workspace and empty file identities before copying the payload. A preparing intent permits removal only of that partial copy; a ready intent permits the exchange. Linux retains displaced inodes outside the installation even after a successful operation because an open writer can outlive an exchange. Retirement after reinstall archives the old transaction and pending intent before removing reinstalled members from the active record. Confirmation binds the review to the current folder identities.

## Scope of claims

File size, estimated compressed texture payload and measured resident GPU memory are distinct. Reports must label them separately. No FPS guarantee. Third-party liveries, cabin/HD options and dynamic displays can affect results; do not infer full coverage solely from matching filenames.
