use super::*;
use crate::planning::plan_aggressive;
use cap_tempfile::ambient_authority;
use serde_json::Value;
use std::cell::Cell;
use std::fs;

use crate::synthetic_ktx2 as ktx2;
use crate::synthetic_package::Fixture;

const TEXTURE: &str = "Textures/été.ktx2";
const SIDECAR: &str = "Textures/été.KTX2.JSON";

fn build(
    sources: &[PathBuf],
    approved: (u32, &str),
    destination: &Path,
    work: &Path,
    load: impl FnOnce() -> io::Result<ConverterInput>,
    checkpoint: impl Fn(BuildPhase) -> bool,
    available: impl Fn(&Dir) -> io::Result<u64>,
) -> io::Result<BuildReport> {
    build_with_protected_sources(
        (sources, None),
        approved,
        destination,
        work,
        load,
        checkpoint,
        available,
    )
}

fn base(f: &Fixture) -> PathBuf {
    f.package(
        "synthetic-base",
        &[
            (TEXTURE, &ktx2::texture(142, 32, 16, 4, &[])),
            (SIDECAR, b"{\"synthetic\":true}\n"),
            ("keep.ktx2", &ktx2::texture(133, 8, 4, 1, &[])),
            ("keep.ktx2.json", b"{}"),
            ("anchor.cfg", b"synthetic"),
        ],
    )
}

fn json_file(path: PathBuf) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn legacy_dds_resize_uses_dx10_scratch_and_preserves_fourcc() {
    let f = Fixture::new();
    let bytes = crate::synthetic_dds::texture(b"BC5S", 32, 16, 1);
    let sources = [f.package("scenery", &[("normal.DDS", &bytes)])];
    let (plan, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
    let dest = f.0.join("out");
    let report = build(
        &sources,
        (8, &plan_id(&plan).unwrap()),
        &dest,
        &f.0.join("work"),
        || {
            Ok(ConverterInput::Fake(|dir, surface| {
                let input = dir.read("source.dds")?;
                assert_eq!(&input[84..88], b"DX10");
                assert_eq!(input[128], 84);
                assert_eq!(surface.name, "BC5_SNORM");
                let mut out = dir.create("source_resized.dds")?;
                surface.write_header(&mut out)?;
                assert_eq!(surface.lengths()?, [32]);
                out.write_all(&[0x5a; 32])
            }))
        },
        |_| false,
        platform::available,
    )
    .unwrap();
    assert_eq!(report.resized_sha256.len(), 1);
    let out = fs::read(dest.join("normal.DDS")).unwrap();
    assert_eq!(&out[84..88], b"BC5S");
    assert_eq!(&out[128..], &[0x5a; 32]);
    for full in [false, true] {
        validation::verify_completed(&sources, &plan, &inventory, &dest, full).unwrap();
    }
}

#[test]
fn generated_chains_reject_missing_levels_and_verify_copied_tops_independently() {
    let f = Fixture::new();
    let flags = br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#;
    let sources = [f.package(
        "generated",
        &[
            (
                "retained.dds",
                &crate::synthetic_dds::texture(b"BC5S", 16, 8, 2),
            ),
            ("retained.dds.json", flags),
            (TEXTURE, &ktx2::texture(142, 16, 8, 2, b"\x04\0\0\0k\0v\0")),
            (SIDECAR, flags),
            ("resized.dds", &crate::synthetic_dds::dx10(84, 0, 16, 8, 1)),
            ("resized.dds.json", flags),
            ("resized.ktx2", &ktx2::texture(142, 16, 8, 1, &[])),
            ("resized.ktx2.json", flags),
        ],
    )];
    let (plan, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
    let dest = f.0.join("out");
    let run = |fake| {
        build(
            &sources,
            (8, &plan_id(&plan).unwrap()),
            &dest,
            &f.0.join("work"),
            || Ok(ConverterInput::Fake(fake)),
            |_| false,
            platform::available,
        )
    };
    let err = run(|dir, surface| {
        let mut out = dir.create("source_resized.dds")?;
        surface.write_header(&mut out)?;
        out.write_all(&[0x5a; 32]) // only the top
    })
    .unwrap_err();
    assert!(err.to_string().contains("mip payload extent"), "{err}");
    assert!(!dest.exists());
    let report = run(|dir, surface| {
        assert_eq!(surface.lengths()?, [32, 16, 16, 16]);
        let mut out = dir.create("source_resized.dds")?;
        surface.write_header(&mut out)?;
        out.write_all(&[0x5a; 80])
    })
    .unwrap();
    assert_eq!(report.resized_sha256.len(), 4);
    validation::verify_completed(&sources, &plan, &inventory, &dest, true).unwrap();
    for path in ["retained.dds", TEXTURE] {
        let file = dest.join(path);
        let original = fs::read(&file).unwrap();
        let (top, lower) = if path == TEXTURE {
            (original.len() - 32, original.len() - 80)
        } else {
            (128, 160)
        };
        assert_eq!(&original[lower..lower + 48], &[0x5a; 48]);
        assert_ne!(&original[top..top + 32], &[0x5a; 32]);
        let mut bad = original.clone();
        bad[top] ^= 1;
        fs::write(&file, bad).unwrap();
        let err =
            validation::verify_completed(&sources, &plan, &inventory, &dest, false).unwrap_err();
        assert!(err.to_string().contains("differs from source"), "{err}");
        fs::write(file, original).unwrap();
    }
}

#[test]
fn mixed_build_verifies_converted_hashes_and_rejects_bad_dds_before_publication() {
    use crate::formats::dds::Surface;
    use crate::models::ValidationStatus;
    let f = Fixture::new();
    let sources = [f.package(
        "mixed",
        &[
            (TEXTURE, &ktx2::texture(142, 65, 33, 2, b"\x04\0\0\0k\0v\0")),
            (SIDECAR, br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#),
            ("tail.ktx2", &ktx2::texture(137, 32, 16, 3, &[])),
        ],
    )];
    let (plan, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
    let work = f.0.join("work");
    let dest = f.0.join("out");
    let run = |fake| {
        build(
            &sources,
            (8, &plan_id(&plan).unwrap()),
            &dest,
            &work,
            || Ok(ConverterInput::Fake(fake)),
            |_| false,
            platform::available,
        )
    };
    fn fake(dir: &Dir, surface: Surface) -> io::Result<()> {
        let input = dir.read("source.dds")?;
        assert_eq!(u32::from_le_bytes(input[16..20].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(input[128..132].try_into().unwrap()), 84);
        let mut out = dir.create("source_resized.dds")?;
        surface.write_header(&mut out)?;
        for (i, len) in surface.lengths()?.into_iter().enumerate() {
            out.write_all(&vec![i as u8; len as usize])?;
        }
        Ok(())
    }
    assert!(run(|d, _| d.write("source_resized.dds", b"bad DDS")).is_err());
    assert!(!dest.exists() && fs::read_dir(&work).unwrap().count() == 0);
    let mut report = run(fake).unwrap();
    assert_eq!(report.written_textures, 2);
    assert_eq!(report.resized_sha256.len(), 1);
    assert_eq!(report.converter.as_deref(), Some("synthetic-test-backend"));
    let verify_saved = |bundle: &Path, full| {
        validation::verify_completed(&sources, &plan, &inventory, bundle, full)
    };
    for full in [false, true] {
        let verified = verify_saved(&dest, full).unwrap();
        assert_eq!(verified.resized_sha256, report.resized_sha256);
        assert_eq!(verified.converter, None);
        assert_eq!(
            verified.validation.native_converter,
            ValidationStatus::NotRun
        );
    }
    let path = dest.join(TEXTURE);
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert!(
        verify_saved(&dest, true)
            .unwrap_err()
            .to_string()
            .contains("resized SHA-256")
    );

    // A legacy report can claim the pinned converter even for our fake output.
    let legacy = f.0.join("legacy");
    fs::create_dir(&legacy).unwrap();
    let package = legacy.join(validation::package_name(&plan).unwrap());
    fs::rename(dest, &package).unwrap();
    fs::write(legacy.join("plan.json"), serde_json::to_vec(&plan).unwrap()).unwrap();
    fs::write(legacy.join("README.txt"), "").unwrap();
    report.converter = Some(crate::converter::PIN.into());
    report.validation.native_converter = ValidationStatus::Passed;
    let saved = legacy.join("build-report.json");
    fs::write(&saved, serde_json::to_vec(&report).unwrap()).unwrap();
    let err = verify_saved(&legacy, true).unwrap_err().to_string();
    assert!(
        err.contains("build-report.json: resized SHA-256 differs"),
        "{err}"
    );
    let digest = crate::converter::digest(File::open(package.join(TEXTURE)).unwrap()).unwrap();
    report.resized_sha256.insert(TEXTURE.into(), digest);
    fs::write(saved, serde_json::to_vec(&report).unwrap()).unwrap();
    let verified = verify_saved(&legacy, true).unwrap();
    assert_eq!(verified.resized_sha256, report.resized_sha256);
    assert_eq!(verified.converter, None);
    assert_eq!(
        verified.validation.native_converter,
        ValidationStatus::NotRun
    );
}

#[test]
fn resize_rejects_changed_payload_after_scan_before_conversion() {
    let f = Fixture::new();
    let mut bytes = ktx2::texture(142, 32, 16, 1, &[]);
    let sources = [f.package("synthetic", &[(TEXTURE, &bytes)])];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("out");
    let work = f.0.join("work");
    let err = build(
        &sources,
        (8, &plan_id(&plan).unwrap()),
        &dest,
        &work,
        || {
            // Backend selection happens after the build's fresh inventory scan.
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(sources[0].join(TEXTURE), &bytes)?;
            Ok(ConverterInput::Fake(|_, _| {
                panic!("converted changed input")
            }))
        },
        |_| false,
        platform::available,
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains(TEXTURE), "{err}");
    assert!(err.to_string().contains("SHA-256"), "{err}");
    assert!(!dest.exists());
    assert_eq!(fs::read_dir(work).unwrap().count(), 0);
}

#[test]
#[cfg(windows)]
fn verified_resize_source_denies_write_and_delete_through_dds_export() {
    let f = Fixture::new();
    let sources = [f.package(
        "synthetic",
        &[(TEXTURE, &ktx2::texture(142, 32, 16, 1, &[]))],
    )];
    let (_, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
    let path = sources[0].join(TEXTURE);
    let root = Root::open(&sources[0], false).unwrap();
    let input = root.source_file(TEXTURE).unwrap();
    let mut src = read_resize_source(
        input,
        &inventory.packages["synthetic"].files[TEXTURE],
        &|| Ok(()),
    )
    .unwrap();
    src.write_dds_input(0, io::sink()).unwrap();
    for err in [
        File::options().write(true).open(&path).unwrap_err(),
        fs::remove_file(&path).unwrap_err(),
    ] {
        assert_eq!(err.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
    }
    drop(src);
    File::options().write(true).open(&path).unwrap();
    fs::remove_file(path).unwrap();
}

#[test]
fn resize_preflight_charges_only_the_simultaneous_dds_and_one_extraction() {
    let f = Fixture::new();
    let sources = [f.package(
        "partial",
        &[
            (TEXTURE, &ktx2::texture(142, 65, 33, 2, &[])),
            ("smaller.ktx2", &ktx2::texture(133, 16, 8, 1, &[])),
        ],
    )];
    let (plan, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
    let (output, scratch) = required_space(&plan, &inventory).unwrap();
    // BC5: only level 1 (32x16) is exported; the result is 8x4 down to 1x1.
    let one_level = 8 * 4 * 16;
    let output_levels = (2 + 1 + 1 + 1) * 16;
    assert_eq!(
        plan.packages["partial"][TEXTURE]
            .payload_estimate
            .as_ref()
            .unwrap()
            .source_payload_bytes,
        17 * 9 * 16 + one_level,
        "preview still counts the full source chain"
    );
    assert_eq!(scratch, one_level + output_levels + 2 * 148 + 8192);
    for shared in [false, true] {
        for exe in [0, 966_480] {
            let check = |output_free, scratch_free| {
                check_resize_space(
                    &Space {
                        path: Path::new("work"),
                        required: output,
                        available: output_free,
                    },
                    Space {
                        path: Path::new("private"),
                        required: scratch,
                        available: scratch_free,
                    },
                    exe,
                    shared,
                )
            };
            let floor = exe + if shared { output } else { 0 };
            let exact = floor + scratch;
            let output_free = if shared { exact } else { output };
            check(output_free, exact).unwrap();
            for free in [floor, exact - 1] {
                let err = check(output_free, free).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::StorageFull);
                assert!(
                    err.to_string().contains(&format!(
                        "private requires {exact} bytes; {free} bytes available"
                    )),
                    "{err}"
                );
            }
            if !shared {
                let err = check(output - 1, exact).unwrap_err();
                assert!(
                    err.to_string().contains(&format!(
                        "work requires {output} bytes; {} bytes available",
                        output - 1
                    )),
                    "{err}"
                );
            }
        }
    }
}

#[cfg(all(windows, feature = "bundled-texconv"))]
#[test]
fn bundled_resize_charges_private_storage_and_cleans_up_on_error_and_cancel() {
    use crate::inventory::windows::final_path;
    use std::cell::RefCell;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_DOS;
    let f = Fixture::new();
    let sources = [f.package(
        "synthetic",
        &[("panel.ktx2", &ktx2::texture(133, 32, 16, 1, &[]))],
    )];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let work = f.0.join("work");
    let dest = f.0.join("out");
    for (low_space, cancel, lock) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (false, true, true),
    ] {
        let private = RefCell::new(None::<PathBuf>);
        let held = RefCell::new(None);
        let err = build(
            &sources,
            (8, &plan_id(&plan).unwrap()),
            &dest,
            &work,
            || ConverterInput::detect(None),
            |_| {
                private.borrow().as_ref().is_some_and(|p| {
                    if lock && held.borrow().is_none() {
                        held.replace(Some(
                            File::options()
                                .write(true)
                                .create_new(true)
                                .share_mode(0)
                                .open(p.join("held-open"))
                                .unwrap(),
                        ));
                    }
                    cancel
                        && p.join("texconv.exe").exists()
                        && fs::read_dir(p)
                            .unwrap()
                            .any(|e| e.unwrap().path().join("source.dds").is_file())
                })
            },
            |dir| {
                let path = final_path(&dir.try_clone()?.into_std_file(), VOLUME_NAME_DOS)?;
                if path == fs::canonicalize(&work)? {
                    return Ok(u64::MAX);
                }
                assert!(!path.starts_with(fs::canonicalize(&work)?));
                assert_eq!(
                    fs::read_dir(&path)?.count(),
                    0,
                    "preflight before extraction"
                );
                private.replace(Some(path));
                Ok(if low_space { 900_000 } else { u64::MAX })
            },
        )
        .unwrap_err();
        let path = private.into_inner().unwrap();
        if low_space {
            assert_eq!(err.kind(), io::ErrorKind::StorageFull);
        } else if cancel {
            assert!(err.to_string().contains("cancelled"), "{err}");
            assert_eq!(err.kind(), io::ErrorKind::Other);
        }
        if lock {
            assert!(held.borrow().is_some());
            assert!(
                err.to_string().contains(&path.display().to_string()),
                "{err}"
            );
            assert!(path.join("held-open").is_file());
            drop(held);
            fs::remove_dir_all(path).unwrap();
        } else {
            assert!(!path.exists());
        }
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        assert!(!dest.exists());
        assert_eq!(plan_aggressive(&sources, 8).unwrap(), plan);
    }
}

#[test]
fn source_minimum_version_skips_unrelated_fields_but_rejects_invalid_declarations() {
    let f = Fixture::new();
    let root = f.package("source", &[]);
    let held = Root::open(&root, false).unwrap();
    let read = |fields: &str| {
        fs::write(
            root.join("manifest.json"),
            format!("\u{feff}\r\n {{\"package_version\":\"1.0\"{fields}}}"),
        )
        .unwrap();
        let inventory = inventory::scan_packages(std::slice::from_ref(&root), None).unwrap();
        package_requirements(
            &held,
            &inventory.packages["source"].files["manifest.json"],
            true,
        )
        .map(|requirements| requirements.minimum)
    };
    // Deeper than a serde_json::Value can deserialize with the default recursion limit.
    let unrelated = format!(
        r#","notes":{}{{"minimum_game_version":"99"}}{}"#,
        "[".repeat(256),
        "]".repeat(256)
    );
    assert_eq!(read(&unrelated).unwrap(), None);
    assert_eq!(
        read(&format!(
            r#"{unrelated},"minimum_game_versi\u006fn":"01.10.2""#
        ))
        .unwrap(),
        Some((vec![1, 10, 2], "01.10.2".into()))
    );
    for bad in [
        "null",
        "3",
        "[]",
        "{}",
        "\"\"",
        "\"1..2\"",
        "\"1.4294967296\"",
    ] {
        let err = read(&format!(",\"minimum_game_version\":{bad}")).unwrap_err();
        assert!(err.to_string().contains("minimum_game_version"));
    }
}

#[test]
fn source_minimum_version_requires_utf8_and_named_fields() {
    let f = Fixture::new();
    let root = f.package("source", &[]);
    let held = Root::open(&root, false).unwrap();
    for (bytes, reason) in [
        (
            &b"\xef\xbb\xbf{\"notes\":\"\xff\",\"minimum_game_version\":\"1.0\"}"[..],
            "UTF-8",
        ),
        (&b"\r\n [\"1.0\"]"[..], "object"),
        (&br#"{"package_order_hint":null}"#[..], "package_order_hint"),
    ] {
        fs::write(root.join("manifest.json"), bytes).unwrap();
        let record = crate::models::SourceFile {
            kind: crate::models::FileKind::Manifest,
            size: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
            sidecar: None,
        };
        let err = package_requirements(&held, &record, true).unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
        assert!(err.local_detail().contains("manifest.json"));
    }
}

#[test]
fn source_order_hint_controls_emitted_and_verified_patch_hint() {
    let aircraft = "CUSTOM_SIMOBJECTS_PATCH";
    let library = "CUSTOM_TEXTURELIB_PATCH";
    for (hint, content_type, expected) in [
        (Some("CUSTOM_TEXTURELIB"), Some("SCENERY"), Some(library)),
        (Some("CUSTOM_TEXTURELIB"), None, Some(library)),
        (
            Some("CUSTOM_MATERIAL_LIB"),
            None,
            Some("CUSTOM_MATERIAL_LIB_PATCH"),
        ),
        (
            Some("CUSTOM_WORLD_SCENERY"),
            None,
            Some("CUSTOM_SCENERY_PATCH"),
        ),
        (Some("UI"), None, Some("UI PATCH")),
        (Some("UNKNOWN"), Some("AIRCRAFT"), None),
        (Some("UNKNOWN"), None, None),
        (Some("GENERIC_TEXTURELIB"), None, None),
        (Some("INSTRUMENT"), None, None),
        (None, Some(" Aircraft "), Some(aircraft)),
        (None, None, Some(aircraft)),
        (None, Some("SCENERY"), None),
    ] {
        let f = Fixture::new();
        let sources = [base(&f)];
        let mut source = json!({"package_version": "1.0"});
        if let Some(hint) = hint {
            source["package_order_hint"] = hint.into();
        }
        if let Some(content_type) = content_type {
            source["content_type"] = content_type.into();
        }
        fs::write(sources[0].join("manifest.json"), source.to_string()).unwrap();

        let (plan, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
        let dest = f.0.join("out");
        build_aggressive(&sources, &plan, &dest, &f.0.join("work"), || false).unwrap();
        let path = dest.join("manifest.json");
        let mut manifest = json_file(path.clone());
        assert_eq!(
            manifest.get("package_order_hint"),
            expected.map(Value::from).as_ref(),
            "source: {source}"
        );
        let verify = || validation::verify_completed(&sources, &plan, &inventory, &dest, true);
        verify().unwrap();

        if expected.is_none() {
            manifest["package_order_hint"] = Value::Null;
            fs::write(&path, manifest.to_string()).unwrap();
            let err = verify().unwrap_err();
            assert!(err.to_string().contains("manifest.json"), "{err}");
        }
        manifest["package_order_hint"] = if expected == Some(aircraft) {
            library
        } else {
            aircraft
        }
        .into();
        fs::write(path, manifest.to_string()).unwrap();
        let err = verify().unwrap_err();
        assert!(
            err.to_string().contains("incorrect package_order_hint"),
            "{err}"
        );
    }
}

#[test]
fn invalid_manifest_priority_keeps_package_context_local() {
    let f = Fixture::new();
    let sources = [base(&f)];
    for (field, invalid_value) in [
        ("content_type", Value::Null),
        ("package_order_hint", json!({"private-metadata": 1})),
    ] {
        let manifest = json!({"package_version": "1", field: invalid_value});
        fs::write(sources[0].join("manifest.json"), manifest.to_string()).unwrap();

        let err = plan_aggressive(&sources, 8).unwrap_err();
        for public in [err.to_string(), format!("{err:?}")] {
            assert!(public.contains(field), "{public}");
            for private in ["synthetic-base", "manifest.json", "private-metadata"] {
                assert!(!public.contains(private), "{public}");
            }
        }
        assert_eq!(
            err.local_detail(),
            format!("synthetic-base/manifest.json: invalid {field}")
        );
    }
}

#[test]
fn invalid_contributor_priority_stops_build_before_converter_or_staging() {
    let f = Fixture::new();
    let sources = [f.package(
        "source",
        &[("resize.ktx2", &ktx2::texture(142, 32, 16, 1, &[]))],
    )];
    fs::write(
        sources[0].join("manifest.json"),
        br#"{"package_version":"1","package_order_hint":null}"#,
    )
    .unwrap();
    // Simulate a caller with a matching ID issued before preview validated priority.
    let (plan, _) = crate::planning::verification_snapshot(&sources, 8, || false).unwrap();
    assert!(matches!(
        plan.packages["source"]["resize.ktx2"].action,
        TextureAction::Resize { .. }
    ));
    let work = f.0.join("work");
    let output = f.0.join("output");
    let err = build(
        &sources,
        (8, &plan_id(&plan).unwrap()),
        &output,
        &work,
        || panic!("loaded converter"),
        |phase| {
            assert!(phase == BuildPhase::CheckingPlan);
            false
        },
        |_| panic!("checked staging space"),
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("source/manifest.json: invalid package_order_hint"),
        "{err}"
    );
    assert!(!work.exists() && !output.exists());
}

#[test]
fn dependency_only_family_members_set_requirements_but_not_patch_priority() {
    let f = Fixture::new();
    let base_id = "fnx-aircraft-320";
    let common_id = "fnx-aircraft-a32x-common";
    let expansion_id = "fnx-aircraft-319-321";
    let sources = [
        f.package(base_id, &[("base.cfg", b"base")]),
        f.package(common_id, &[(TEXTURE, &ktx2::texture(142, 32, 16, 4, &[]))]),
        f.package(expansion_id, &[("expansion.cfg", b"expansion")]),
    ];
    for (root, title, minimum, hint) in [
        (&sources[0], "A320", "1.20", json!("CUSTOM_SIMOBJECTS")),
        (
            &sources[1],
            "A32X Common",
            "1.9",
            json!("CUSTOM_TEXTURELIB"),
        ),
        (&sources[2], "A319 A321", "1.1", Value::Null),
    ] {
        fs::write(
            root.join("manifest.json"),
            json!({"title": title, "creator": "Fenix Simulations", "content_type": "AIRCRAFT",
                   "package_version": "1.0", "minimum_game_version": minimum, "package_order_hint": hint})
            .to_string(),
        )
        .unwrap();
    }
    let (plan, inventory) = crate::planning::preview_aggressive(&sources, 8, || false).unwrap();
    let dest = f.0.join("out");
    build_aggressive(&sources, &plan, &dest, &f.0.join("work"), || false).unwrap();
    let manifest = json_file(dest.join("manifest.json"));
    assert_eq!(
        manifest["dependencies"],
        json!([
            {"name": expansion_id, "package_version": "1.0"},
            {"name": base_id, "package_version": "1.0"},
            {"name": common_id, "package_version": "1.0"}
        ])
    );
    assert_eq!(manifest["minimum_game_version"], "1.20");
    assert_eq!(manifest["package_order_hint"], "CUSTOM_TEXTURELIB_PATCH");
    validation::verify_completed(&sources, &plan, &inventory, &dest, true).unwrap();
}

#[test]
fn completed_bundle_matches_layout_and_only_depends_on_contributors() {
    let f = Fixture::new();
    let base = base(&f);
    let extra = f.package(
        "second",
        &[("extra.ktx2", &ktx2::texture(145, 64, 16, 4, &[]))],
    );
    for (root, minimum) in [(&base, "1.9.2"), (&extra, "1.10.0")] {
        fs::write(
            root.join("manifest.json"),
            json!({"package_version":"2.3", "minimum_game_version":minimum}).to_string(),
        )
        .unwrap();
    }
    let sources = [
        base.clone(),
        f.package(
            "unchanged",
            &[(
                "small.dds",
                &crate::synthetic_dds::texture(b"DXT1", 8, 4, 1),
            )],
        ),
        extra,
    ];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("results/profile");
    let work = f.0.join("work");
    let report = build_aggressive(&sources, &plan, &dest, &work, || false).unwrap();
    assert_eq!(report.written_textures, 2);
    assert_eq!(plan_aggressive(&sources, 8).unwrap(), plan);
    for record in ["build-report.json", "plan.json", "README.txt"] {
        assert!(!dest.join(record).exists());
    }
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
    let package = &dest;
    let manifest = json_file(package.join("manifest.json"));
    assert_eq!(
        manifest["dependencies"],
        json!([
            {"name":"second","package_version":"2.3"},{"name":"synthetic-base","package_version":"2.3"}
        ])
    );
    assert_eq!(manifest["minimum_game_version"], "1.10.0");
    assert_eq!(manifest["package_order_hint"], "CUSTOM_SIMOBJECTS_PATCH");
    let layout = json_file(package.join("layout.json"));
    let files = layout["content"].as_array().unwrap();
    let paths: Vec<_> = files.iter().map(|v| v["path"].as_str().unwrap()).collect();
    assert_eq!(paths, [SIDECAR, TEXTURE, "extra.ktx2"]);
    let mut total = 0;
    for item in files {
        let file = fs::metadata(package.join(item["path"].as_str().unwrap())).unwrap();
        assert_eq!(item["size"], file.len());
        let age = file.modified().unwrap().duration_since(UNIX_EPOCH).unwrap();
        assert_eq!(
            item["date"],
            (age.as_nanos() / 100) as u64 + 116_444_736_000_000_000
        );
        total += file.len();
    }
    assert_eq!(manifest["total_package_size"], total.to_string());
    let sidecar = fs::read(base.join(SIDECAR)).unwrap();
    assert_eq!(fs::read(package.join(SIDECAR)).unwrap(), sidecar);
    assert_eq!(report.written_texture_bytes, total - sidecar.len() as u64);
    for path in ["keep.ktx2", "keep.ktx2.json", "anchor.cfg", "small.dds"] {
        assert!(!package.join(path).exists());
    }
    let mut expected = Vec::new();
    Ktx2::read(File::open(base.join(TEXTURE)).unwrap())
        .unwrap()
        .write_mip_tail(2, &mut expected)
        .unwrap();
    assert_eq!(fs::read(package.join(TEXTURE)).unwrap(), expected);
    assert_eq!(
        build_aggressive(&sources, &plan, &dest, &work, || false)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
}

#[test]
fn rejects_blocked_forged_stale_and_low_space_before_staging() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let dest = f.0.join("out");
    let work = f.0.join("work");
    let run = |plan: &Plan| {
        build_with_texconv(
            &sources,
            plan.max_dimension,
            &plan_id(plan).unwrap(),
            &dest,
            &work,
            Some(&f.0.join("missing-texconv.exe")),
            || false,
        )
        .unwrap_err()
    };
    let mut plan = plan_aggressive(&sources, 1).unwrap();
    assert!(run(&plan).to_string().contains("blocked"));
    plan = plan_aggressive(&sources, 8).unwrap();
    let err = build(
        &sources,
        (plan.max_dimension, &plan_id(&plan).unwrap()),
        &dest,
        &work,
        || panic!("mip-only build queried converter"),
        |_| false,
        |_| Ok(0),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::StorageFull);
    plan.packages
        .get_mut("synthetic-base")
        .unwrap()
        .remove(TEXTURE);
    assert!(run(&plan).to_string().contains("differs"));
    plan = plan_aggressive(&sources, 8).unwrap();
    fs::write(sources[0].join("anchor.cfg"), b"different").unwrap();
    assert!(run(&plan).to_string().contains("differs"));
    assert!(!dest.exists());
    assert_eq!(fs::read_dir(work).unwrap().count(), 0);
}

#[test]
fn cross_volume_build_stops_before_space_check_or_staging() {
    let f = Fixture::new();
    let work = f.0.join("missing/work");
    let id = |path: &Path| {
        platform::volume_id(&Dir::open_ambient_dir(path, ambient_authority()).unwrap()).unwrap()
    };
    let work_volume = id(&f.0);
    let configured = std::env::var_os("MSFS_TEST_SECOND_VOLUME_DIR").map(PathBuf::from);
    let second = if let Some(path) = configured {
        assert_ne!(
            id(&path),
            work_volume,
            "test directory must be on another volume"
        );
        path
    } else {
        #[cfg(unix)]
        let candidates = vec![PathBuf::from("/dev/shm")];
        #[cfg(windows)]
        let candidates = ["RUNNER_TEMP", "SystemRoot"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let Some(path) = candidates
            .into_iter()
            .find(|p| p.is_dir() && id(p) != work_volume)
        else {
            eprintln!("SKIP: no second filesystem; set MSFS_TEST_SECOND_VOLUME_DIR");
            return;
        };
        path
    };
    let sources = [f.0.join("no-manifest-or-layout")];
    fs::create_dir(&sources[0]).unwrap();
    let dest = second
        .join(f.0.file_name().unwrap())
        .join("missing/overlay");
    let error = build(
        &sources,
        (8, "unapproved"),
        &dest,
        &work,
        || panic!("invalid roots queried converter"),
        |_| false,
        |_| panic!("space check must not run for cross-volume paths"),
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::CrossesDevices);
    assert!(
        error
            .to_string()
            .contains("work directory and destination parent")
    );
    assert!(!dest.exists());
    assert!(!dest.parent().unwrap().exists());
    assert!(!work.parent().unwrap().exists());
}

#[test]
fn cancelling_the_id_based_build_scan_creates_no_directories() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("missing-output/bundle");
    let work = f.0.join("missing-work/staging");
    let checked = Cell::new(false);
    let error = build_aggressive_by_id(&sources, 8, &plan_id(&plan).unwrap(), &dest, &work, || {
        checked.replace(true)
    })
    .unwrap_err();
    assert!(error.to_string().contains("cancelled"));
    assert!(!dest.parent().unwrap().exists() && !work.parent().unwrap().exists());
    assert_eq!(plan_aggressive(&sources, 8).unwrap(), plan);
}

#[test]
fn rejects_overlapping_roots_before_writing() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    for (out, work) in [
        (sources[0].join("out"), f.0.join("work")),
        (f.0.join("out"), sources[0].join("work")),
        (f.0.join("out"), f.0.join("out/work")),
    ] {
        assert!(
            build_aggressive(&sources, &plan, &out, &work, || false)
                .unwrap_err()
                .to_string()
                .contains("overlap")
        );
        assert!(!out.exists());
        assert!(!work.exists());
    }
}

#[test]
fn root_creation_never_follows_a_redirect_after_disjointness_validation() {
    #[cfg(unix)]
    let link = |alias: &Path, target: &Path| std::os::unix::fs::symlink(target, alias).unwrap();
    #[cfg(windows)]
    let link = crate::inventory::windows::junction;
    let f = Fixture::new();
    let source = base(&f);
    let alias = f.0.join("alias");
    let safe = f.0.join("safe");
    fs::create_dir(&safe).unwrap();
    link(&alias, &safe);
    let output = alias.join("output/pack");
    let work = alias.join("work");
    let logs = safe.join("state/logs");
    let (_, writable) =
        prepare_roots(std::slice::from_ref(&source), &output, &work, &logs, None).unwrap();
    // Retarget an existing ancestor and install a link at a formerly absent component.
    #[cfg(unix)]
    fs::remove_file(&alias).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&alias).unwrap();
    link(&alias, &source);
    link(&safe.join("state"), &source);
    for root in &writable {
        assert!(materialize(root).is_err());
    }
    for name in ["output", "work", "logs"] {
        assert!(
            !source.join(name).exists(),
            "{name} was created inside source"
        );
        assert!(
            !safe.join(name).exists(),
            "{name} was created under the former target"
        );
    }

    #[cfg(unix)]
    {
        fs::remove_file(safe.join("state")).unwrap();
        let moved = source.join("moved");
        fs::rename(&safe, &moved).unwrap();
        link(&safe, &moved);
        assert!(materialize(&writable[2]).is_err());
        assert!(!moved.join("state").exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn all_writable_paths_reject_a_renameable_ancestor_before_creating_anything() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let source = base(&f);
    let shared = f.0.join("shared");
    let movable = shared.join("owned");
    fs::create_dir_all(&movable).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
    for unsafe_index in 0..3 {
        let mut paths = [
            f.0.join("output/pack"),
            f.0.join("work"),
            f.0.join("state/logs"),
        ];
        paths[unsafe_index] = movable.join("missing/new");
        let error = prepare_roots(
            std::slice::from_ref(&source),
            &paths[0],
            &paths[1],
            &paths[2],
            None,
        )
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(paths.iter().all(|p| !p.exists()) && !movable.join("missing").exists());
    }

    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
    let root = Root::open(&shared.join("missing/nested"), true).unwrap();
    platform::check_writable_ancestry(&root.existing, &root.dir).unwrap();
    let other = Root::open(&movable, true).unwrap();
    assert!(platform::check_writable_ancestry(&root.existing, &other.dir).is_err());
    // A concurrent creator supplied an unsafe component after preflight.
    fs::create_dir(shared.join("missing")).unwrap();
    fs::set_permissions(shared.join("missing"), fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        materialize(&root).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!shared.join("missing/nested").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn fresh_scan_uses_the_preflight_source_when_package_selection_changes() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let selected = f.0.join("selected");
    let original = base(&f);
    let texture = ktx2::texture(142, 32, 16, 1, &[]);
    let newer = f.package("updated", &[(TEXTURE, &texture)]);
    symlink(&newer, &selected).unwrap();
    let sources = std::slice::from_ref(&selected);
    let approved = plan_id(&plan_aggressive(sources, 8).unwrap()).unwrap();
    let select = |package: &Path| {
        fs::remove_file(&selected).unwrap();
        symlink(package, &selected).unwrap();
    };
    select(&original);
    let calls = Cell::new(0);
    let dest = f.0.join("out");
    let work = f.0.join("work");
    let error = build(
        sources,
        (8, &approved),
        &dest,
        &work,
        || panic!("a different package revision reached conversion"),
        |phase| {
            assert!(phase == BuildPhase::CheckingPlan);
            match calls.get() {
                0 => select(&newer),
                1 => select(&original),
                _ => (),
            }
            calls.set(calls.get() + 1);
            false
        },
        platform::available,
    )
    .unwrap_err();
    assert!(calls.get() >= 2);
    assert!(error.to_string().contains("plan ID differs"), "{error}");
    assert!(!dest.exists() && !work.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn replaced_source_root_aborts_after_stamps_and_before_publication() {
    for stop in [BuildPhase::CheckingSourceStamp, BuildPhase::BeforePublish] {
        let f = Fixture::new();
        let sources = [base(&f)];
        let plan = plan_aggressive(&sources, 8).unwrap();
        let dest = f.0.join("out");
        let work = f.0.join("work");
        let changed = Cell::new(false);
        let err = build(
            &sources,
            (8, &plan_id(&plan).unwrap()),
            &dest,
            &work,
            || panic!("mip-only build queried converter"),
            |phase| {
                assert!(stop == BuildPhase::BeforePublish || phase != BuildPhase::BeforePublish);
                if phase == stop && !changed.replace(true) {
                    fs::rename(&sources[0], f.0.join("original")).unwrap();
                    base(&f); // Same spelling, inventory and plan ID, different directory.
                }
                false
            },
            platform::available,
        )
        .unwrap_err();
        assert!(changed.get());
        assert!(err.to_string().contains("directory changed"), "{err}");
        assert!(!dest.exists() && fs::read_dir(&work).unwrap().count() == 0);
    }
}

#[cfg(windows)]
#[test]
fn building_from_readable_files_does_not_require_listing_the_package_directory() {
    let f = Fixture::new();
    let source = base(&f);
    let acl = |path: &Path, args: &[&str]| {
        assert!(
            std::process::Command::new("icacls")
                .arg(path)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    // Directory-only deny; file ACLs and traversal rights remain intact.
    acl(&source, &["/deny", "*S-1-1-0:(RD)"]);
    let listing = fs::read_dir(&source);
    let sources = std::slice::from_ref(&source);
    let result = plan_aggressive(sources, 8)
        .map_err(io::Error::other)
        .and_then(|plan| {
            build_aggressive(sources, &plan, &f.0.join("out"), &f.0.join("work"), || {
                false
            })
        });
    let moved = f.0.join("renamed");
    let renames = Root::open(&source, false).map(|held| {
        let while_held = fs::rename(&source, &moved);
        drop(held);
        (while_held, fs::rename(&source, &moved))
    });
    acl(
        if moved.exists() { &moved } else { &source },
        &["/remove:d", "*S-1-1-0"],
    );
    assert_eq!(listing.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(result.unwrap().written_textures, 1);
    let (while_held, after_drop) = renames.unwrap();
    assert!(while_held.is_err(), "held source directory was renamed");
    after_drop.unwrap();
}

#[cfg(unix)]
#[test]
fn writable_directory_handles_do_not_authorize_retargeted_output() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let parent = f.0.join("output-parent");
    let dest = parent.join("out");
    let work = f.0.join("work");
    let moved = sources[0].join("moved-parent");
    let err = build(
        &sources,
        (plan.max_dimension, &plan_id(&plan).unwrap()),
        &dest,
        &work,
        || panic!("mip-only build queried converter"),
        |checkpoint| {
            if checkpoint == BuildPhase::BeforePublish {
                fs::rename(&parent, &moved).unwrap();
                fs::create_dir(&parent).unwrap();
            }
            false
        },
        platform::available,
    )
    .unwrap_err();
    assert!(err.to_string().contains("directory changed"));
    assert!(moved.is_dir());
    assert!(!moved.join("out").exists());
    assert!(!dest.exists());
    assert_eq!(fs::read_dir(work).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn staged_write_cannot_follow_a_directory_link_into_source() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("out");
    let work = f.0.join("work");
    let injected = Cell::new(false);
    build_aggressive(&sources, &plan, &dest, &work, || {
        if !injected.get()
            && let Ok(mut stages) = fs::read_dir(&work)
            && let Some(stage) = stages.next()
        {
            let package = stage.unwrap().path().join("package");
            std::os::unix::fs::symlink(&sources[0], package.join("Textures")).unwrap();
            injected.set(true);
        }
        false
    })
    .unwrap_err();
    assert!(injected.get());
    assert!(!dest.exists());
    assert!(!sources[0].join("été.ktx2").exists());
    assert_eq!(plan_aggressive(&sources, 8).unwrap(), plan);
}

#[test]
fn sources_are_guarded_during_the_final_stamp_walk() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let work = f.0.join("work");
    let tried = Cell::new(false);
    let anchor = sources[0].join("anchor.cfg");
    let dest = f.0.join("second");
    let result = build(
        &sources,
        (plan.max_dimension, &plan_id(&plan).unwrap()),
        &dest,
        &work,
        || panic!("mip-only build queried converter"),
        |checkpoint| {
            if checkpoint == BuildPhase::CheckingSourceStamp && !tried.replace(true) {
                #[cfg(unix)]
                fs::write(&anchor, b"new revision").unwrap();
                #[cfg(windows)]
                assert_eq!(
                    File::options()
                        .write(true)
                        .open(&anchor)
                        .unwrap_err()
                        .raw_os_error(),
                    Some(32)
                );
            }
            false
        },
        platform::available,
    );
    assert!(tried.get());
    #[cfg(unix)]
    {
        assert!(result.unwrap_err().to_string().contains("changed"));
        assert!(!dest.exists());
    }
    #[cfg(windows)]
    {
        result.unwrap();
        File::options().write(true).open(&anchor).unwrap();
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[test]
fn package_swap_during_final_stamps_never_publishes_a_substitute() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("out");
    let work = f.0.join("work");
    let tried = Cell::new(false);
    let result = build(
        &sources,
        (plan.max_dimension, &plan_id(&plan).unwrap()),
        &dest,
        &work,
        || panic!("mip-only build queried converter"),
        |checkpoint| {
            if checkpoint == BuildPhase::CheckingSourceStamp && !tried.replace(true) {
                let stage = fs::read_dir(&work).unwrap().next().unwrap().unwrap().path();
                let package = stage.join("package");
                let moved = fs::rename(&package, stage.join("original"));
                #[cfg(windows)]
                assert_eq!(moved.unwrap_err().raw_os_error(), Some(32)); // sharing violation
                #[cfg(unix)]
                {
                    moved.unwrap();
                    fs::create_dir(package).unwrap();
                }
            }
            false
        },
        platform::available,
    );
    assert!(tried.get());
    #[cfg(unix)]
    {
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("package directory changed")
        );
        assert!(!dest.exists());
    }
    #[cfg(windows)]
    {
        result.unwrap();
        assert!(dest.join(TEXTURE).is_file());
    }
    assert_eq!(fs::read_dir(work).unwrap().count(), 0);
}

#[test]
fn cancellation_during_final_stamps_or_before_rename_discards_only_this_stage() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("bundle");
    let work = f.0.join("work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("unrelated"), b"keep").unwrap();
    for stop in [BuildPhase::CheckingSourceStamp, BuildPhase::BeforePublish] {
        let started_walk = Cell::new(false);
        let error = build(
            &sources,
            (plan.max_dimension, &plan_id(&plan).unwrap()),
            &dest,
            &work,
            || panic!("mip-only build queried converter"),
            |checkpoint| match checkpoint {
                BuildPhase::CheckingSourceStamp => started_walk.replace(true) && stop == checkpoint,
                BuildPhase::BeforePublish => stop == checkpoint,
                _ => false,
            },
            platform::available,
        )
        .unwrap_err();
        assert!(started_walk.get());
        assert!(error.to_string().contains("cancelled"));
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(&work).unwrap().count(), 1);
        assert_eq!(fs::read(work.join("unrelated")).unwrap(), b"keep");
    }
}

#[test]
fn substituted_bundle_is_never_published() {
    let f = Fixture::new();
    let sources = [base(&f)];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let dest = f.0.join("out");
    let work = f.0.join("work");
    let tried = Cell::new(false);
    let result = build_aggressive(&sources, &plan, &dest, &work, || {
        if let Ok(mut dirs) = fs::read_dir(&work)
            && let Some(stage) = dirs.next()
        {
            let bundle = stage.unwrap().path().join("package");
            if bundle.join("manifest.json").is_file() && !tried.replace(true) {
                let moved = fs::rename(&bundle, f.0.join("original"));
                #[cfg(windows)]
                assert_eq!(moved.unwrap_err().raw_os_error(), Some(32)); // sharing violation
                #[cfg(unix)]
                {
                    moved.unwrap();
                    fs::create_dir(&bundle).unwrap();
                }
            }
        }
        false
    });
    assert!(tried.get());
    #[cfg(unix)]
    {
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("package directory changed")
        );
        assert!(!dest.exists());
    }
    #[cfg(windows)]
    {
        result.unwrap();
        assert!(dest.join(TEXTURE).is_file());
    }
}

#[test]
fn failures_after_staging_never_publish_or_clean_an_unowned_path() {
    for fault in [
        "cancel",
        "write",
        "validation",
        "manifest",
        "mutation",
        "race",
    ] {
        let f = Fixture::new();
        let sources = [base(&f)];
        let dest = f.0.join("out");
        let work = f.0.join("work");
        let foreign = work.join("prior-stage");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("INCOMPLETE"), b"unrelated").unwrap();
        let fired = Cell::new(false);
        let plan = plan_aggressive(&sources, 8).unwrap();
        let err = build_aggressive(&sources, &plan, &dest, &work, || {
            if fired.get() {
                return false;
            }
            let Some(stage) = fs::read_dir(&work)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p != &foreign)
            else {
                return false;
            };
            assert!(stage.join("INCOMPLETE").is_file());
            let package = stage.join("package");
            match fault {
                "cancel" => {
                    fired.set(true);
                    return true;
                }
                "write" => {
                    fs::write(package.join("Textures"), b"blocks directory creation").unwrap()
                }
                "validation" if package.join("manifest.json").exists() => {
                    fs::write(package.join(SIDECAR), b"corrupt").unwrap()
                }
                "manifest" if package.join("manifest.json").exists() => {
                    let path = package.join("manifest.json");
                    let mut manifest = json_file(path.clone());
                    manifest["package_order_hint"] = "CUSTOM_SIMOBJECTS".into();
                    fs::write(path, manifest.to_string()).unwrap();
                }
                "mutation" if package.join(TEXTURE).exists() => {
                    // A final scan denies concurrent writes on Windows. Mutate
                    // before it starts, after at least one payload is staged.
                    fs::write(sources[0].join("anchor.cfg"), b"different").unwrap();
                }
                "race" => fs::create_dir(&dest).unwrap(),
                _ => return false,
            }
            fired.set(true);
            false
        })
        .unwrap_err();
        assert!(fired.get(), "{fault}");
        if fault == "manifest" {
            assert!(err.to_string().contains("package_order_hint"), "{err}");
        }
        if fault == "race" {
            assert!(dest.is_dir());
            assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
        } else {
            assert!(!dest.exists(), "{fault}: {err}");
        }
        assert_eq!(fs::read_dir(work).unwrap().count(), 1);
        assert_eq!(fs::read(foreign.join("INCOMPLETE")).unwrap(), b"unrelated");
        if fault != "mutation" {
            assert_eq!(plan_aggressive(&sources, 8).unwrap(), plan);
        }
    }
}
