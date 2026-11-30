# Selected package inventory

`inventory::scan_packages(&sources, bytes_per_second)` reads only the chosen package directories. Each directory name supplies the installed package identifier. `manifest.json` supplies `package_version`; `layout.json` supplies the virtual paths and expected sizes. Both documents accept UTF-8 with or without a BOM. A bundled livery in the layout is included; unlisted files and adjacent package directories are never enumerated.

`PackageInventory.files` records the size and SHA-256 of both documents and every declared file. It distinguishes KTX2, DDS, sidecars, configuration/model anchors (`cfg`, `xml`, `gltf`, `glb`) and other entries. `textures` contains the raw KTX2 width, height, vkFormat and level count, and the exact layout spelling of a companion `.json` if declared. A missing declaration produces no inferred sidecar path. Headers alone do not establish that a texture is supported or even structurally valid: planning must use the strict #3 reader. DDS is recorded but not interpreted.

The scanner reads files in 64 KiB chunks. Only the first 80 texture bytes are buffered for parsing; the two JSON documents have a 64 MiB limit each. Pass `Some(NonZeroU64)` to limit hash input in bytes per second. Selected package IDs and virtual paths serialize in sorted order. The snapshot fingerprint is SHA-256 of the compact JSON encoding of the ordered `packages` field, including the hashes of the original metadata bytes. It is independent of selection order and absolute installation path. Older V1 records without file hashes or sidecar fields remain readable.

Use `inventory::validate_roots(&sources, &writable_roots)` with every proposed output, staging and work root before creating directories. It rejects overlapping directories in either direction, including case-insensitive spellings and resolved links, and resolves existing parents of not-yet-created roots. Package entries must use relative slash-separated paths without traversal, Windows device names or alternate streams. A link target must resolve inside that package. Invalid metadata, unreadable files, size mismatches and ambiguous destinations return an error instead of a usable snapshot.

The scan checks open-file signatures before and after hashing and rechecks every selected path at the end. Call `inventory::revalidate_sources(&sources, &plan.source_fingerprint, limit)` before building and before publishing: it repeats the content hashes, including sidecars and anchors. Read entries with `open_source_file`; the builder must verify staged content against the approved inputs. These checks detect local package updates, but do not lock a filesystem against concurrent changes. Root validation is a preflight, not permission to follow arbitrary links subsequently created in a staging tree.

Inventories are private local data. `InventoryError` display/debug text omits names, paths, raw I/O errors and metadata. Its `local_package` and `local_path` fields are for a local detailed error display only. The library does not write reports, log, or upload files.

## Outstanding native Windows checks

Run these with **synthetic** package, output and work directories. Portable tests exercise the path rules; Unix symlinks do not exercise Windows reparse points.

- Select a UNC share and its long-path (`\\?\UNC\...`) spelling. Check containment with existing and missing descendants on that share.
- Use a junction and a file/directory symlink to redirect a layout entry outside the package. Attempt to place output through a junction back into the source and to select the same package via two aliases.
- On a case-insensitive volume, exercise drive-letter and component case aliases, short-name aliases when enabled, and Unicode/spaced names. Repeat with an existing path longer than 260 characters and a not-yet-created work path.
- Replace a texture or anchor during scanning and between build checks on NTFS and a network share. Confirm that the scan or final verification fails for changed content; timestamp precision and update behavior depend on the filesystem.
