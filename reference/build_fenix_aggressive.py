"""Build separate all-texture Fenix overlays, including text, glass and effects.

Use original compressed mips wherever available. Otherwise bridge the original
BC payload through a DX10 DDS, resize with Microsoft's texconv on CPU, and wrap
the result back into KTX2 with the original DFD, KVD and sidecar. Originals and
existing conservative overlays are never written. No automatic activation.
"""
from __future__ import annotations

import argparse
import collections
import hashlib
import json
import struct
import subprocess
from pathlib import Path

import build_fenix_texture_patch as base

ROOT = Path(__file__).resolve().parents[1]
TEXCONV = ROOT / "tools/vendor/directxtex/texconv.exe"
INVENTORY = ROOT / "output/fenix-texture-aggressive/3.0.0.7454/inventory/inventory.json"
OUTPUT = ROOT / "output/fenix-texture-aggressive/3.0.0.7454/packs"
# Vulkan format -> equivalent DXGI format and texconv name. In particular BC5
# stays signed; normal and PBR channels are not passed through sRGB conversion.
FORMATS = {133: (71, "BC1_UNORM"), 137: (77, "BC3_UNORM"),
           139: (80, "BC4_UNORM"), 142: (84, "BC5_SNORM"), 145: (98, "BC7_UNORM")}
CAPS = {"4k": 4096, "2k": 2048, "1k": 1024, "512": 512}
require = base.require


def target_size(width, height, cap):
    if max(width, height) <= cap:
        return width, height
    scale = cap / max(width, height)
    return max(1, round(width * scale)), max(1, round(height * scale))


def plan(inventory, cap):
    decisions = []
    for row in inventory["textures"]:
        require(row["supported"], f"Unsupported texture must not silently escape the cap: {row['path']}")
        values = [None] * 16
        values[3:5], values[8] = [row["width"], row["height"]], row["mip_count"]
        drop = base.ktx.dropped_levels(values, cap)
        if max(row["width"], row["height"]) <= cap:
            method, size = "retain-within-cap", (row["width"], row["height"])
        elif drop is not None:
            method, size = "existing-mips", (max(1, row["width"] >> drop), max(1, row["height"] >> drop))
        else:
            method, size = "texconv-resize", target_size(row["width"], row["height"], cap)
        decisions.append({"package": row["package"], "path": row["path"], "method": method,
                          "dropped_mips": drop if method == "existing-mips" else None,
                          "output_width": size[0], "output_height": size[1]})
    return decisions


def wrap_dds(fmt, width, height, payloads, alpha_mode=1):
    require(fmt in FORMATS and 1 <= len(payloads) <= max(width, height).bit_length(), "Invalid DDS request")
    block = base.ktx.BLOCK_BYTES[fmt]
    for index, payload in enumerate(payloads):
        size = ((max(1, width >> index) + 3) // 4) * ((max(1, height >> index) + 3) // 4) * block
        require(len(payload) == size, "DDS payload dimension mismatch")
    header = [0] * 31
    header[:7] = [124, 0x81007 | (0x20000 if len(payloads) > 1 else 0),
                  height, width, len(payloads[0]), 0, len(payloads)]
    header[18:21] = [32, 4, int.from_bytes(b"DX10", "little")]
    header[26] = 0x1000 | (0x400008 if len(payloads) > 1 else 0)
    return (b"DDS " + struct.pack("<31I", *header)
            + struct.pack("<5I", FORMATS[fmt][0], 3, 0, 1, alpha_mode) + b"".join(payloads))


def read_dds(path, fmt):
    data = path.read_bytes()
    require(len(data) >= 148 and data[:4] == b"DDS ", "Invalid conversion DDS")
    h = struct.unpack_from("<31I", data, 4)
    dxgi, dimension, misc, arrays, alpha = struct.unpack_from("<5I", data, 128)
    require(h[0] == 124 and h[18:21] == (32, 4, int.from_bytes(b"DX10", "little")), "Invalid DDS header")
    require(dxgi == FORMATS[fmt][0] and (dimension, misc, arrays) == (3, 0, 1), "Conversion changed format/topology")
    require(h[2] > 0 and h[3] > 0 and h[5] in (0, 1) and h[27] == 0
            and not h[1] & 0x800000, "Invalid DDS dimensions/topology")
    width, height, count = h[3], h[2], h[6]
    require(1 <= count <= max(width, height).bit_length(), "Invalid DDS mip count")
    levels, position = [], 148
    for index in range(count):
        size = ((max(1, width >> index) + 3) // 4) * ((max(1, height >> index) + 3) // 4) * base.ktx.BLOCK_BYTES[fmt]
        levels.append(data[position:position + size])
        require(len(levels[-1]) == size, "Truncated conversion mip")
        position += size
    require(position == len(data) and h[4] == len(levels[0]), "Incorrect DDS payload extent")
    return width, height, levels


def wrap_ktx(template, width, height, payloads, destination):
    values, _, dfd, kvd = base.ktx.read_ktx(template)
    values[3:5], values[8] = [width, height], len(payloads)
    values[10] = base.ktx.HEADER.size + len(payloads) * base.ktx.LEVEL.size
    values[12] = values[10] + len(dfd)
    output = bytearray(values[12] + len(kvd))
    output[values[10]:values[10] + len(dfd)] = dfd
    output[values[12]:] = kvd
    levels = [None] * len(payloads)
    for index in reversed(range(len(payloads))):
        output.extend(bytes(-len(output) % base.ktx.BLOCK_BYTES[values[1]]))
        levels[index] = (len(output), len(payloads[index]), len(payloads[index]))
        output.extend(payloads[index])
    output[:80] = base.ktx.HEADER.pack(*values)
    for index, level in enumerate(levels):
        base.ktx.LEVEL.pack_into(output, 80 + index * 24, *level)
    destination.parent.mkdir(parents=True, exist_ok=True)
    with destination.open("xb") as stream:
        stream.write(output)
    base.ktx.read_ktx(destination)


def resize(source, destination, width, height, texconv, work):
    values, levels, dfd, _ = base.ktx.read_ktx(source)
    # Start from the smallest original mip if a chain stops above the target.
    index = len(levels) - 1
    with source.open("rb") as stream:
        stream.seek(levels[index][0])
        top = stream.read(levels[index][1])
    input_file = work / "source.dds"
    output_dir = work / "converted"
    output_dir.mkdir(exist_ok=True)
    input_file.write_bytes(wrap_dds(values[1], max(1, values[3] >> index), max(1, values[4] >> index), [top],
                                    alpha_mode=2 if dfd[15] & 1 else 1))
    require(dfd[14] in (1, 2), "Unsupported transfer function")
    # Preserve the original no-mipmap policy and its ASOBO/sidecar flags. For a
    # partial original mip chain, regenerate a complete chain below the target.
    count = 1 if values[8] == 1 else max(width, height).bit_length()
    command = [str(texconv), "-nologo", "-y", "-dx10", "-nogpu", "--single-proc",
               "-w", str(width), "-h", str(height), "-m", str(count),
               "-f", FORMATS[values[1]][1], "-if", "BOX", "-sepalpha", "-o", str(output_dir)]
    if dfd[14] == 2:
        command.append("-srgb")
    command.append(str(input_file))
    completed = subprocess.run(command, capture_output=True, text=True, timeout=600,
                               creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    require(completed.returncode == 0, f"texconv failed for {source}: {completed.stdout}\n{completed.stderr}")
    out = output_dir / "source.dds"
    w, h, payloads = read_dds(out, values[1])
    require((w, h, len(payloads)) == (width, height, count), "Converter changed requested dimensions/mip policy")
    wrap_ktx(source, w, h, payloads, destination)
    # Store the command and intermediate DDS hash for reproducible provenance.
    return {"command": command, "dds_sha256": hashlib.sha256(out.read_bytes()).hexdigest(), "output_mips": count}


def verify(source, output, inventory, io, texconv_hash):
    report = base.read_json(output / "build-report.json")
    require(report["source_version"] == inventory["source_version"]
            and report["source_packages"] == inventory["packages"], "Source inventory changed")
    require(report["mode"] == "aggressive-all-textures"
            and report["maximum_dimension"] == CAPS[report["profile"]], "Wrong aggressive profile")
    cap = report["maximum_dimension"]
    expected = {(d["package"], d["path"]): d for d in plan(inventory, cap) if d["method"] != "retain-within-cap"}
    require(report["decisions"] == plan(inventory, cap), "Plan changed")
    records = report["textures"]
    require(len(records) == len(expected) and {(r["package"], r["path"]) for r in records} == set(expected), "Missing/unexpected textures")
    require(report["texconv_sha256"] == texconv_hash, "Converter fingerprint changed")
    rows = {(r["package"], r["path"]): r for r in inventory["textures"]}
    allowed = {"README.txt", "build-report.json"}
    for row in records:
        key = row["package"], row["path"]
        decision, original = expected[key], rows[key]
        src, dst = base.safe_path(source / row["package"], row["path"]), base.safe_path(output, row["path"])
        a, _, dfd_a, kvd_a = base.ktx.read_ktx(src)
        b, _, dfd_b, kvd_b = base.ktx.read_ktx(dst)
        require(row["method"] == decision["method"], "Wrong conversion method")
        require(b[3:5] == [decision["output_width"], decision["output_height"]] and max(b[3:5]) <= cap, "Output exceeds cap")
        require(a[1:3] == b[1:3] and a[5:8] == b[5:8] and a[9] == b[9], "KTX2 format/topology changed")
        require((dfd_a, kvd_a) == (dfd_b, kvd_b), "KTX2 material metadata changed")
        require(row["source_sha256"] == original["sha256"] and row["source_bytes"] == original["size"], "Source fingerprint mismatch")
        require(dst.stat().st_size == row["output_bytes"] and io.digest(dst) == row["output_sha256"], "Output hash/size mismatch")
        if row["method"] == "existing-mips":
            base.verify_payload(src, dst, decision["dropped_mips"])
        else:
            require(b[8] == (1 if a[8] == 1 else max(b[3:5]).bit_length()), "Mip policy changed")
        meta = Path(str(dst) + ".json")
        require(meta.read_bytes() == Path(str(src) + ".json").read_bytes(), "Sidecar changed")
        require(io.digest(meta) == original["metadata_sha256"], "Sidecar fingerprint mismatch")
        allowed.update({row["path"], row["path"] + ".json"})
    layout = base.read_json(output / "layout.json")["content"]
    require(len(layout) == len(allowed) and {r["path"] for r in layout} == allowed, "Incomplete layout")
    require({p.relative_to(output).as_posix() for p in output.rglob("*") if p.is_file()} == allowed | {"manifest.json", "layout.json"}, "Unexpected package files")
    for entry in layout:
        require(base.ktx.file_entry(output, base.safe_path(output, entry["path"])) == entry, "Layout size/date changed")
    manifest = base.read_json(output / "manifest.json")
    require(manifest["package_order_hint"] == "CUSTOM_SIMOBJECTS_PATCH", "Incorrect patch ordering")
    require({d["name"] for d in manifest["dependencies"]} == set(inventory["packages"]), "Package dependencies changed")
    require(manifest["total_package_size"] == str(sum(r["size"] for r in layout)), "Package size mismatch")
    require(report["output_texture_bytes"] == sum(r["output_bytes"] for r in records), "Incorrect texture total")
    require(report["changed_texture_count"] == len(records)
            and report["source_texture_count"] == len(inventory["textures"]), "Incorrect coverage counts")
    print(f"PASS aggressive {report['profile']}: {len(records)} textures, cap {cap}, metadata and layout verified", flush=True)


def build(source, output, inventory, profile, texconv, work, io):
    cap = CAPS[profile]
    base.separate(source, output)
    require(not output.exists(), f"Output exists: {output}")
    staging = output.with_name(output.name + ".incomplete")
    require(not staging.exists(), f"Incomplete output exists: {staging}")
    staging.mkdir(parents=True)
    (staging / "INCOMPLETE.txt").write_text("Not installable until verification completes.\n", encoding="utf-8")
    decisions = plan(inventory, cap)
    lookup = {(r["package"], r["path"]): r for r in inventory["textures"]}
    selected = [d for d in decisions if d["method"] != "retain-within-cap"]
    records = []
    tool_hash = hashlib.sha256(texconv.read_bytes()).hexdigest()
    for index, decision in enumerate(selected, 1):
        row = lookup[decision["package"], decision["path"]]
        src, dst = base.safe_path(source / row["package"], row["path"]), base.safe_path(staging, row["path"])
        provenance = None
        if decision["method"] == "existing-mips":
            base.ktx.trim_mips(src, dst, cap)
        else:
            item_work = work / profile / f"{index:04}"
            item_work.mkdir(parents=True, exist_ok=False)
            provenance = resize(src, dst, decision["output_width"], decision["output_height"], texconv, item_work)
        sidecar = Path(str(src) + ".json").read_bytes()
        require(hashlib.sha256(sidecar).hexdigest() == row["metadata_sha256"], "Source sidecar changed")
        Path(str(dst) + ".json").write_bytes(sidecar)
        records.append({**decision, "source_bytes": row["size"], "source_sha256": row["sha256"],
                        "output_bytes": dst.stat().st_size, "output_sha256": io.digest(dst), "conversion": provenance})
        if index % 50 == 0 or index == len(selected):
            print(f"Aggressive {profile}: {index}/{len(selected)} textures built", flush=True)
    source_bytes = sum(r["source_bytes"] for r in records)
    result_bytes = sum(r["output_bytes"] for r in records)
    report = {"schema_version": 1, "profile": profile, "mode": "aggressive-all-textures", "maximum_dimension": cap,
              "status": "structural checks only; simulator validation pending", "activation": "not activated",
              "source_version": inventory["source_version"], "source_packages": inventory["packages"],
              "source_texture_count": len(inventory["textures"]), "changed_texture_count": len(records),
              "method_counts": dict(collections.Counter(r["method"] for r in records)),
              "source_bytes_for_replaced_textures": source_bytes, "output_texture_bytes": result_bytes,
              "texture_bytes_removed": source_bytes - result_bytes,
              "estimated_full_set_texture_bytes": inventory["source_texture_bytes"] - source_bytes + result_bytes,
              "texconv_sha256": tool_hash, "texconv_path": str(texconv), "decisions": decisions, "textures": records}
    base.write_json(staging / "build-report.json", report)
    (staging / "README.txt").write_text(
        f"riusson - Fenix A32X V3 {inventory['source_version']} - AGGRESSIVE ALL TEXTURES {profile.upper()}\n\n"
        f"Every aircraft KTX2 texture above {cap}px is reduced, including cockpit labels,\n"
        "controls, normal/PBR maps, glass, decals, emissive maps and light effects.\n"
        "No readability/material exclusions. Textures already within the cap remain\n"
        "original; nothing is enlarged or stretched into a square. Static textures\n"
        "only: live instrument displays and browser-rendered UI are not resized.\n"
        "Menu thumbnails, UI images and vector graphics are not aircraft textures.\n\n"
        "Existing mips are kept byte for byte. When no usable mip exists, texconv\n"
        "resizes/recompresses in the original BC format. Original single-mip textures\n"
        "remain single-mip; existing usable chains are trimmed. KTX DFD/KVD metadata\n"
        "and simulator sidecars are preserved. Smaller text may become unreadable;\n"
        "glass, lighting and distant detail require in-simulator inspection.\n\n"
        "INSTALL: Close MSFS. Enable exactly ONE Fenix texture overlay in Addon\n"
        "Linker or the active Community directory. Disable all conservative and other\n"
        "aggressive Fenix texture profiles. Keep the original Fenix packages enabled.\n"
        "The family manifest declares A320, A319/A321 and a32x-common dependencies.\n"
        "Nothing has been automatically linked or enabled by this builder.\n"
        "ROLLBACK: Close MSFS and disable/remove this overlay. Originals are untouched.\n"
        "Disable before updating Fenix; rebuild for the installed version.\n\n"
        "STATUS: File structure/format checks only. Simulator loading, visual\n"
        "integrity and VRAM savings remain untested for these aggressive profiles.\n"
        "Earlier conservative screenshots and memory measurements do not apply.\n"
        "Original assets: Fenix Simulations. Local personal-use overlay.\n", encoding="utf-8")
    (staging / "INCOMPLETE.txt").unlink()
    layout = [base.ktx.file_entry(staging, p) for p in sorted(staging.rglob("*")) if p.is_file()]
    base.write_json(staging / "layout.json", {"content": layout})
    original_manifest = inventory["packages"]["fnx-aircraft-320"]["manifest"]
    manifest = {"dependencies": [{"name": name, "package_version": inventory["source_version"]} for name in inventory["packages"]],
                "content_type": "MISC", "title": f"riusson - Fenix A32X AGGRESSIVE ALL TEXTURES {profile.upper()}",
                "manufacturer": "Airbus", "creator": "riusson; original texture assets by Fenix Simulations",
                "package_version": "1.0.0", "minimum_game_version": original_manifest["minimum_game_version"],
                "minimum_compatibility_version": original_manifest.get("minimum_compatibility_version", ""),
                "export_type": "Community", "builder": "Microsoft Flight Simulator 2024",
                "package_order_hint": "CUSTOM_SIMOBJECTS_PATCH", "total_package_size": str(sum(r["size"] for r in layout))}
    base.write_json(staging / "manifest.json", manifest)
    try:
        verify(source, staging, inventory, io, tool_hash)
        base.check_snapshot(source, inventory, io)
    except Exception:
        (staging / "INCOMPLETE.txt").write_text("Validation failed; not installable.\n", encoding="utf-8")
        raise
    staging.rename(output)
    return {k: v for k, v in report.items() if k not in {"textures", "decisions", "source_packages"}} | {
        "package": str(output), "complete_package_bytes": sum(p.stat().st_size for p in output.rglob("*") if p.is_file())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["plan", "build", "verify"])
    parser.add_argument("--source", type=Path, default=base.DEFAULT_SOURCE)
    parser.add_argument("--inventory", type=Path, default=INVENTORY)
    parser.add_argument("--output", type=Path, default=OUTPUT)
    parser.add_argument("--texconv", type=Path, default=TEXCONV)
    parser.add_argument("--profile", choices=[*CAPS, "all"], default="all")
    parser.add_argument("--io-mib-per-second", type=float, default=32)
    parser.add_argument("--source-hashes", action="store_true")
    args = parser.parse_args()
    source, output = args.source.resolve(), base.separate(args.source, args.output)
    inventory, io = base.read_json(args.inventory.resolve()), base.IO(args.io_mib_per_second)
    profiles = list(CAPS) if args.profile == "all" else [args.profile]
    base.check_snapshot(source, inventory, io, full=args.source_hashes)
    if args.command == "plan":
        print(json.dumps([{ "profile": p, "cap": CAPS[p], "methods": dict(collections.Counter(d["method"] for d in plan(inventory, CAPS[p])))} for p in profiles], indent=2))
        return
    texconv = args.texconv.resolve()
    require(texconv.is_file(), "Supply Microsoft's official texconv.exe with --texconv")
    if args.command == "build":
        require(not output.exists(), f"Output exists; refusing to overwrite: {output}")
        work = output.parent / "conversion-work"
        require(not work.exists(), f"Conversion work exists: {work}")
        reports = [build(source, output / f"riusson-fenix-a32x-aggressive-{p}", inventory, p, texconv, work, io) for p in profiles]
        base.write_json(output / "summary.json", reports)
    else:
        tool_hash = hashlib.sha256(texconv.read_bytes()).hexdigest()
        for profile in profiles:
            verify(source, output / f"riusson-fenix-a32x-aggressive-{profile}", inventory, io, tool_hash)
        base.check_snapshot(source, inventory, io)
        base.write_json(output.parent / "verification.json", {"structural_validation": "pass", "profiles": profiles,
            "source_hash_validation": "pass" if args.source_hashes else "not requested", "simulator_validation": "pending"})


if __name__ == "__main__":
    main()
