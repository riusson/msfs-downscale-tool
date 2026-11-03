"""Boundary and container checks for the aggressive all-texture pipeline."""
import struct
import tempfile
import unittest
from pathlib import Path

import build_fenix_aggressive as aggressive
from test_fenix_texture_patch import fixture_ktx


class AggressiveTests(unittest.TestCase):
    def setUp(self):
        root = (Path(__file__).resolve().parents[1] / "tmp").resolve()
        root.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="fenix-aggressive-test-", dir=root)
        self.work = Path(self.temp.name).resolve()
        assert self.work.is_relative_to(root)
        self.addCleanup(self.temp.cleanup)

    def row(self, width=4096, height=4096, count=1):
        return {"package": "fnx-aircraft-a32x-common", "path": "effects/GLASS_COCKPIT_TEXT_NORM.KTX2",
                "supported": True, "width": width, "height": height, "mip_count": count}

    def test_previously_protected_text_and_effects_are_processed(self):
        result = aggressive.plan({"textures": [self.row(count=13)]}, 512)[0]
        self.assertEqual(result["method"], "existing-mips")
        self.assertEqual(result["dropped_mips"], 3)
        self.assertEqual((result["output_width"], result["output_height"]), (512, 512))

    def test_missing_mip_is_converted_instead_of_excluded(self):
        result = aggressive.plan({"textures": [self.row()]}, 512)[0]
        self.assertEqual(result["method"], "texconv-resize")
        self.assertEqual(result["output_width"], 512)

    def test_partial_chain_falls_back_to_conversion(self):
        self.assertEqual(aggressive.plan({"textures": [self.row(count=2)]}, 512)[0]["method"], "texconv-resize")

    def test_no_upscaling_or_forced_square(self):
        self.assertEqual(aggressive.target_size(256, 32, 512), (256, 32))
        self.assertEqual(aggressive.target_size(32, 2048, 512), (8, 512))
        self.assertEqual(aggressive.target_size(1048, 1048, 1024), (1024, 1024))
        self.assertEqual(aggressive.plan({"textures": [self.row(256, 32)]}, 512)[0]["method"], "retain-within-cap")

    def test_unsupported_texture_fails_instead_of_silent_exception(self):
        row = self.row()
        row["supported"] = False
        with self.assertRaisesRegex(ValueError, "silently escape"):
            aggressive.plan({"textures": [row]}, 512)

    def test_dds_roundtrip_all_five_formats_and_small_mips(self):
        for fmt in aggressive.FORMATS:
            block = aggressive.base.ktx.BLOCK_BYTES[fmt]
            payloads = [bytes([level]) * (((max(1, 32 >> level) + 3) // 4)
                        * ((max(1, 8 >> level) + 3) // 4) * block) for level in range(6)]
            path = self.work / f"{fmt}.dds"
            path.write_bytes(aggressive.wrap_dds(fmt, 32, 8, payloads))
            self.assertEqual(aggressive.read_dds(path, fmt), (32, 8, payloads))

    def test_signed_normal_format_cannot_be_read_as_unsigned_color(self):
        path = self.work / "normal.dds"
        path.write_bytes(aggressive.wrap_dds(142, 4, 4, [bytes(16)]))
        self.assertEqual(struct.unpack_from("<I", path.read_bytes(), 128)[0], 84)
        with self.assertRaisesRegex(ValueError, "format/topology"):
            aggressive.read_dds(path, 145)

    def test_truncated_and_trailing_dds_payloads_are_rejected(self):
        good = aggressive.wrap_dds(133, 8, 8, [bytes(32)])
        path = self.work / "broken.dds"
        for bad in (good[:-1], good + bytes(8)):
            path.write_bytes(bad)
            with self.assertRaises(ValueError):
                aggressive.read_dds(path, 133)

    def test_array_or_cube_conversion_is_rejected(self):
        good = bytearray(aggressive.wrap_dds(133, 8, 8, [bytes(32)]))
        struct.pack_into("<I", good, 140, 2)
        path = self.work / "array.dds"
        path.write_bytes(good)
        with self.assertRaisesRegex(ValueError, "format/topology"):
            aggressive.read_dds(path, 133)

    def test_ktx_rewrap_preserves_metadata_and_payloads(self):
        template, result = self.work / "original.ktx2", self.work / "result.ktx2"
        fixture_ktx(template, width=32, height=8)
        original = template.read_bytes()
        payloads = [bytes([i + 1]) * (((max(1, 16 >> i) + 3) // 4)
                    * ((max(1, 4 >> i) + 3) // 4) * 8) for i in range(5)]
        aggressive.wrap_ktx(template, 16, 4, payloads, result)
        a, _, dfd_a, kvd_a = aggressive.base.ktx.read_ktx(template)
        b, levels, dfd_b, kvd_b = aggressive.base.ktx.read_ktx(result)
        self.assertEqual((dfd_a, kvd_a), (dfd_b, kvd_b))
        self.assertEqual((b[3], b[4], b[8]), (16, 4, 5))
        content = result.read_bytes()
        self.assertEqual([content[offset:offset + size] for offset, size, _ in levels], payloads)
        self.assertEqual(template.read_bytes(), original)
        with self.assertRaises(FileExistsError):
            aggressive.wrap_ktx(template, 16, 4, payloads, result)


if __name__ == "__main__":
    unittest.main()
