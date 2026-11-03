# Architecture and contracts

## Processing pipeline

Discovery -> inventory -> plan -> staged build -> validation -> completed local overlay.

The plan is immutable, serializable and deterministic for a source fingerprint, adapter/rule revision, resolution cap and mode. It records every texture's action, reason, source identity, target dimensions, method and mip policy. Revalidate source identity before and after building; reject changes rather than mixing aircraft versions.

## Proposed package boundaries

- core/models.py: versioned inventory, plan, progress, report and capability models.
- core/paths.py: safe roots, virtual paths and collision detection.
- formats/ktx2.py: strict bounded KTX2 parsing/writing and exact mip retention.
- formats/dds.py: narrowly scoped DDS bridge for supported BC payloads.
- adapters/: discovery/version policy/material classification/package mapping per aircraft.
- planning/: conservative/aggressive decisions, cap math and estimates.
- converters/: backend protocol, fake backend, Windows DirectXTex implementation.
- build/: staged transactions, sidecars, reports, layouts and manifests.
- validation/: independent output/source verification.
- cli.py: automation-friendly commands over the same application service used by the GUI.
- gui/: Windows UI with worker execution, progress and cancellation.
- tests/: programmatically generated fixtures only.

Bootstrap should finalize names and typed interfaces before dependent agents implement components. Prefer a small standard-library core; justify additional runtime dependencies.

## Container scope

Initial formats are plain 2D non-supercompressed KTX2: Vulkan 133 BC1 RGBA UNORM, 137 BC3 UNORM, 139 BC4 UNORM, 142 BC5 SNORM and 145 BC7 UNORM. Reject arrays, cubes, unsupported formats and supercompression until separately implemented. Validate all offsets, alignment, lengths, mip extents and size calculations before allocating or reading payloads.

Keep original DFD and KVD bytes when retaining the original format. Existing mip payloads must remain byte-identical after trimming. No suitable mip in conservative mode means retain with a documented exception; aggressive mode requires a supported converter or an explicit blocking error. Never silently skip above-cap textures while advertising complete aggressive coverage.

The prototypes preserve single-mip originals as single-mip when resizing so native no-mipmap flags remain consistent. Any revised mip policy must account for DFD/KVD and sidecar flags and be explicitly tested.

## Converter boundary

A capability query reports supported input/output BC formats and platform availability. Conversion accepts structured paths, desired dimensions, transfer/alpha semantics and mip policy. It reports progress/logs, supports timeout/cancellation and returns validated intermediate metadata. Preserve signed BC5 normal channels and linear PBR channels.

Linux agents exercise a deterministic fake backend; production real conversion is Windows-only initially. DirectXTex texconv is a separate third-party dependency, not an aircraft asset. Pin/checksum-verify any supported acquisition process and review redistribution notices before bundling it.

## Aircraft adapters

An adapter identifies installed base packages and declared versions, inventories only those roots (never neighbouring generated overlays), maps texture/material families, and produces per-variant package requirements and protection reasons. Relative texture.cfg fallbacks and native glTF/GLB MSFT_texture_dds and KHR_texture_basisu sources matter. Native MSFS 2024 KTX2 references can use the MSFT_texture_dds extension name.

Fenix experiments used fnx-aircraft-320, fnx-aircraft-319-321 and fnx-aircraft-a32x-common. A350 package conventions differ. Optional expansions and selected aircraft scope must drive dependencies; do not force expansion ownership just because all-family packages were available during development.

Version and rule updates require review and new Windows checks. Runtime fingerprint information is local output, not a source-code fixture.

## Reversible output

Use separate output and staging roots, validate disk space, write a clear incomplete marker, then verify and atomically mark completion. Completed overlays contain only required changed textures/sidecars plus a consistent layout, manifest, README and build report. Preserve originals and do not automatically activate output.

Manifests must reflect real base-package requirements and validated patch priority. Disable competing profiles. An overlay surviving an aircraft update on disk does not prove compatibility.

## Scope of claims

File size, estimated compressed texture payload and measured resident GPU memory are distinct. Reports must label them separately. No FPS guarantee. Third-party liveries, cabin/HD options and dynamic displays can affect results; do not infer full coverage solely from matching filenames.
