"""Inventory and build inactive, reversible MSFS 2024 Fenix KTX2 overlays.

Standard library only. Source packages are opened read-only. Existing compressed
mips are retained through the A350 reader/writer; no resampling or re-encoding.
"""
from __future__ import annotations

import argparse
import collections
import csv
import hashlib
import json
import posixpath
import re
import struct
import time
from pathlib import Path, PurePosixPath
from urllib.parse import unquote

import build_a350_texture_patch as ktx

DEFAULT_SOURCE = Path(__file__).resolve().parents[1] / "addons/aircraft/Airliner/Airbus/a320"
DEFAULT_RULES = Path(__file__).with_name("fenix_texture_rules.json")
FORMATS = {133: "BC1_RGBA_UNORM", 137: "BC3_UNORM", 139: "BC4_UNORM",
           142: "BC5_SNORM", 145: "BC7_UNORM"}
CHANNEL = re.compile(r"^(.+?)_(ALBD|ALBEDO|COMP|NORM|AO|EMIS|EMV)\.PNG\.KTX2$", re.I)
STATUS = "awaiting simulator validation"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def safe_path(root, relative):
    require(isinstance(relative, str) and bool(relative), "Empty package path")
    require("\\" not in relative and ":" not in relative, f"Unsafe path: {relative}")
    parts = PurePosixPath(relative)
    require(not parts.is_absolute() and ".." not in parts.parts, f"Unsafe path: {relative}")
    resolved = root.joinpath(*parts.parts).resolve()
    require(resolved.is_relative_to(root.resolve()), f"Path escapes root: {relative}")
    return resolved


def separate(source, output):
    source, output = source.resolve(), output.resolve()
    require(not output.is_relative_to(source) and not source.is_relative_to(output),
            "Source and output roots must be separate")
    return output


def signature(path):
    s = path.stat()
    return {"size": s.st_size, "mtime_ns": s.st_mtime_ns}


class IO:
    def __init__(self, mib_per_second=16):
        require(mib_per_second > 0, "I/O limit must be positive")
        self.rate = mib_per_second * 2**20
        self.last_progress = time.monotonic()
        self.bytes = 0

    def account(self, size, start):
        time.sleep(max(0, size / self.rate - (time.monotonic() - start)))
        self.bytes += size
        if time.monotonic() - self.last_progress > 25:
            print(f"Read-only source work: {self.bytes / 2**20:.0f} MiB processed", flush=True)
            self.last_progress = time.monotonic()

    def digest(self, path):
        before = signature(path)
        h = hashlib.sha256()
        with path.open("rb") as stream:
            while True:
                start = time.monotonic()
                block = stream.read(2**20)
                if not block:
                    break
                h.update(block)
                self.account(len(block), start)
        require(signature(path) == before, f"Source changed while reading: {path}")
        return h.hexdigest()


def family(name):
    match = CHANNEL.match(name)
    return match.group(1).upper() if match else name.upper()


def rules_load(path):
    rules = read_json(path)
    require(rules.get("schema_version") == 1, "Unsupported rules schema")
    require(len(set(rules["packages"])) == len(rules["packages"]), "Duplicate packages")
    for name in rules["packages"]:
        require(re.fullmatch(r"fnx-aircraft-[a-z0-9-]+", name), "Unsafe package name")
    for cap in rules["profiles"].values():
        require(isinstance(cap, int) and cap >= 4 and cap & (cap - 1) == 0, "Invalid profile cap")
    for key in ("protected_family_pattern", "protected_path_pattern", "sensitive_material_pattern"):
        re.compile(rules[key], re.I)
    for rule in rules["allow"]:
        re.compile(rule["path_pattern"], re.I)
        re.compile(rule["family_pattern"], re.I)
    return rules


def texture_indices(value):
    """Visit core glTF and extension texture-info objects, not unrelated indices."""
    if isinstance(value, dict):
        for key, item in value.items():
            if "texture" in key.lower() and isinstance(item, dict) and "index" in item:
                yield item["index"]
            yield from texture_indices(item)
    elif isinstance(value, list):
        for item in value:
            yield from texture_indices(item)


def gltf_document(path):
    if path.suffix.lower() != ".glb":
        return read_json(path)
    with path.open("rb") as stream:
        magic, version, length = struct.unpack("<4sII", stream.read(12))
        require(magic == b"glTF" and version == 2 and length == path.stat().st_size,
                f"Invalid GLB: {path}")
        size, kind = struct.unpack("<I4s", stream.read(8))
        require(kind == b"JSON" and size <= length - 20, f"Invalid GLB JSON: {path}")
        return json.loads(stream.read(size).decode("utf-8").rstrip("\0 \t\r\n"))


def references(source, rules):
    """Aggregate by family so livery overrides inherit base material protections."""
    usage = collections.defaultdict(list)
    fallbacks, variants = [], []
    for package in rules["packages"]:
        root = source / package
        for path in sorted(root.rglob("*")):
            if not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            if path.suffix.lower() in {".gltf", ".glb"}:
                doc = gltf_document(path)
                images, textures = doc.get("images", []), doc.get("textures", [])
                for material in doc.get("materials", []):
                    mode = material.get("alphaMode", "OPAQUE")
                    sensitive = (mode != "OPAQUE" or "emissiveTexture" in material
                                 or re.search(rules["sensitive_material_pattern"],
                                              material.get("name", ""), re.I) is not None
                                 or any(re.search(r"glass|decal|parallax|invisible|environment_occluder", key, re.I)
                                        for key in material.get("extensions", {})))
                    for index in sorted(set(texture_indices(material))):
                        require(isinstance(index, int) and 0 <= index < len(textures),
                                f"Invalid material texture index: {path}")
                        texture = textures[index]
                        image_index = texture.get("source")
                        if image_index is None:
                            # Native MSFS 2024 glTF retains this extension name even
                            # when the converted image URI points to KTX2, not DDS.
                            for extension in ("MSFT_texture_dds", "KHR_texture_basisu"):
                                image_index = texture.get("extensions", {}).get(extension, {}).get("source")
                                if image_index is not None:
                                    break
                        if image_index is None:
                            continue
                        require(isinstance(image_index, int) and 0 <= image_index < len(images),
                                f"Invalid material image index: {path}")
                        uri = unquote(images[image_index].get("uri", "")).replace("\\", "/")
                        if not uri or uri.startswith("data:"):
                            continue
                        name = PurePosixPath(uri).name
                        usage[family(name)].append({"package": package, "model": rel,
                            "material": material.get("name", ""), "alpha_mode": mode,
                            "sensitive": bool(sensitive), "image_uri": uri,
                            "virtual_path": posixpath.normpath(posixpath.join(posixpath.dirname(rel), uri))})
            elif path.name.lower() == "texture.cfg":
                text = path.read_text(encoding="utf-8-sig", errors="replace")
                entries = []
                for order, target in re.findall(r"^\s*fallback\.(\d+)\s*=\s*([^;\r\n]+)", text, re.I | re.M):
                    target = target.strip().replace("\\", "/")
                    entries.append({"order": int(order), "target": target,
                        "virtual_directory": posixpath.normpath(posixpath.join(posixpath.dirname(rel), target))})
                fallbacks.append({"package": package, "path": rel,
                                  "entries": sorted(entries, key=lambda x: x["order"])})
            elif path.name.lower() in {"aircraft.cfg", "attachment.cfg", "sim.cfg"}:
                variants.append({"package": package, "path": rel,
                    "text": path.read_text(encoding="utf-8-sig", errors="replace")})
    return dict(usage), fallbacks, variants


def classify(row, rules, usage, emissive_families):
    path, fam = row["path"], row["family"]
    if re.search(rules["protected_path_pattern"], path, re.I):
        return "protected", "Protected effects, material library, decals or detail path"
    if re.search(rules["protected_family_pattern"], fam, re.I) or fam in emissive_families:
        return "protected", "Protected text, lighting, glass, controls or mixed material family"
    refs = usage.get(fam, [])
    if any(ref["sensitive"] for ref in refs):
        return "protected", "Material family has transparent, emissive or sensitive glTF usage"
    for rule in rules["allow"]:
        if re.search(rule["path_pattern"], path, re.I) and re.fullmatch(rule["family_pattern"], fam, re.I):
            if not refs:
                return "unclassified", "No glTF material evidence; original retained"
            return rule["category"], "Allowlisted surface with opaque glTF usage; visual validation pending"
    return "unclassified", "Outside the explicit surface allowlist; original retained"


def decisions(inventory, rules, profile):
    cap = rules["profiles"][profile]
    usage = inventory["material_usage"]
    emissive = {r["family"] for r in inventory["textures"]
                if re.search(r"_(EMIS|EMV)\.PNG\.KTX2$", r["path"], re.I)}
    result = []
    for row in inventory["textures"]:
        category, reason = classify(row, rules, usage, emissive)
        drop = 0
        action = "retain"
        if not row["supported"]:
            reason = row["unsupported_reason"]
        elif category not in {"protected", "unclassified"}:
            while max(max(1, row["width"] >> drop), max(1, row["height"] >> drop)) > cap:
                drop += 1
            if drop >= row["mip_count"]:
                reason, drop = "No existing mip within the cap; original retained", 0
            elif drop:
                action, reason = "reduce", "Retain original compressed mip chain from selected level"
            else:
                reason = "Already within profile cap"
        result.append({"package": row["package"], "path": row["path"], "category": category,
                       "action": action, "reason": reason, "dropped_mips": drop,
                       "output_width": max(1, row["width"] >> drop),
                       "output_height": max(1, row["height"] >> drop)})
    return result


def summary(inventory, rules, profile):
    plan = decisions(inventory, rules, profile)
    lookup = {(r["package"], r["path"]): r for r in inventory["textures"]}
    changed = [p for p in plan if p["action"] == "reduce"]
    return {"profile": profile, "cap": rules["profiles"][profile], "changed_textures": len(changed),
        "retained_textures": len(plan) - len(changed),
        "source_bytes_for_replaced_textures": sum(lookup[p["package"], p["path"]]["size"] for p in changed),
        "estimated_retained_payload_bytes": sum(sum(lookup[p["package"], p["path"]]["mip_bytes"][p["dropped_mips"]:]) for p in changed),
        "decisions": plan}


def scan(source, rules, io):
    packages, anchors, rows, ancillary = {}, [], [], []
    virtual_paths = set()
    for package in rules["packages"]:
        root = safe_path(source, package)
        manifest = read_json(root / "manifest.json")
        require(manifest.get("package_version") == rules["source_version"], f"Source version mismatch: {package}")
        require(manifest.get("builder") == "Microsoft Flight Simulator 2024", "Requires native MSFS 2024 packages")
        entries = read_json(root / "layout.json")["content"]
        layout = {entry["path"].casefold(): entry for entry in entries}
        require(len(layout) == len(entries), f"Duplicate layout paths: {package}")
        for entry in entries:
            safe_path(root, entry["path"])
        packages[package] = {"manifest": manifest, "manifest_sha256": io.digest(root / "manifest.json"),
                             "layout_sha256": io.digest(root / "layout.json")}
        for path in sorted(root.rglob("*")):
            if not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            safe_path(root, rel)
            suffix = path.suffix.lower()
            if suffix == ".ktx2":
                require(rel.casefold() not in virtual_paths, f"Conflicting virtual texture path: {rel}")
                virtual_paths.add(rel.casefold())
                require(rel.casefold() in layout and layout[rel.casefold()]["size"] == path.stat().st_size,
                        f"Source layout missing or wrong size: {path}")
                sidecar = Path(str(path) + ".json")
                require(sidecar.is_file(), f"Missing texture sidecar: {path}")
                require((rel + ".json").casefold() in layout and
                        layout[(rel + ".json").casefold()]["size"] == sidecar.stat().st_size,
                        f"Sidecar layout mismatch: {sidecar}")
                with path.open("rb") as stream:
                    header = stream.read(80)
                require(len(header) == 80, f"Truncated KTX2: {path}")
                v = list(ktx.HEADER.unpack(header))
                require(v[0] == ktx.MAGIC and v[3] > 0 and v[4] > 0, f"Invalid KTX2 header: {path}")
                supported = (v[1] in ktx.BLOCK_BYTES and (v[5], v[6], v[7], v[9], v[14], v[15]) == (0, 0, 1, 0, 0, 0))
                levels = ktx.read_ktx(path)[1] if supported else []
                row = {"package": package, "path": rel, "family": family(path.name), **signature(path),
                    "sha256": io.digest(path), "width": v[3], "height": v[4], "vk_format": v[1],
                    "format": FORMATS.get(v[1], f"Vulkan_{v[1]}"), "mip_count": v[8],
                    "depth": v[5], "layers": v[6], "faces": v[7], "supercompression": v[9],
                    "mip_bytes": [level[1] for level in levels], "supported": supported,
                    "unsupported_reason": "Unsupported format/topology; original retained" if not supported else None,
                    "metadata": read_json(sidecar), "metadata_signature": signature(sidecar),
                    "metadata_sha256": io.digest(sidecar)}
                rows.append(row)
            elif suffix in {".gltf", ".glb", ".cfg", ".xml"} or path.name.lower() in {"manifest.json", "layout.json"}:
                anchors.append({"package": package, "path": rel, **signature(path), "sha256": io.digest(path)})
            elif suffix in {".png", ".jpg", ".jpeg", ".svg", ".dds"}:
                ancillary.append({"package": package, "path": rel, **signature(path), "sha256": io.digest(path),
                                  "action": "retain", "reason": "Non-KTX2 asset; outside this pipeline"})
    usage, fallbacks, variants = references(source, rules)
    inventory = {"schema_version": 1, "source_root": str(source), "source_version": rules["source_version"],
        "packages": packages, "anchors": anchors, "textures": rows, "ancillary_assets": ancillary,
        "material_usage": usage, "texture_fallbacks": fallbacks, "variant_configs": variants,
        "rules": rules, "status": STATUS, "source_texture_bytes": sum(r["size"] for r in rows)}
    # A source update during inventory must not create a mixed snapshot.
    check_snapshot(source, inventory, io, full=False)
    return inventory


def check_snapshot(source, inventory, io, full=False):
    require(source == Path(inventory["source_root"]).resolve(), "Inventory belongs to a different source root")
    actual = {(package, p.relative_to(source / package).as_posix())
              for package in inventory["packages"] for p in (source / package).rglob("*")
              if p.is_file() and p.suffix.lower() == ".ktx2"}
    expected = {(r["package"], r["path"]) for r in inventory["textures"]}
    require(actual == expected, "Source texture file set changed")
    for row in inventory["textures"] + inventory["anchors"] + inventory["ancillary_assets"]:
        path = safe_path(safe_path(source, row["package"]), row["path"])
        require(signature(path) == {key: row[key] for key in ("size", "mtime_ns")}, f"Source signature changed: {path}")
        if full or path.name.lower() in {"manifest.json", "layout.json"}:
            require(io.digest(path) == row["sha256"], f"Source hash changed: {path}")
        if row in inventory["textures"]:
            meta = Path(str(path) + ".json")
            require(signature(meta) == row["metadata_signature"], f"Source sidecar changed: {meta}")
            if full:
                require(io.digest(meta) == row["metadata_sha256"], f"Source sidecar hash changed: {meta}")


def export_inventory(inventory, rules, output):
    write_json(output / "inventory.json", inventory)
    balanced = {(d["package"], d["path"]): d for d in decisions(inventory, rules, "balanced-2k")}
    fields = ["package", "path", "family", "width", "height", "format", "vk_format", "mip_count", "size", "sha256",
              "category", "action", "reason", "output_width", "output_height", "dropped_mips"]
    with (output / "inventory.csv").open("w", newline="", encoding="utf-8-sig") as stream:
        writer = csv.DictWriter(stream, fieldnames=fields, extrasaction="ignore")
        writer.writeheader()
        for row in inventory["textures"]:
            writer.writerow({**row, **balanced[row["package"], row["path"]]})
    for profile in rules["profiles"]:
        write_json(output / f"plan-{profile}.json", summary(inventory, rules, profile))
    export_validation_templates(inventory, rules, output)


def export_validation_templates(inventory, rules, output):
    variants = set()
    for row in inventory["variant_configs"]:
        match = re.search(r"/Function_Exterior_A(319|320|321)_(CFM|IAE)_(SL|WF)/", row["path"], re.I)
        if match:
            variants.add(tuple(part.upper() for part in match.groups()))
    variants = sorted(variants)
    checks = ["vfs_replacement", "day_cockpit", "night_lighting", "glass_reflections",
              "cabin_signs", "exterior_markings", "gear_doors", "engine_animation",
              "distant_mips", "standard_hd_paths", "external_livery", "rollback"]
    with (output / "validation-matrix.csv").open("w", encoding="utf-8-sig", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["profile", "aircraft", "engine", "wing", *checks, "status", "notes"])
        for profile in rules["profiles"]:
            for aircraft, engine, wing in variants:
                writer.writerow([profile, f"A{aircraft}", engine, wing, *([""] * len(checks)), "pending", ""])
    with (output / "benchmark-template.csv").open("w", encoding="utf-8-sig", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["profile", "aircraft", "engine", "wing", "view", "repeat", "airport", "date_time",
            "weather", "traffic", "cabin_config", "aircraft_state", "graphics_settings", "camera",
            "gpu_memory_mb", "gpu_budget_mb", "loading_seconds", "median_frame_ms", "p95_frame_ms", "stutters", "notes"])
        for profile in ["stock", *rules["profiles"]]:
            for aircraft, engine, wing in variants:
                for view in ("cockpit", "exterior"):
                    for repeat in range(1, 4):
                        writer.writerow([profile, f"A{aircraft}", engine, wing, view, repeat, *([""] * 15)])
    write_json(output / "validation-checklist.json", {
        "status": "pending - not tested in simulator", "aircraft_engine_wing_combinations": variants,
        "cabin_attachments": sorted({part for row in inventory["anchors"] for part in row["path"].split("/")
                                     if part.startswith("Part_Interior_Cabin_")}),
        "hd_texture_directories": sorted({row["path"].rsplit("/", 1)[0] for row in inventory["textures"] if "/texture.HD/" in row["path"]}),
        "checks": checks, "profiles": list(rules["profiles"]),
        "performance_acceptance": "Compare three warmed samples per condition with stock variability; investigate regressions.",
        "activation": "Close MSFS before enabling, switching or disabling an overlay."})


def verify_payload(source, target, drop):
    a, old, dfd_a, kvd_a = ktx.read_ktx(source)
    b, new, dfd_b, kvd_b = ktx.read_ktx(target)
    require(b[3:5] == [max(1, a[3] >> drop), max(1, a[4] >> drop)], "Wrong output dimensions")
    require(a[1:3] == b[1:3] and a[5:8] == b[5:8] and a[9] == b[9], "Format/topology changed")
    require(dfd_a == dfd_b and kvd_a == kvd_b, "KTX2 metadata changed")
    require(len(new) == len(old) - drop, "Wrong mip count")
    with source.open("rb") as src, target.open("rb") as dst:
        for before, after in zip(old[drop:], new, strict=True):
            require(before[1:] == after[1:], "Mip byte counts changed")
            src.seek(before[0]); dst.seek(after[0])
            require(src.read(before[1]) == dst.read(after[1]), "Compressed mip payload changed")


def verify(source, output, inventory, rules, io):
    report = read_json(output / "build-report.json")
    require(report["rules"] == rules, "Build rules differ from selected rules")
    require(report["source_packages"] == inventory["packages"], "Source fingerprint mismatch")
    expected = {(d["package"], d["path"]): d for d in decisions(inventory, rules, report["profile"]) if d["action"] == "reduce"}
    records = report["textures"]
    require(report["decisions"] == decisions(inventory, rules, report["profile"]), "Build decision report changed")
    require(len(records) == len(expected) and {(r["package"], r["path"]) for r in records} == set(expected),
            "Overlay contains unexpected, missing or protected textures")
    source_rows = {(r["package"], r["path"]): r for r in inventory["textures"]}
    allowed = {"README.txt", "build-report.json"}
    for row in records:
        decision = expected[row["package"], row["path"]]
        require(row["dropped_mips"] == decision["dropped_mips"], "Wrong mip selection")
        original = source_rows[row["package"], row["path"]]
        require(row["source_sha256"] == original["sha256"], "Source record hash mismatch")
        require(row["source_bytes"] == original["size"], "Source size record mismatch")
        src = safe_path(safe_path(source, row["package"]), row["path"])
        dst = safe_path(output, row["path"])
        verify_payload(src, dst, row["dropped_mips"])
        require(max(ktx.read_ktx(dst)[0][3:5]) <= rules["profiles"][report["profile"]], "Output exceeds cap")
        require(dst.stat().st_size == row["output_bytes"] and io.digest(dst) == row["output_sha256"], "Output size/hash changed")
        meta = safe_path(output, row["path"] + ".json")
        require(meta.read_bytes() == Path(str(src) + ".json").read_bytes(), "Sidecar changed")
        require(io.digest(meta) == original["metadata_sha256"], "Sidecar hash mismatch")
        allowed.update({row["path"], row["path"] + ".json"})
    layout = read_json(output / "layout.json")["content"]
    paths = [entry["path"] for entry in layout]
    require(len({p.casefold() for p in paths}) == len(paths) and set(paths) == allowed, "Incorrect overlay layout")
    actual = {p.relative_to(output).as_posix() for p in output.rglob("*") if p.is_file()}
    require(actual == allowed | {"manifest.json", "layout.json"}, "Unexpected overlay files")
    for entry in layout:
        require(ktx.file_entry(output, safe_path(output, entry["path"])) == entry, "Layout size/date mismatch")
    manifest = read_json(output / "manifest.json")
    require(manifest["package_order_hint"] == "CUSTOM_SIMOBJECTS_PATCH", "Incorrect package priority")
    require(manifest["total_package_size"] == str(sum(entry["size"] for entry in layout)), "Incorrect total package size")
    require({d["name"] for d in manifest["dependencies"]} == set(inventory["packages"]), "Missing base dependencies")
    require(report["output_bytes_for_replaced_textures"] == sum(r["output_bytes"] for r in records), "Report output total mismatch")
    require(report["source_bytes_for_replaced_textures"] == sum(r["source_bytes"] for r in records), "Report source total mismatch")
    require(report["texture_bytes_removed"] == report["source_bytes_for_replaced_textures"] - report["output_bytes_for_replaced_textures"], "Report savings mismatch")
    print(f"PASS {report['profile']}: {len(records)} textures; payloads, metadata, rules and layout verified", flush=True)


def build(source, output, inventory, rules, profile, io):
    output = separate(source, output)
    require(not output.exists(), f"Output exists; refusing to overwrite: {output}")
    staging = output.with_name(output.name + ".incomplete")
    require(not staging.exists(), f"Incomplete output exists; inspect before retrying: {staging}")
    selected = [d for d in decisions(inventory, rules, profile) if d["action"] == "reduce"]
    require(selected, f"No eligible textures for {profile}")
    staging.mkdir(parents=True)
    (staging / "INCOMPLETE.txt").write_text("Not installable. Build has not passed verification.\n", encoding="utf-8")
    lookup = {(r["package"], r["path"]): r for r in inventory["textures"]}
    records = []
    for decision in selected:
        row = lookup[decision["package"], decision["path"]]
        src = safe_path(safe_path(source, row["package"]), row["path"])
        dst = safe_path(staging, row["path"])
        start = time.monotonic()
        drop, digest, size = ktx.trim_mips(src, dst, rules["profiles"][profile])
        io.account(size, start)
        meta = Path(str(src) + ".json").read_bytes()
        require(hashlib.sha256(meta).hexdigest() == row["metadata_sha256"], "Source metadata changed")
        Path(str(dst) + ".json").write_bytes(meta)
        records.append({"package": row["package"], "path": row["path"], "source_bytes": row["size"],
            "source_sha256": row["sha256"], "dropped_mips": drop, "output_bytes": size,
            "output_sha256": digest, "metadata_sha256": row["metadata_sha256"], "category": decision["category"]})
    report = {"schema_version": 1, "profile": profile, "status": STATUS, "activation": "not activated by builder",
        "source_version": inventory["source_version"], "source_packages": inventory["packages"], "rules": rules,
        "source_texture_count": len(inventory["textures"]), "changed_texture_count": len(records),
        "source_bytes_for_replaced_textures": sum(r["source_bytes"] for r in records),
        "output_bytes_for_replaced_textures": sum(r["output_bytes"] for r in records),
        "textures": records, "decisions": decisions(inventory, rules, profile)}
    report["texture_bytes_removed"] = report["source_bytes_for_replaced_textures"] - report["output_bytes_for_replaced_textures"]
    write_json(staging / "build-report.json", report)
    (staging / "README.txt").write_text(
        f"Fenix A319 / A320 / A321 V3 {inventory['source_version']} - {profile}\n"
        f"STATUS: {STATUS}. Local personal-use build from installed Fenix assets.\n"
        "Original assets: Fenix Simulations. Source aircraft files were not modified.\n\n"
        "INSTALL (only after closing MSFS)\n"
        "Add this package folder to an Addon Linker source location, or add a link to it.\n"
        "Keep fnx-aircraft-319-321, fnx-aircraft-320 and fnx-aircraft-a32x-common enabled.\n"
        "Enable exactly ONE Fenix optimization profile. Disable other Fenix texture patches.\n"
        "Restart MSFS. Verify the effective VFS texture paths before judging performance.\n"
        "ROLLBACK: close MSFS, disable this overlay in Addon Linker, restart MSFS.\n\n"
        "This builder does not activate packs, create Community links or control MSFS.\n"
        "Controls, text, displays, glass, lights, decals and ambiguous atlases stay original.\n"
        "Eligible opaque surfaces use existing compressed mip levels; no re-encoding.\n"
        "Profile names are maximum dimensions for eligible textures, not global resolutions.\n"
        "External liveries may provide their own full-resolution textures.\n"
        "Disk/payload savings are not measured VRAM savings or guaranteed FPS gains.\n\n"
        "UPDATES: disable this pack before updating Fenix; rebuild from the new originals.\n"
        "A static overlay cannot automatically disable itself after an aircraft update.\n"
        "Check build-report.json for source fingerprints, exclusions and output checksums.\n"
        "Simulator visuals, performance and rollback remain unvalidated. Do not redistribute.\n",
        encoding="utf-8")
    # Only remove the marker created by this invocation; failed outputs retain it.
    (staging / "INCOMPLETE.txt").unlink()
    layout = [ktx.file_entry(staging, p) for p in sorted(staging.rglob("*")) if p.is_file()]
    write_json(staging / "layout.json", {"content": layout})
    manifest = {"dependencies": [{"name": name, "package_version": inventory["source_version"]}
                                  for name in rules["packages"]],
        "content_type": "MISC", "title": f"Fenix A32X {inventory['source_version']} - {profile} Textures",
        "manufacturer": "Airbus", "creator": "riusson; original assets by Fenix Simulations",
        "package_version": "1.0.0", "minimum_game_version": max((p["manifest"]["minimum_game_version"] for p in inventory["packages"].values()), key=lambda v: tuple(map(int, v.split(".")))),
        "minimum_compatibility_version": inventory["packages"][rules["packages"][0]]["manifest"].get("minimum_compatibility_version", ""),
        "export_type": "Community", "builder": "Microsoft Flight Simulator 2024",
        "package_order_hint": "CUSTOM_SIMOBJECTS_PATCH", "total_package_size": str(sum(e["size"] for e in layout))}
    write_json(staging / "manifest.json", manifest)
    try:
        verify(source, staging, inventory, rules, io)
        check_snapshot(source, inventory, io, full=False)
    except Exception:
        (staging / "INCOMPLETE.txt").write_text("Verification failed. Do not install this build.\n", encoding="utf-8")
        raise
    staging.rename(output)
    print(f"Built inactive pack: {output}", flush=True)
    return {key: value for key, value in report.items() if key not in {"textures", "decisions", "source_packages", "rules"}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["inventory", "plan", "build", "verify"])
    parser.add_argument("--source", type=Path, default=DEFAULT_SOURCE)
    parser.add_argument("--rules", type=Path, default=DEFAULT_RULES)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--inventory", type=Path, help="Existing inventory.json; inventory command can reuse unchanged source hashes")
    parser.add_argument("--profile", default="balanced-2k", choices=["quality-4k", "balanced-2k", "performance-1k", "performance-512", "all"])
    parser.add_argument("--io-mib-per-second", type=float, default=16)
    parser.add_argument("--source-hashes", action="store_true", help="Rehash all inventoried source textures and anchors")
    parser.add_argument("--report", type=Path, help="Write a new verification JSON outside the source and pack directories")
    args = parser.parse_args()
    source = args.source.resolve()
    rules = rules_load(args.rules.resolve())
    io = IO(args.io_mib_per_second)
    output = separate(source, args.output) if args.output else None
    if args.command == "inventory":
        require(output is not None and not output.exists(), "Inventory needs a new --output directory")
        if args.inventory:
            inventory = read_json(args.inventory.resolve())
            require(inventory["source_version"] == rules["source_version"] and set(inventory["packages"]) == set(rules["packages"]), "Cannot reuse inventory for different source versions/packages")
            check_snapshot(source, inventory, io, full=args.source_hashes)
            inventory["rules"] = rules
            usage, fallbacks, variants = references(source, rules)
            inventory.update(material_usage=usage, texture_fallbacks=fallbacks, variant_configs=variants,
                             snapshot_reused_from=str(args.inventory.resolve()))
        else:
            inventory = scan(source, rules, io)
        output.mkdir(parents=True)
        export_inventory(inventory, rules, output)
        print(json.dumps({"textures": len(inventory["textures"]), "source_bytes": inventory["source_texture_bytes"],
                          "inventory": str(output / "inventory.json")}), flush=True)
        return
    require(args.inventory is not None, "Supply --inventory from the inventory command")
    inventory = read_json(args.inventory.resolve())
    require(inventory["schema_version"] == 1 and inventory["rules"] == rules, "Inventory/rules mismatch; regenerate inventory")
    check_snapshot(source, inventory, io, full=args.source_hashes)
    if args.command == "plan":
        profiles = rules["profiles"] if args.profile == "all" else [args.profile]
        plans = [summary(inventory, rules, profile) for profile in profiles]
        if output:
            require(not output.exists(), "Plan output exists")
            output.mkdir(parents=True)
            for plan in plans:
                write_json(output / f"plan-{plan['profile']}.json", plan)
        print(json.dumps([{k: v for k, v in plan.items() if k != "decisions"} for plan in plans], indent=2))
    elif args.command == "build":
        require(output is not None, "Build requires --output")
        if args.profile == "all":
            require(not output.exists(), "Build root exists; refusing to overwrite")
            output.mkdir(parents=True)
            reports = [build(source, output / f"riusson-fenix-a32x-{profile}", inventory, rules, profile, io)
                       for profile in rules["profiles"]]
            write_json(output / "summary.json", reports)
        else:
            build(source, output, inventory, rules, args.profile, io)
    else:
        require(output is not None and output.is_dir(), "Verify requires the existing pack --output")
        packs = [p for p in sorted(output.iterdir()) if p.is_dir() and (p / "build-report.json").exists()] if args.profile == "all" else [output]
        require(bool(packs), "No packs to verify")
        if args.profile == "all":
            require(len(packs) == len(rules["profiles"]) and {read_json(p / "build-report.json")["profile"] for p in packs} == set(rules["profiles"]), "Missing or duplicate profile pack")
        for pack in packs:
            verify(source, pack, inventory, rules, io)
        check_snapshot(source, inventory, io, full=False)
        result = {"structural_validation": "pass", "source_hash_validation": "pass" if args.source_hashes else "not requested",
                  "simulator_validation": "pending", "packs": [str(p) for p in packs]}
        if args.report:
            report_path = separate(source, args.report)
            require(not report_path.exists(), "Verification report exists; use a new path")
            require(not any(report_path.is_relative_to(p.resolve()) for p in packs), "Verification report must stay outside package layouts")
            report_path.parent.mkdir(parents=True, exist_ok=True)
            write_json(report_path, result)
        print(json.dumps(result, indent=2), flush=True)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, struct.error, json.JSONDecodeError) as error:
        raise SystemExit(f"ERROR: {error}") from error
