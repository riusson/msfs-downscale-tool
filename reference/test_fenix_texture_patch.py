"""Regression tests using tiny synthetic KTX2 fixtures, never installed aircraft."""
import copy
import hashlib
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest import mock

import build_fenix_texture_patch as fnx


def fixture_ktx(path, width=64, height=64, mips=None, fmt=133):
    count = mips if mips is not None else max(width, height).bit_length()
    dfd = struct.pack("<I", 28) + bytes(24)
    value = b"ASOBO_flags\0fixture"
    kvd = struct.pack("<I", len(value)) + value
    kvd += bytes(-len(kvd) % 4)
    dfd_offset = 80 + count * 24
    kvd_offset = dfd_offset + len(dfd)
    payload = bytearray(kvd_offset + len(kvd))
    payload[dfd_offset:kvd_offset] = dfd
    payload[kvd_offset:] = kvd
    levels = [None] * count
    for index in reversed(range(count)):
        size = ((max(1, width >> index) + 3) // 4) * ((max(1, height >> index) + 3) // 4) * 8
        payload.extend(bytes(-len(payload) % 8))
        levels[index] = (len(payload), size, size)
        payload.extend(bytes([index + 1]) * size)
    values = [fnx.ktx.MAGIC, fmt, 1, width, height, 0, 0, 1, count, 0,
              dfd_offset, len(dfd), kvd_offset, len(kvd), 0, 0]
    payload[:80] = fnx.ktx.HEADER.pack(*values)
    for index, level in enumerate(levels):
        fnx.ktx.LEVEL.pack_into(payload, 80 + index * 24, *level)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload)
    Path(str(path) + ".json").write_text('{"Version":2,"Flags":["FL_BITMAP_COMPRESSION","FL_BITMAP_MIPMAP"]}', encoding="utf-8")


class FenixTests(unittest.TestCase):
    def setUp(self):
        fixture_root = (Path(__file__).resolve().parents[1] / "tmp").resolve()
        fixture_root.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="fenix-texture-test-", dir=fixture_root)
        # Validate the absolute target before TemporaryDirectory recursively cleans it.
        assert Path(self.temp.name).resolve().is_relative_to(fixture_root)
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.source = self.root / "source"
        self.rules = fnx.rules_load(fnx.DEFAULT_RULES)
        self.rules["profiles"] = {"quality-4k": 32, "balanced-2k": 16, "performance-1k": 8, "performance-512": 4}
        self.io = fnx.IO(100000)
        self.package = self.rules["packages"][-1]
        self.relative = "SimObjects/Airplanes/FNX_32X/attachments/fnx/Assets/texture.vc/A32X_CARPET_ALBD.PNG.KTX2"
        self.texture = self.source / self.package / self.relative
        for package in self.rules["packages"]:
            root = self.source / package
            root.mkdir(parents=True)
            fnx.write_json(root / "manifest.json", {"package_version": self.rules["source_version"],
                "builder": "Microsoft Flight Simulator 2024", "minimum_game_version": "1.9.20"})
        fixture_ktx(self.texture)
        self.model = self.source / self.package / "model.gltf"
        self.doc = {"images": [{"uri": self.relative}], "textures": [{"source": 0}],
                    "materials": [{"name": "Carpet", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]}
        fnx.write_json(self.model, self.doc)
        self.layouts()

    def layouts(self):
        for package in self.rules["packages"]:
            root = self.source / package
            fnx.write_json(root / "layout.json", {"content": [fnx.ktx.file_entry(root, p)
                for p in sorted(root.rglob("*")) if p.is_file() and p.name not in {"manifest.json", "layout.json"}]})

    def scan(self):
        return fnx.scan(self.source, self.rules, self.io)

    def decision(self, inventory):
        return fnx.decisions(inventory, self.rules, "balanced-2k")[0]

    def test_three_profiles_and_source_integrity(self):
        inventory = self.scan()
        before = self.texture.read_bytes()
        for profile in self.rules["profiles"]:
            output = self.root / profile
            fnx.build(self.source, output, inventory, self.rules, profile, self.io)
            fnx.verify(self.source, output, inventory, self.rules, self.io)
            self.assertLess((output / self.relative).stat().st_size, len(before))
        fnx.check_snapshot(self.source, inventory, self.io, full=True)
        self.assertEqual(before, self.texture.read_bytes())

    def test_rectangular_mips_and_no_upscale(self):
        fixture_ktx(self.texture, width=64, height=16)
        self.layouts()
        inventory = self.scan()
        decision = self.decision(inventory)
        self.assertEqual((decision["output_width"], decision["output_height"]), (16, 4))
        self.rules["profiles"]["balanced-2k"] = 128
        self.assertEqual(self.decision(inventory)["action"], "retain")

    def test_missing_smaller_mip_retains_source(self):
        fixture_ktx(self.texture, mips=1)
        self.layouts()
        decision = self.decision(self.scan())
        self.assertEqual(decision["action"], "retain")
        self.assertIn("No existing mip", decision["reason"])

    def test_protection_precedes_allowlist(self):
        inventory = self.scan()
        self.rules["protected_family_pattern"] += "|CARPET"
        self.assertEqual(self.decision(inventory)["category"], "protected")

    def test_transparent_and_emissive_material_family_protection(self):
        for change in ({"alphaMode": "BLEND"}, {"emissiveTexture": {"index": 0}},
                       {"extensions": {"ASOBO_material_glass": {}}}):
            doc = copy.deepcopy(self.doc)
            doc["materials"][0].update(change)
            fnx.write_json(self.model, doc)
            self.layouts()
            self.assertEqual(self.decision(self.scan())["category"], "protected")

    def test_emissive_sibling_protects_other_channels(self):
        sibling = self.texture.with_name("A32X_CARPET_EMIS.PNG.KTX2")
        fixture_ktx(sibling)
        self.layouts()
        decisions = fnx.decisions(self.scan(), self.rules, "balanced-2k")
        self.assertTrue(all(d["category"] == "protected" for d in decisions))

    def test_unknown_material_usage_is_retained(self):
        fnx.write_json(self.model, {})
        self.layouts()
        self.assertEqual(self.decision(self.scan())["action"], "retain")

    def test_glb_material_references(self):
        data = json.dumps(self.doc).encode()
        data += b" " * (-len(data) % 4)
        glb = self.model.with_suffix(".glb")
        glb.write_bytes(struct.pack("<4sII", b"glTF", 2, 20 + len(data)) + struct.pack("<I4s", len(data), b"JSON") + data)
        self.model.unlink()
        self.layouts()
        self.assertEqual(self.decision(self.scan())["action"], "reduce")

    def test_native_msfs_texture_dds_extension_with_ktx2_uri(self):
        self.doc["textures"] = [{"extensions": {"MSFT_texture_dds": {"source": 0}}}]
        fnx.write_json(self.model, self.doc)
        self.layouts()
        self.assertEqual(self.decision(self.scan())["action"], "reduce")
        self.doc["materials"][0]["alphaMode"] = "BLEND"
        fnx.write_json(self.model, self.doc)
        self.layouts()
        self.assertEqual(self.decision(self.scan())["category"], "protected")

    def test_unsupported_format_is_retained(self):
        fixture_ktx(self.texture, fmt=131)
        self.layouts()
        self.assertIn("Unsupported", self.decision(self.scan())["reason"])

    def test_malformed_header_and_mip_extent_fail(self):
        self.texture.write_bytes(b"bad")
        self.layouts()
        with self.assertRaisesRegex(ValueError, "Truncated"):
            self.scan()
        fixture_ktx(self.texture)
        data = bytearray(self.texture.read_bytes())
        struct.pack_into("<Q", data, 80, len(data) + 8)
        self.texture.write_bytes(data)
        self.layouts()
        with self.assertRaises(ValueError):
            self.scan()

    def test_safe_paths_and_separate_roots(self):
        for path in ("../escape", "/absolute", "C:/absolute", "a\\..\\escape"):
            with self.assertRaises(ValueError):
                fnx.safe_path(self.source, path)
        for path in (self.source, self.source / "pack", self.root):
            with self.assertRaises(ValueError):
                fnx.separate(self.source, path)

    def test_duplicate_virtual_texture_path_fails(self):
        fixture_ktx(self.source / self.rules["packages"][0] / self.relative)
        self.layouts()
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            self.scan()

    def test_source_update_and_same_signature_hash_tamper(self):
        inventory = self.scan()
        original = self.texture.stat()
        data = bytearray(self.texture.read_bytes()); data[-1] ^= 1
        self.texture.write_bytes(data)
        os.utime(self.texture, ns=(original.st_atime_ns, original.st_mtime_ns))
        with self.assertRaisesRegex(ValueError, "Source hash changed"):
            fnx.check_snapshot(self.source, inventory, self.io, full=True)

    def test_build_refuses_existing_output(self):
        inventory = self.scan()
        output = self.root / "existing"
        output.mkdir()
        with self.assertRaisesRegex(ValueError, "Output exists"):
            fnx.build(self.source, output, inventory, self.rules, "balanced-2k", self.io)

    def test_failed_verification_never_publishes_pack(self):
        inventory = self.scan()
        output = self.root / "failed-pack"
        with mock.patch.object(fnx, "verify", side_effect=ValueError("Injected verification failure")):
            with self.assertRaisesRegex(ValueError, "Injected"):
                fnx.build(self.source, output, inventory, self.rules, "balanced-2k", self.io)
        self.assertFalse(output.exists())
        self.assertTrue((self.root / "failed-pack.incomplete/INCOMPLETE.txt").is_file())

    def test_overlay_corruption_and_unexpected_files_fail(self):
        inventory = self.scan()
        output = self.root / "pack"
        fnx.build(self.source, output, inventory, self.rules, "balanced-2k", self.io)
        extra = output / "aircraft.cfg"
        extra.write_text("unexpected", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Unexpected overlay"):
            fnx.verify(self.source, output, inventory, self.rules, self.io)
        extra.unlink()
        target = output / self.relative
        data = bytearray(target.read_bytes()); data[-1] ^= 1; target.write_bytes(data)
        with self.assertRaisesRegex(ValueError, "payload changed"):
            fnx.verify(self.source, output, inventory, self.rules, self.io)

    def test_version_mismatch_fails(self):
        self.rules["source_version"] = "0.0.0"
        with self.assertRaisesRegex(ValueError, "Source version mismatch"):
            self.scan()

    def test_layout_size_mismatch_fails(self):
        self.texture.write_bytes(self.texture.read_bytes() + b"extra")
        with self.assertRaisesRegex(ValueError, "wrong size"):
            self.scan()


if __name__ == "__main__":
    unittest.main()
