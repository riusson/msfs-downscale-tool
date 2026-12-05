#[path = "support/dds.rs"]
mod dds;
#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::inventory::{revalidate_sources, scan_packages};
use msfs_downscale::models::{Decision, Dimensions, Mode, Plan, SchemaVersion, TextureAction};
use msfs_downscale::planning::plan_aggressive;
use package::Fixture as Installation;
use std::fs;

fn retain(first_level: u32, width: u32, height: u32) -> TextureAction {
    TextureAction::RetainMipTail {
        first_level,
        target: Dimensions { width, height },
    }
}

fn keep(width: u32, height: u32) -> TextureAction {
    TextureAction::Keep {
        dimensions: Dimensions { width, height },
    }
}

fn assert_payload(row: &Decision, source: u64, result: u64, overlay: u64) {
    let estimate = row.payload_estimate.as_ref().unwrap();
    assert_eq!(estimate.source_payload_bytes, source);
    assert_eq!(estimate.result_payload_bytes, result);
    assert_eq!(estimate.overlay_payload_bytes, overlay);
}

#[test]
fn uncatalogued_package_applies_2k_cap_to_unknown_and_cockpit_textures() {
    let installation = Installation::new();
    let package = installation.package(
        "unlisted-aircraft",
        &[
            ("textures/000.ktx2", &ktx2::texture(133, 4096, 4096, 2, &[])),
            ("cockpit/label.ktx2", &ktx2::texture(133, 256, 4096, 3, &[])),
            ("exact.ktx2", &ktx2::texture(133, 2048, 8, 2, &[])),
            ("small.ktx2", &ktx2::texture(133, 1024, 4, 1, &[])),
        ],
    );

    let plan = plan_aggressive(&[package], 2048).unwrap();
    assert_eq!(plan.schema_version, SchemaVersion::V1);
    assert_eq!(plan.mode, Mode::Aggressive);
    assert_eq!(plan.max_dimension, 2048);
    assert_eq!(plan.rule_revision, "aggressive-v5");
    let rows = &plan.packages["unlisted-aircraft"];
    assert_eq!(rows.len(), 4);
    assert_eq!(rows["textures/000.ktx2"].action, retain(1, 2048, 2048));
    assert_eq!(rows["cockpit/label.ktx2"].action, retain(1, 128, 2048));
    assert_eq!(rows["exact.ktx2"].action, keep(2048, 8));
    assert_eq!(rows["small.ktx2"].action, keep(1024, 4));

    // BC1 uses 8 bytes per 4x4 block; count every stored level in the retained tail.
    let tail = 131_072 + 32_768;
    assert_payload(&rows["cockpit/label.ktx2"], 524_288 + tail, tail, tail);
    assert_payload(&rows["exact.ktx2"], 8192 + 2048, 8192 + 2048, 0);
    assert_payload(&rows["small.ktx2"], 2048, 2048, 0);
    assert!(rows.values().all(|decision| !decision.reason.is_empty()));
    assert_eq!(
        serde_json::from_slice::<Plan>(&serde_json::to_vec(&plan).unwrap()).unwrap(),
        plan
    );
}

#[test]
fn last_retained_level_must_agree_with_preserved_metadata() {
    use msfs_downscale::build::build_aggressive;
    let f = Installation::new();
    let flagged = b"\xef\xbb\xbf{\"Flags\":[\"FL_BITMAP_MIPMAP\"]}";
    let embedded = b"\x0d\0\0\0ASOBO_flags\0\x01\0\0\0";
    let two = ktx2::texture(133, 1024, 4, 2, &[]);
    let blocked = [f.package(
        "blocked",
        &[
            ("t.ktx2", &two),
            ("T.KTX2.JSON", flagged),
            ("opaque.ktx2", &ktx2::texture(133, 1024, 4, 2, embedded)),
            ("textures/bad.ktx2", &two),
            ("textures/BAD.KTX2.JSON", br#"{"Flags":false}"#),
        ],
    )];
    let plan = plan_aggressive(&blocked, 512).unwrap();
    assert!(matches!(
        plan.packages["blocked"]["t.ktx2"].action,
        TextureAction::Resize {
            retain_top: true,
            ..
        }
    ));
    let dest = f.0.join("bundle");
    let work = f.0.join("work");
    for (path, reason) in [
        ("opaque.ktx2", "ASOBO_flags"),
        (
            "textures/bad.ktx2",
            "textures/BAD.KTX2.JSON: cannot check single-level mip policy: invalid sidecar flags",
        ),
    ] {
        let row = &plan.packages["blocked"][path];
        assert_eq!(row.action, TextureAction::Blocked);
        assert!(row.reason.contains(reason));
        assert!(row.payload_estimate.is_none());
    }
    assert!(build_aggressive(&blocked, &plan, &dest, &work, || false).is_err());
    assert!(!dest.exists() && !work.exists());

    let ok = [f.package(
        "compatible",
        &[
            ("one.ktx2", &two),
            ("one.ktx2.json", br#"{"Flags":["FL_BITMAP_COMPRESSION"]}"#),
            ("chain.ktx2", &ktx2::texture(133, 1024, 4, 3, embedded)),
            ("chain.ktx2.json", flagged),
        ],
    )];
    let plan = plan_aggressive(&ok, 512).unwrap();
    assert_eq!(
        build_aggressive(&ok, &plan, &dest, &work, || false)
            .unwrap()
            .written_textures,
        2
    );
}

#[test]
fn required_mips_use_actual_fitting_dimensions_or_resize_at_every_cap() {
    let flagged = br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#;
    for cap in [4096u32, 2048, 1024, 512] {
        let f = Installation::new();
        let width = 3 * cap / 2;
        let two = ktx2::texture(142, width, 24, 2, &[]);
        let roots = [f.package(
            "synthetic",
            &[
                ("retained.ktx2", &two),
                ("retained.ktx2.json", flagged),
                ("single.dds", &dds::dx10(84, 0, width, 24, 1)),
                ("single.dds.json", flagged),
                ("tail.ktx2", &ktx2::texture(142, width, 24, 3, &[])),
                ("tail.ktx2.json", flagged),
                ("keep.dds", &dds::dx10(84, 0, cap, 4, 1)),
                ("keep.dds.json", flagged),
                ("ambiguous.dds", &dds::texture(b"DXT5", width, 24, 2)),
                ("ambiguous.dds.json", flagged),
            ],
        )];
        let plan = plan_aggressive(&roots, cap).unwrap();
        let rows = &plan.packages["synthetic"];
        for (path, w, h, source_level, retain_top) in [
            ("retained.ktx2", width / 2, 12, 1, true),
            ("single.dds", cap, 16, 0, false),
        ] {
            let mip_count = w.ilog2() + 1;
            assert_eq!(
                rows[path].action,
                TextureAction::Resize {
                    target: Dimensions {
                        width: w,
                        height: h
                    },
                    source_level,
                    retain_top,
                    mip_count
                }
            );
            let bytes: u64 = (0..mip_count)
                .map(|i| u64::from((w >> i).max(1).div_ceil(4) * (h >> i).max(1).div_ceil(4) * 16))
                .sum();
            let estimate = rows[path].payload_estimate.as_ref().unwrap();
            assert_eq!(estimate.result_payload_bytes, bytes);
            assert_eq!(estimate.overlay_payload_bytes, bytes);
            assert_eq!(
                estimate.resize_input_bytes,
                Some(u64::from(
                    (width >> source_level) / 4 * (24 >> source_level) / 4 * 16
                ))
            );
        }
        assert_eq!(rows["tail.ktx2"].action, retain(1, width / 2, 12));
        assert_eq!(rows["keep.dds"].action, keep(cap, 4));
        assert_eq!(rows["ambiguous.dds"].action, TextureAction::Blocked);
        assert!(rows["ambiguous.dds"].reason.contains("linear or sRGB"));
    }
}

#[test]
fn legacy_dxt_color_transfer_is_only_required_for_resize() {
    let installation = Installation::new();
    for code in [b"DXT1", b"DXT5"] {
        let package = installation.package(
            "legacy",
            &[
                ("small.dds", &dds::texture(code, 8, 4, 1)),
                ("tail.dds", &dds::texture(code, 16, 8, 2)),
                ("albedo.dds", &dds::texture(code, 16, 8, 1)),
            ],
        );
        let plan = plan_aggressive(&[package], 8).unwrap();
        let rows = &plan.packages["legacy"];
        assert_eq!(rows["small.dds"].action, keep(8, 4));
        assert_eq!(rows["tail.dds"].action, retain(1, 8, 4));
        assert_eq!(rows["albedo.dds"].action, TextureAction::Blocked);
        assert!(rows["albedo.dds"].reason.contains("linear or sRGB"));
    }
}

#[test]
fn dx10_nvtt_normals_can_use_stored_mips_but_cannot_be_resized() {
    let installation = Installation::new();
    let normal = |width, height, count| {
        let mut bytes = dds::dx10(98, 1, width, height, count);
        dds::tag_nvtt(&mut bytes, 0x8000_0000);
        bytes
    };
    let mut color = dds::dx10(98, 1, 16, 8, 1);
    color[20..24].copy_from_slice(&((16u32 + 3) * 4).to_le_bytes()); // Pillow BC writer
    let package = installation.package(
        "bc7",
        &[
            ("small.dds", &normal(8, 4, 1)),
            ("tail.dds", &normal(16, 8, 3)),
            ("normal.dds", &normal(16, 8, 1)),
            ("color.dds", &color),
        ],
    );
    let plan = plan_aggressive(&[package], 8).unwrap();
    let rows = &plan.packages["bc7"];
    assert_eq!(rows["small.dds"].action, keep(8, 4));
    assert_eq!(rows["tail.dds"].action, retain(1, 8, 4));
    assert_eq!(rows["normal.dds"].action, TextureAction::Blocked);
    assert!(rows["normal.dds"].reason.contains("NVTT normal map"));
    assert!(matches!(
        rows["color.dds"].action,
        TextureAction::Resize { .. }
    ));
    assert_payload(&rows["color.dds"], 128, 32, 32);
}

#[test]
fn custom_dds_encodings_keep_and_build_verified_mip_tails_but_block_resize() {
    use msfs_downscale::{
        build::build_aggressive, planning::preview_aggressive, validation::verify_completed,
    };
    let f = Installation::new();
    let encoded = |marker: &[u8; 4]| {
        let mut bytes = dds::dx10(77, 0, 32, 32, 3);
        bytes[44..48].copy_from_slice(marker);
        bytes
    };
    let mut gimp = encoded(b"YCG1");
    gimp[32..40].copy_from_slice(b"GIMP-DDS");
    gimp[40..44].copy_from_slice(&1u32.to_le_bytes());
    let mut normal = dds::dx10(98, 1, 32, 32, 3);
    normal[68..72].copy_from_slice(b"NVT3");
    normal[80..84].copy_from_slice(&0x8000_0004u32.to_le_bytes());
    let mut premult = dds::dx10(77, 2, 32, 32, 3);
    premult[80..84].copy_from_slice(&0x8004u32.to_le_bytes());
    let sources = [
        ("aexp.dds", encoded(b"AEXP"), "AEXP"),
        ("ycg1.dds", gimp, "YCG1"),
        ("ycg2.dds", encoded(b"YCG2"), "YCG2"),
        ("normal.dds", normal, "NVTT normal map"),
        ("premult.dds", premult, "premultiplied"),
    ];
    let plain = dds::dx10(77, 0, 32, 32, 3);
    let mut files: Vec<_> = sources
        .iter()
        .map(|(name, bytes, _)| (*name, bytes.as_slice()))
        .collect();
    files.push(("plain.dds", &plain));
    let roots = [f.package("encoded", &files)];
    let kept = plan_aggressive(&roots, 32).unwrap();
    let (plan, inventory) = preview_aggressive(&roots, 16, || false).unwrap();
    let resize = plan_aggressive(&roots, 4).unwrap();
    assert!(matches!(
        resize.packages["encoded"]["plain.dds"].action,
        TextureAction::Resize { .. }
    ));
    let dest = f.0.join("overlay");
    build_aggressive(&roots, &plan, &dest, &f.0.join("work"), || false).unwrap();
    verify_completed(&roots, &plan, &inventory, &dest, true).unwrap();
    for (name, bytes, reason) in sources {
        assert_eq!(kept.packages["encoded"][name].action, keep(32, 32));
        assert_eq!(plan.packages["encoded"][name].action, retain(1, 16, 16));
        let row = &resize.packages["encoded"][name];
        assert_eq!(row.action, TextureAction::Blocked);
        assert!(row.reason.contains(reason), "{name}: {}", row.reason);
        let out = fs::read(dest.join(name)).unwrap();
        assert_eq!(&out[32..108], &bytes[32..108], "{name}");
        assert_eq!(&out[128..148], &bytes[128..148], "{name}");
        assert_eq!(&out[148..], &bytes[148 + 1024..], "{name}");
    }
}

#[test]
fn dds_block_alignment_applies_only_to_the_top_level_of_changed_outputs() {
    let installation = Installation::new();
    let package = installation.package(
        "alignment",
        &[
            ("tail.dds", &dds::texture(b"DXT1", 4096, 1028, 3)),
            ("resize.dds", &dds::texture(b"BC4U", 1028, 4096, 1)),
            ("aligned-tail.dds", &dds::texture(b"DXT1", 4096, 8, 3)),
            ("aligned-resize.dds", &dds::texture(b"BC4U", 4096, 8, 1)),
            ("keep.dds", &dds::texture(b"DXT1", 15, 11, 2)),
        ],
    );
    let plan = plan_aggressive(&[package], 2048).unwrap();
    let rows = &plan.packages["alignment"];
    for (path, target) in [("tail.dds", "2048x514"), ("resize.dds", "514x2048")] {
        let row = &rows[path];
        assert_eq!(row.action, TextureAction::Blocked, "{path}");
        assert!(row.reason.contains(target), "{}", row.reason);
        assert!(row.reason.contains("multiples of 4"), "{}", row.reason);
        assert!(row.payload_estimate.is_none());
    }
    assert_eq!(rows["aligned-tail.dds"].action, retain(1, 2048, 4));
    assert_eq!(
        rows["aligned-resize.dds"].action,
        TextureAction::Resize {
            source_level: 0,
            target: Dimensions {
                width: 2048,
                height: 4,
            },
            mip_count: 1,
            retain_top: false,
        }
    );
    assert_eq!(rows["keep.dds"].action, keep(15, 11));
}

#[test]
fn missing_mips_resize_corruption_blocks_and_unsupported_inputs_are_excluded() {
    let installation = Installation::new();
    let mut array = ktx2::texture(133, 32, 8, 3, &[]);
    array[32..36].copy_from_slice(&1u32.to_le_bytes()); // one-layer array
    let mut truncated = ktx2::texture(133, 4, 4, 1, &[]);
    truncated.pop(); // inventory header still looks like an in-cap texture
    let package = installation.package(
        "mixed",
        &[
            ("single.ktx2", &ktx2::texture(133, 30, 15, 1, &[])),
            ("partial.ktx2", &ktx2::texture(133, 30, 15, 2, &[])),
            ("fits.ktx2", &ktx2::texture(133, 30, 15, 3, &[])),
            ("array.ktx2", &array),
            ("array-without-index.ktx2", &array[..80]),
            ("array-with-short-payload.ktx2", &array[..array.len() - 1]),
            ("legacy.DDS", b"DDS "),
            ("truncated.ktx2", &truncated),
        ],
    );
    let plan = plan_aggressive(&[package], 7).unwrap();
    let rows = &plan.packages["mixed"];
    for path in [
        "truncated.ktx2",
        "legacy.DDS",
        "array-without-index.ktx2",
        "array-with-short-payload.ktx2",
    ] {
        assert_eq!(rows[path].action, TextureAction::Blocked, "{path}");
        assert!(rows[path].payload_estimate.is_none(), "{path}");
        assert!(!rows[path].reason.is_empty(), "{path}");
    }
    for (path, source_level, mip_count) in [("single.ktx2", 0, 1), ("partial.ktx2", 1, 3)] {
        assert_eq!(
            rows[path].action,
            TextureAction::Resize {
                source_level,
                target: Dimensions {
                    width: 7,
                    height: 4
                },
                mip_count,
                retain_top: false,
            }
        );
    }
    assert_payload(&rows["single.ktx2"], 256, 16, 16);
    assert_payload(&rows["partial.ktx2"], 320, 32, 32);
    assert!(rows["truncated.ktx2"].reason.contains("truncated"));
    assert!(
        rows["array-without-index.ktx2"]
            .reason
            .contains("level index")
    );
    assert!(
        rows["array-with-short-payload.ktx2"]
            .reason
            .contains("mip 0")
    );
    assert_eq!(rows["array.ktx2"].action, TextureAction::Unsupported);
    assert!(rows["array.ktx2"].payload_estimate.is_none());
    assert_eq!(rows["fits.ktx2"].action, retain(2, 7, 3));
    assert_payload(&rows["fits.ktx2"], 256 + 64 + 16, 16, 16);
}

#[test]
fn oversized_metadata_is_excluded_only_if_its_range_fits_the_file() {
    let installation = Installation::new();
    let record_length = 16 * 1024 * 1024u32;
    let mut kvd = record_length.to_le_bytes().to_vec();
    kvd.extend_from_slice(b"x\0");
    kvd.resize(4 + record_length as usize, 0);
    let large = ktx2::texture(133, 8, 8, 1, &kvd);
    let root = installation.package(
        "metadata",
        &[("large.ktx2", &large), ("cut.ktx2", &large[..1024])],
    );
    let plan = plan_aggressive(&[root], 2048).unwrap();
    let rows = &plan.packages["metadata"];
    assert_eq!(rows["large.ktx2"].action, TextureAction::Unsupported);
    assert!(rows["large.ktx2"].reason.contains("16 MiB"));
    assert_eq!(rows["cut.ktx2"].action, TextureAction::Blocked);
    assert!(rows["cut.ktx2"].reason.contains("truncated"));
}

#[test]
fn mapping_checks_every_owner_and_blocks_only_ambiguous_writes() {
    let installation = Installation::new();
    let large = ktx2::texture(142, 16, 8, 2, &[]);
    let small = ktx2::texture(142, 8, 4, 1, &[]);
    let writes = installation.package(
        "writes",
        &[
            ("Double.ktx2", &large),
            ("KeptElsewhere.ktx2", &large),
            ("paired.ktx2", &large),
            ("paired.ktx2.json", b"{}"),
            ("safe.ktx2", &large),
        ],
    );
    let kept = installation.package(
        "kept",
        &[("keptelsewhere.KTX2", &small), ("PAIRED.ktx2.JSON", b"{}")],
    );
    let second = installation.package("second", &[("double.KTX2", &large)]);
    let mut roots = [writes, kept, second];
    let plan = plan_aggressive(&roots, 8).unwrap();
    for (id, path, reason) in [
        ("writes", "Double.ktx2", "ambiguous texture destination"),
        ("second", "double.KTX2", "ambiguous texture destination"),
        (
            "writes",
            "KeptElsewhere.ktx2",
            "ambiguous texture destination",
        ),
        ("writes", "paired.ktx2", "ambiguous texture sidecar"),
    ] {
        let row = &plan.packages[id][path];
        assert_eq!(row.action, TextureAction::Blocked, "{id}/{path}");
        assert!(row.reason.contains(reason), "{id}/{path}: {}", row.reason);
        assert!(row.payload_estimate.is_none(), "{id}/{path}");
    }
    let safe = &plan.packages["writes"]["safe.ktx2"];
    assert_eq!(safe.action, retain(1, 8, 4));
    assert_payload(safe, 128 + 32, 32, 32);
    assert_eq!(
        plan.packages["kept"]["keptelsewhere.KTX2"].action,
        keep(8, 4)
    );
    assert_eq!(plan.packages["kept"].len(), 1);
    assert_eq!(plan.packages["writes"].len(), 4);

    roots.reverse();
    let reversed = plan_aggressive(&roots, 8).unwrap();
    assert_eq!(
        serde_json::to_vec(&plan).unwrap(),
        serde_json::to_vec(&reversed).unwrap()
    );
}

#[test]
fn same_size_payload_edit_changes_snapshot_without_changing_decisions() {
    let installation = Installation::new();
    let mut source = ktx2::texture(145, 16, 8, 2, &[]);
    let roots = [installation.package("local", &[("x.ktx2", &source)])];
    let before = plan_aggressive(&roots, 8).unwrap();
    let snapshot = scan_packages(&roots, None).unwrap();
    assert_eq!(before.source_fingerprint, snapshot.source_fingerprint);
    *source.last_mut().unwrap() ^= 1;
    fs::write(roots[0].join("x.ktx2"), source).unwrap();
    assert!(revalidate_sources(&roots, &before.source_fingerprint, None).is_err());
    let after = plan_aggressive(&roots, 8).unwrap();
    assert_ne!(before.source_fingerprint, after.source_fingerprint);
    assert_eq!(before.packages, after.packages);
    assert_eq!(after, plan_aggressive(&roots, 8).unwrap());
}

#[test]
fn invalid_cap_or_layout_size_mismatch_returns_no_plan() {
    let installation = Installation::new();
    let roots = [installation.package("local", &[("x.ktx2", &ktx2::texture(139, 4, 4, 1, &[]))])];
    assert!(plan_aggressive(&roots, 0).is_err());
    fs::write(roots[0].join("x.ktx2"), b"shorter than declared").unwrap();
    assert!(plan_aggressive(&roots, 2048).is_err());
}
