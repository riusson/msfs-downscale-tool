"""Build a local A350 texture overlay from the installed aircraft's KTX2 mips.

Uses Python's standard library. Never writes to the source aircraft. Only supports
the non-supercompressed, 2D BC formats actually encountered in this installation.
Specification: https://registry.khronos.org/KTX/specs/2.0/ktxspec.v2.html
"""

from __future__ import annotations

import argparse
import hashlib
import json
import struct
from pathlib import Path, PurePosixPath

MAGIC = b"\xabKTX 20\xbb\r\n\x1a\n"
HEADER = struct.Struct("<12s13I2Q")
LEVEL = struct.Struct("<3Q")
# Vulkan BC1 RGBA, BC3, BC4, BC5 SNORM and BC7 UNORM.
BLOCK_BYTES = {133: 8, 137: 16, 139: 8, 142: 16, 145: 16}
FILETIME_EPOCH_NS = 11_644_473_600 * 1_000_000_000


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def package_path(root, relative):
    posix = PurePosixPath(relative)
    require(not posix.is_absolute() and ".." not in posix.parts, "Unsafe layout path")
    resolved = root.joinpath(*posix.parts).resolve()
    require(resolved.is_relative_to(root), "Layout path escapes package")
    return resolved


def read_ktx(path):
    size = path.stat().st_size
    with path.open("rb") as stream:
        values = list(HEADER.unpack(stream.read(HEADER.size)))
        (magic, fmt, type_size, width, height, depth, layers, faces, count,
         compression, dfd_offset, dfd_length, kvd_offset, kvd_length,
         sgd_offset, sgd_length) = values
        require(magic == MAGIC, f"Not KTX2: {path}")
        require(fmt in BLOCK_BYTES, f"Unsupported Vulkan format {fmt}: {path}")
        require(type_size == 1 and width > 0 and height > 0, "Invalid dimensions/type")
        require((depth, layers, faces, compression, sgd_offset, sgd_length)
                == (0, 0, 1, 0, 0, 0), f"Unsupported KTX2 topology/compression: {path}")
        require(1 <= count <= max(width, height).bit_length(), "Invalid mip count")
        levels = [LEVEL.unpack(stream.read(LEVEL.size)) for _ in range(count)]
        index_end = HEADER.size + count * LEVEL.size
        require(dfd_offset >= index_end and dfd_offset % 4 == 0, "Invalid DFD offset")
        require(dfd_length >= 28 and dfd_offset + dfd_length <= size, "Invalid DFD extent")
        stream.seek(dfd_offset)
        dfd = stream.read(dfd_length)
        require(struct.unpack_from("<I", dfd)[0] == dfd_length, "Invalid DFD size")
        require(kvd_length > 0 and kvd_offset >= dfd_offset + dfd_length
                and kvd_offset % 4 == 0 and kvd_offset + kvd_length <= size,
                "Invalid KVD extent")
        stream.seek(kvd_offset)
        kvd = stream.read(kvd_length)
        position = 0
        while position < len(kvd):
            require(position + 4 <= len(kvd), "Truncated KVD record")
            record_size = struct.unpack_from("<I", kvd, position)[0]
            position += 4
            require(record_size > 0 and position + record_size <= len(kvd), "Invalid KVD record")
            require(b"\0" in kvd[position:position + record_size], "Missing KVD key terminator")
            position = (position + record_size + 3) // 4 * 4
        require(position == len(kvd), "Invalid KVD padding")
        previous_end = kvd_offset + kvd_length
        block = BLOCK_BYTES[fmt]
        for index in reversed(range(count)):
            offset, length, uncompressed = levels[index]
            w, h = max(1, width >> index), max(1, height >> index)
            expected = ((w + 3) // 4) * ((h + 3) // 4) * block
            require(length == uncompressed == expected, f"Invalid mip size: {path}, level {index}")
            require(offset % block == 0 and offset >= previous_end
                    and offset + length <= size, f"Invalid mip extent: {path}")
            previous_end = offset + length
        require(previous_end == size, f"Unexpected trailing data: {path}")
    return values, levels, dfd, kvd


def dropped_levels(values, maximum, mode="max"):
    width, height, count = values[3], values[4], values[8]
    require(mode in {"max", "all"}, "Unknown reduction mode")
    if mode == "all":
        # All 1K means 75% smaller on each axis (4K -> 1K, 2K -> 512,
        # 1K -> 256), rather than a size cap. Retain at least one 4x4 block.
        drop = min(2, max(0, min(width, height).bit_length() - 3))
        return drop if drop < count else None
    drop = 0
    while max(max(1, width >> drop), max(1, height >> drop)) > maximum:
        drop += 1
    return drop if drop < count else None


def trim_mips(source, destination, maximum, mode="max"):
    values, levels, dfd, kvd = read_ktx(source)
    drop = dropped_levels(values, maximum, mode)
    require(drop is not None and drop > 0, "Texture has no usable smaller mip")
    new_levels = levels[drop:]
    values[3], values[4] = max(1, values[3] >> drop), max(1, values[4] >> drop)
    values[8] = len(new_levels)
    values[10] = HEADER.size + len(new_levels) * LEVEL.size
    values[12] = values[10] + len(dfd)
    output = bytearray(values[12] + len(kvd))
    output[values[10]:values[10] + len(dfd)] = dfd
    output[values[12]:values[12] + len(kvd)] = kvd
    rebuilt = [None] * len(new_levels)
    block = BLOCK_BYTES[values[1]]
    with source.open("rb") as stream:
        for index in reversed(range(len(new_levels))):
            old_offset, length, uncompressed = new_levels[index]
            output.extend(b"\0" * (-len(output) % block))
            rebuilt[index] = (len(output), length, uncompressed)
            stream.seek(old_offset)
            payload = stream.read(length)
            require(len(payload) == length, "Source changed during build")
            output.extend(payload)
    output[:HEADER.size] = HEADER.pack(*values)
    for index, level in enumerate(rebuilt):
        LEVEL.pack_into(output, HEADER.size + index * LEVEL.size, *level)
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_bytes(output)
    return drop, sha(output), len(output)


def expected_textures(source, maximum, mode="max"):
    layout = read_json(source / "layout.json")["content"]
    lookup = {entry["path"].casefold(): entry for entry in layout}
    require(len(lookup) == len(layout), "Duplicate source layout paths")
    candidates, skipped = [], []
    for entry in layout:
        if not entry["path"].lower().endswith(".ktx2"):
            continue
        path = package_path(source, entry["path"])
        require(path.stat().st_size == entry["size"], f"Source layout size mismatch: {path}")
        values, _, _, _ = read_ktx(path)
        drop = dropped_levels(values, maximum, mode)
        if drop is None:
            skipped.append({"path": entry["path"], "width": values[3], "height": values[4],
                            "reason": "No pre-existing mip at the requested resolution; original retained"})
        elif drop:
            metadata = lookup.get((entry["path"] + ".json").casefold())
            require(metadata is not None, f"Missing source sidecar: {path}")
            candidates.append((entry, metadata))
    return candidates, skipped


def file_entry(root, path):
    stat = path.stat()
    return {"path": path.relative_to(root).as_posix(), "size": stat.st_size,
            "date": (stat.st_mtime_ns + FILETIME_EPOCH_NS) // 100}


def build(source, output, maximum, mode="max"):
    require(not output.exists(), f"Output already exists; refusing to overwrite: {output}")
    require(not output.is_relative_to(source) and not source.is_relative_to(output),
            "Source/output packages must be separate")
    manifest = read_json(source / "manifest.json")
    require(source.name == "inibuilds-aircraft-a350", "Expected the base A350 package")
    require(manifest.get("builder") == "Microsoft Flight Simulator 2024", "Requires the FS2024 aircraft")
    candidates, skipped = expected_textures(source, maximum, mode)
    require(candidates, "No textures to reduce")
    output.mkdir(parents=True)
    records = []
    original_bytes = result_bytes = 0
    for index, (entry, metadata) in enumerate(candidates, 1):
        src = package_path(source, entry["path"])
        dst = package_path(output, entry["path"])
        drop, digest, size = trim_mips(src, dst, maximum, mode)
        metadata_bytes = package_path(source, metadata["path"]).read_bytes()
        require(len(metadata_bytes) == metadata["size"], "Source sidecar size mismatch")
        package_path(output, metadata["path"]).write_bytes(metadata_bytes)
        original_bytes += entry["size"]
        result_bytes += size
        records.append({"path": entry["path"], "metadata_path": metadata["path"],
                        "source_size": entry["size"], "output_size": size,
                        "dropped_mips": drop, "sha256": digest,
                        "metadata_sha256": sha(metadata_bytes)})
        if index % 250 == 0:
            print(f"Built {index}/{len(candidates)} textures", flush=True)
    report = {"package_name": output.name, "pack_prepared_by": "riusson",
              "source_package": source.name, "source_version": manifest["package_version"],
              "source_layout_sha256": sha((source / "layout.json").read_bytes()),
              "maximum_dimension": maximum, "reduction_mode": mode,
              "linear_scale": 0.25 if mode == "all" else None,
              "minimum_dimension": 4 if mode == "all" else None,
              "texture_count": len(records),
              "source_bytes_for_replaced_textures": original_bytes,
              "output_bytes_for_replaced_textures": result_bytes,
              "texture_bytes_removed": original_bytes - result_bytes,
              "retained_large_originals": skipped, "textures": records}
    write_json(output / "build-report.json", report)
    size_label = f"{maximum // 1024}K" if maximum >= 1024 and maximum % 1024 == 0 else f"{maximum}px"
    label = "All 1K" if mode == "all" else f"Max {size_label}"
    description = (
        "All 1K reduces each axis by 75%: 4096 -> 1024, 2048 -> 512, 1024 -> 256,\n"
        "512 -> 128. A minimum of 4x4 pixels is retained. Textures without suitable\n"
        "existing mipmaps keep their original resolution (see EXCEPTION below).\n"
        if mode == "all" else
        f"Caps reducible textures at {maximum} x {maximum} pixels; smaller textures stay unchanged.\n"
        "Textures without suitable existing mipmaps retain their original resolution.\n"
    )
    (output / "README.txt").write_text(
        f"riusson - iniBuilds A350 {manifest['package_version']} - {label} Textures (MSFS 2024)\n\n"
        "Built from your installed MSFS 2024 A350, using its existing smaller mip levels.\n"
        "Compressed pixel blocks, format descriptors and ASOBO metadata are preserved.\n"
        + description + "All other files,\n"
        "including every aircraft/texture configuration, come from the base aircraft.\n\n"
        "CREDITS\n"
        "Texture-pack preparation: riusson.\n"
        "Original A350 aircraft and texture assets: iniBuilds.\n"
        "Max/All preset definitions inspired by AbuRashid's original texture pack:\n"
        "https://flightsim.to/addon/89589/2k-1k-inibuilds-a350-downscaled-texture-more-fps\n"
        "Generated independently from the installed A350 textures; no files from\n"
        "AbuRashid's texture package were reused.\n\n"
        "INSTALL\n"
        "1. Close the simulator. Refresh/rescan Addons Linker.\n"
        "2. Enable inibuilds-aircraft-a350 and this package.\n"
        "3. Disable BOTH old zz_inibuilds-aircraft-a350-*-1k-FPS variants and every other\n"
        "   A350 texture patch, including every other riusson resolution variant. Enable only one.\n"
        "4. Restart the simulator. This patch uses CUSTOM_SIMOBJECTS_PATCH ordering.\n\n"
        "VALIDATION\n"
        "File structure, retained pixel blocks, metadata, paths and package layout are\n"
        "checked by the builder. Simulator loading and visual results need an in-sim test.\n"
        "Inspect cockpit, both engine types/variants, cabin and no-cabin options for pink\n"
        "or missing textures. A third-party livery can provide its own unreduced textures.\n"
        "Smaller textures primarily reduce VRAM use; FPS gains depend on the bottleneck.\n\n"
        "EXCEPTION\n"
        + "\n".join(f"{item['path']} ({item['width']}x{item['height']}): {item['reason']}"
                    for item in skipped)
        + "\n\nUPDATES / ROLLBACK\n"
        "This build targets the source version in build-report.json. Rebuild from the\n"
        "installed files after aircraft updates; do not assume compatibility with 1.2.6\n"
        "or a future version. The same builder can generate a separate version-specific pack.\n"
        "Disable this patch in Addons Linker to return to the original aircraft textures.\n"
        "The source aircraft and old packs have not been changed.\n",
        encoding="utf-8")
    layout_entries = [file_entry(output, path) for path in sorted(output.rglob("*"))
                      if path.is_file() and path.name not in {"manifest.json", "layout.json"}]
    new_manifest = {
        "dependencies": [], "content_type": "MISC",
        "title": f"riusson - iniBuilds A350 {manifest['package_version']} - {label} Textures (MSFS 2024)",
        "manufacturer": "Airbus", "creator": "riusson; original texture assets by iniBuilds",
        "package_version": "1.0.0", "minimum_game_version": manifest["minimum_game_version"],
        "minimum_compatibility_version": manifest.get("minimum_compatibility_version", ""),
        "export_type": "Community", "builder": "Microsoft Flight Simulator 2024",
        "package_order_hint": "CUSTOM_SIMOBJECTS_PATCH",
        "release_notes": {"neutral": {"LastUpdate": "Generated from the installed aircraft; see README.txt", "OlderHistory": ""}},
        "total_package_size": str(sum(entry["size"] for entry in layout_entries)),
    }
    write_json(output / "manifest.json", new_manifest)
    write_json(output / "layout.json", {"content": layout_entries})
    print(json.dumps({key: value for key, value in report.items() if key != "textures"}, indent=2), flush=True)
    verify(source, output)


def verify(source, output):
    report = read_json(output / "build-report.json")
    mode = report.get("reduction_mode", "max")
    source_manifest = read_json(source / "manifest.json")
    require(source_manifest["package_version"] == report["source_version"], "Source version changed")
    require(sha((source / "layout.json").read_bytes()) == report["source_layout_sha256"], "Source layout changed")
    manifest = read_json(output / "manifest.json")
    require(manifest["package_order_hint"] == "CUSTOM_SIMOBJECTS_PATCH", "Wrong patch priority")
    layout = read_json(output / "layout.json")["content"]
    paths = {entry["path"].casefold() for entry in layout}
    require(len(paths) == len(layout), "Duplicate output paths")
    actual = {path.relative_to(output).as_posix().casefold() for path in output.rglob("*")
              if path.is_file() and path.name not in {"layout.json", "manifest.json"}}
    require(paths == actual, "Layout is missing files or lists nonexistent files")
    require(not any(path.endswith(".cfg") for path in paths), "Patch must not override configuration files")
    for entry in layout:
        path = package_path(output, entry["path"])
        stat = path.stat()
        require(stat.st_size == entry["size"], f"Output layout size mismatch: {path}")
        require((stat.st_mtime_ns + FILETIME_EPOCH_NS) // 100 == entry["date"], "Layout timestamp mismatch")
    require(manifest["total_package_size"] == str(sum(entry["size"] for entry in layout)), "Package size mismatch")
    candidates, skipped = expected_textures(source, report["maximum_dimension"], mode)
    require(skipped == report["retained_large_originals"], "Large-texture exceptions changed")
    require({item[0]["path"] for item in candidates} == {item["path"] for item in report["textures"]},
            "Output does not cover all reducible source textures")
    require(len(candidates) == report["texture_count"] == len(report["textures"]), "Texture count mismatch")
    for record in report["textures"]:
        src = package_path(source, record["path"])
        dst = package_path(output, record["path"])
        original, old_levels, old_dfd, old_kvd = read_ktx(src)
        changed, new_levels, new_dfd, new_kvd = read_ktx(dst)
        drop = record["dropped_mips"]
        require(drop == dropped_levels(original, report["maximum_dimension"], mode), "Wrong mip selection")
        if mode == "max":
            require(max(changed[3:5]) <= report["maximum_dimension"], "Oversized output texture")
        else:
            require(min(changed[3:5]) >= 4, "All-mode output below the minimum block size")
        require(changed[3:5] == [max(1, original[3] >> drop), max(1, original[4] >> drop)], "Dimensions changed incorrectly")
        require(original[1:3] == changed[1:3] and original[5:8] == changed[5:8], "Texture format/topology changed")
        require(new_dfd == old_dfd and new_kvd == old_kvd, "Original format or ASOBO metadata changed")
        require(len(new_levels) == len(old_levels) - drop, "Mipmap count changed incorrectly")
        with src.open("rb") as a, dst.open("rb") as b:
            for old_level, new_level in zip(old_levels[drop:], new_levels, strict=True):
                require(old_level[1:] == new_level[1:], "Retained mip size changed")
                a.seek(old_level[0]); b.seek(new_level[0])
                require(a.read(old_level[1]) == b.read(new_level[1]), "Compressed pixel blocks changed")
        require(dst.stat().st_size == record["output_size"] and sha(dst.read_bytes()) == record["sha256"], "Output hash/size mismatch")
        src_meta = package_path(source, record["metadata_path"]).read_bytes()
        dst_meta = package_path(output, record["metadata_path"]).read_bytes()
        require(src_meta == dst_meta and sha(dst_meta) == record["metadata_sha256"], "Sidecar metadata changed")
    print(f"PASS: {len(candidates)} textures; all retained mip payloads, metadata, paths and layout verified.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["build", "verify"])
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--max-size", type=int, default=1024)
    parser.add_argument("--mode", choices=["max", "all"], default="max",
                        help="max: size cap; all: All 1K, 75%% smaller on each axis")
    args = parser.parse_args()
    require(args.max_size >= 4 and args.max_size & (args.max_size - 1) == 0,
            "Maximum size must be a power of two, at least 4")
    require(args.mode != "all" or args.max_size == 1024, "All mode currently implements the All 1K variant")
    source, output = args.source.resolve(), args.output.resolve()
    if args.command == "build":
        build(source, output, args.max_size, args.mode)
    else:
        verify(source, output)


if __name__ == "__main__":
    main()
