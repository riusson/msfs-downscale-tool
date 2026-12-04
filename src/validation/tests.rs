use super::*;
use crate::{
    build::build_aggressive, planning::verification_snapshot, synthetic_ktx2,
    synthetic_package::Fixture,
};
use serde_json::{Value, json};
use std::fs;

const TEX: &str = "Textures/paint.ktx2";
const SIDE: &str = "Textures/paint.KTX2.JSON";
const KVD: &[u8] = b"\x04\x00\x00\x00k\0v\0";

struct Overlay {
    _temp: Fixture,
    roots: [PathBuf; 1],
    plan: Plan,
    inventory: Inventory,
    bundle: PathBuf,
    package: PathBuf,
}

impl Overlay {
    fn new() -> Self {
        let temp = Fixture::new();
        let roots = [temp.package(
            "base",
            &[
                (TEX, &synthetic_ktx2::texture(142, 32, 16, 5, KVD)),
                (SIDE, b"{}"),
                ("anchor.cfg", b"before"),
                ("kept.dds", &crate::synthetic_dds::texture(b"DXT1", 8, 4, 1)),
            ],
        )];
        let (plan, inventory) = crate::planning::preview_aggressive(&roots, 8, || false).unwrap();
        let bundle = temp.0.join("out");
        build_aggressive(&roots, &plan, &bundle, &temp.0.join("work"), || false).unwrap();
        let package = bundle.clone();
        Self {
            _temp: temp,
            roots,
            plan,
            inventory,
            bundle,
            package,
        }
    }

    fn verify(&self, full: bool) -> io::Result<BuildReport> {
        verify_completed(&self.roots, &self.plan, &self.inventory, &self.bundle, full)
    }

    fn record_plan(&self, plan: &Plan) {
        if self.bundle == self.package {
            edit(self.package.join("manifest.json"), |doc| {
                doc["description"] = crate::build::manifest_description(plan).unwrap().into();
            });
        } else {
            fs::write(
                self.bundle.join("plan.json"),
                serde_json::to_vec(plan).unwrap(),
            )
            .unwrap();
        }
    }

    fn legacy() -> Self {
        let mut overlay = Self::new();
        let report = overlay.verify(true).unwrap();
        let outer = overlay.bundle.with_file_name("legacy");
        fs::create_dir(&outer).unwrap();
        overlay.package = outer.join(package_name(&overlay.plan).unwrap());
        fs::rename(&overlay.bundle, &overlay.package).unwrap();
        edit(overlay.package.join("manifest.json"), |doc| {
            doc.as_object_mut().unwrap().remove("description");
        });
        fs::write(outer.join("README.txt"), "Legacy pack").unwrap();
        fs::write(
            outer.join("plan.json"),
            serde_json::to_vec(&overlay.plan).unwrap(),
        )
        .unwrap();
        fs::write(
            outer.join("build-report.json"),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
        overlay.bundle = outer;
        overlay
    }
}

fn edit(path: PathBuf, change: impl FnOnce(&mut Value)) {
    let mut doc = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    change(&mut doc);
    fs::write(path, serde_json::to_vec(&doc).unwrap()).unwrap();
}

fn historical_plan(plan: &Plan, revision: &str) -> Plan {
    let mut previous = plan.clone();
    previous.rule_revision = revision.into();
    let dds = previous
        .packages
        .get_mut("base")
        .unwrap()
        .get_mut("kept.dds")
        .unwrap();
    dds.reason = "DDS source textures are unsupported".into();
    dds.action = TextureAction::Unsupported;
    dds.payload_estimate = None;
    previous
}

#[test]
fn v4_packs_keep_dds_decisions_and_manifest_priority() {
    for overlay in [Overlay::new(), Overlay::legacy()] {
        let mut previous = overlay.plan.clone();
        previous.rule_revision = "aggressive-v4".into();
        overlay.record_plan(&previous);
        overlay.verify(true).unwrap();
        edit(overlay.package.join("manifest.json"), |doc| {
            doc["package_order_hint"] = "CUSTOM_SCENERY_PATCH".into()
        });
        assert!(
            overlay
                .verify(true)
                .unwrap_err()
                .to_string()
                .contains("package_order_hint")
        );
    }
}

#[test]
fn v2_packs_match_current_and_saved_v3_mip_decisions() {
    for mut overlay in [Overlay::new(), Overlay::legacy()] {
        let kept = overlay.plan.packages["base"]["kept.dds"].action.clone();
        let mut v2 = historical_plan(&overlay.plan, "aggressive-v2");
        overlay.record_plan(&v2);
        overlay.verify(true).unwrap();
        overlay.plan = historical_plan(&overlay.plan, "aggressive-v3");
        overlay.verify(true).unwrap();

        // A kept DDS and an unsupported DDS produce the same files, but differ in the plan.
        overlay
            .plan
            .packages
            .get_mut("base")
            .unwrap()
            .get_mut("kept.dds")
            .unwrap()
            .action = kept;
        assert!(overlay.verify(false).is_err());
        overlay.plan = historical_plan(&v2, "aggressive-v3");
        v2.source_fingerprint = "0".repeat(64);
        overlay.record_plan(&v2);
        assert!(overlay.verify(false).is_err());
    }
}

#[test]
fn v2_identity_cannot_authorize_a_v3_resize() {
    for mut overlay in [Overlay::new(), Overlay::legacy()] {
        overlay.plan = historical_plan(&overlay.plan, "aggressive-v3");
        let row = overlay
            .plan
            .packages
            .get_mut("base")
            .unwrap()
            .get_mut(TEX)
            .unwrap();
        let TextureAction::RetainMipTail {
            first_level,
            target,
        } = row.action
        else {
            panic!("expected mip-only fixture")
        };
        row.action = TextureAction::Resize {
            source_level: first_level,
            target,
            mip_count: 3,
            retain_top: false,
        };
        let mut v2 = overlay.plan.clone();
        v2.rule_revision = "aggressive-v2".into();
        overlay.record_plan(&v2);
        // Supply matching resize checksums so only the ineligible plan identity rejects it.
        let hashes = BTreeMap::from([(
            TEX.into(),
            crate::converter::digest(File::open(overlay.package.join(TEX)).unwrap()).unwrap(),
        )]);
        edit(overlay.package.join("manifest.json"), |doc| {
            doc["msfs_downscale_resized_sha256"] =
                crate::build::resized_digest(&hashes).unwrap().into();
        });
        let err = overlay.verify(false).unwrap_err().to_string();
        assert!(
            err.contains("plan.json differs") || err.contains("plan or source fingerprint differs"),
            "{err}"
        );
    }
}

#[test]
fn historical_priority_ignores_source_hint_and_content_type_but_checks_minimum_and_hash() {
    let mut overlay = Overlay::new();
    let source = overlay.roots[0].join("manifest.json");
    let manifest = json!({"package_version": "9.1", "minimum_game_version": "2.0",
                          "content_type": [], "package_order_hint": null});
    fs::write(&source, manifest.to_string()).unwrap();
    (overlay.plan, overlay.inventory) = verification_snapshot(&overlay.roots, 8, || false).unwrap();
    let output = overlay.package.join("manifest.json");
    for revision in ["aggressive-v2", "aggressive-v3"] {
        let previous = historical_plan(&overlay.plan, revision);
        edit(output.clone(), |doc| {
            doc["description"] = crate::build::manifest_description(&previous)
                .unwrap()
                .into();
            doc["minimum_game_version"] = "2.0".into();
            doc["package_order_hint"] = "CUSTOM_SIMOBJECTS_PATCH".into();
        });
        overlay.verify(true).unwrap();
        edit(output.clone(), |doc| {
            doc.as_object_mut().unwrap().remove("package_order_hint");
        });
        let err = overlay.verify(false).unwrap_err();
        assert!(err.to_string().contains("package_order_hint"), "{err}");
        edit(output.clone(), |doc| {
            doc["package_order_hint"] = "CUSTOM_SIMOBJECTS_PATCH".into();
            doc["minimum_game_version"] = "1.0".into();
        });
        let err = overlay.verify(false).unwrap_err();
        assert!(err.to_string().contains("minimum_game_version"), "{err}");
    }
    edit(source, |doc| doc["content_type"] = json!({}));
    let err = overlay.verify(false).unwrap_err();
    assert!(err.to_string().contains("manifest.json changed"), "{err}");
}

#[cfg(unix)]
#[test]
fn completed_verification_rejects_replaced_bundle_directory() {
    for full in [false, true] {
        let overlay = Overlay::new();
        let entered = std::cell::Cell::new(false);
        let moved = overlay.bundle.with_file_name("original");
        let err = verify_completed_with_cancel(
            &overlay.roots,
            &overlay.plan,
            &overlay.inventory,
            &overlay.bundle,
            full,
            || {
                // The first checkpoint precedes opening the bundle.
                if entered.replace(true) && !moved.exists() {
                    fs::rename(&overlay.bundle, &moved).unwrap();
                    fs::create_dir(&overlay.bundle).unwrap();
                }
                false
            },
        )
        .unwrap_err();
        assert!(moved.join("manifest.json").is_file());
        assert!(err.to_string().contains("directory changed"), "{err}");
    }
}

#[test]
fn flat_and_legacy_manifests_reject_positional_fields() {
    for overlay in [Overlay::new(), Overlay::legacy()] {
        edit(overlay.package.join("manifest.json"), |doc| {
            *doc = json!([
                doc["content_type"],
                doc["description"],
                doc["msfs_downscale_resized_sha256"],
                doc["package_version"],
                doc["dependencies"],
                doc["package_order_hint"],
                doc["minimum_game_version"],
                doc["total_package_size"],
            ]);
        });
        let err = overlay.verify(false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("manifest.json"), "{err}");
    }
}

#[test]
fn early_report_read_requires_a_regular_file_in_the_bundle() {
    let overlay = Overlay::legacy();
    let report = overlay.bundle.join("build-report.json");
    fs::remove_file(&report).unwrap();
    let rejected = |detail: &str| {
        let error = overlay.verify(false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(detail), "{error}");
    };
    rejected("missing bundle file: build-report.json");
    fs::create_dir(&report).unwrap();
    rejected("unexpected bundle entry: build-report.json");
    #[cfg(unix)]
    {
        fs::remove_dir(&report).unwrap();
        std::os::unix::fs::symlink(overlay.bundle.join("plan.json"), &report).unwrap();
        rejected("unexpected bundle entry: build-report.json");
        fs::remove_file(&report).unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(&report)
            .status()
            .unwrap();
        assert!(status.success(), "mkfifo failed: {status}");
        rejected("unexpected bundle entry: build-report.json");
    }
}

#[test]
fn retained_mips_and_metadata_are_compared_independently_of_layout() {
    let overlay = Overlay::new();
    let path = overlay.package.join(TEX);
    let original = fs::read(&path).unwrap();
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    for (fault, message) in [
        ("payload", "mip 2 differs from source mip 4"),
        ("dfd", "DFD"),
        ("kvd", "KVD"),
        ("width", "dimensions"),
        ("layer", "2D"),
        ("format", "vkFormat"),
        ("levels", "mip count"),
    ] {
        let mut bytes = original.clone();
        match fault {
            "payload" => {
                let offset = u64::from_le_bytes(bytes[128..136].try_into().unwrap());
                bytes[offset as usize] ^= 1;
            }
            "dfd" => {
                let offset = u32::from_le_bytes(bytes[48..52].try_into().unwrap());
                bytes[offset as usize + 13] ^= 1;
            }
            "kvd" => {
                let offset = u32::from_le_bytes(bytes[56..60].try_into().unwrap());
                bytes[offset as usize + 6] ^= 1;
            }
            "width" => bytes[20] = 7,
            "layer" => bytes[32] = 1,
            "format" => bytes = synthetic_ktx2::texture(137, 8, 4, 3, KVD),
            "levels" => bytes = synthetic_ktx2::texture(142, 8, 4, 2, KVD),
            _ => unreachable!(),
        }
        fs::write(&path, bytes).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let error = overlay.verify(true).unwrap_err().to_string();
        assert!(
            error.contains(TEX) && error.contains(message),
            "{fault}: {error}"
        );
    }
    // Rehash the entire source, not just the changed texture.
    inventory::revalidate_sources(&overlay.roots, &overlay.plan.source_fingerprint, None).unwrap();
}

#[test]
fn quick_verification_checks_the_source_header_against_the_approved_inventory() {
    let overlay = Overlay::new();
    let output = overlay.package.join(TEX);
    let stamp = fs::metadata(&output).unwrap().modified().unwrap();
    for (format, width, count, field) in [
        (137, 32, 5, "vkFormat"),   // BC3 has the same block size as BC5 SNORM.
        (142, 33, 5, "dimensions"), // Both widths give 8 at retained level 2.
        (142, 32, 4, "mip count"),
    ] {
        let source = synthetic_ktx2::texture(format, width, 16, count, KVD);
        fs::write(overlay.roots[0].join(TEX), &source).unwrap();
        let file = File::create(&output).unwrap();
        Ktx2::read(io::Cursor::new(source))
            .unwrap()
            .write_mip_tail(2, &file)
            .unwrap();
        file.set_modified(stamp).unwrap();
        drop(file);
        let err = overlay.verify(false).unwrap_err().to_string();
        assert!(
            err.contains(TEX) && err.contains(field) && err.contains("inventory"),
            "{field}: {err}"
        );
    }
}

#[test]
fn quick_and_full_verification_reject_a_dds_width_change_with_an_identical_tail() {
    let temp = Fixture::new();
    let path = "Textures/paint.dds";
    let mut source = crate::synthetic_dds::texture(b"DXT1", 8194, 16, 3);
    let roots = [temp.package("base", &[(path, &source)])];
    let (plan, inventory) = crate::planning::preview_aggressive(&roots, 2048, || false).unwrap();
    let bundle = temp.0.join("out");
    build_aggressive(&roots, &plan, &bundle, &temp.0.join("work"), || false).unwrap();
    let verify = |full| verify_completed(&roots, &plan, &inventory, &bundle, full);
    for full in [false, true] {
        verify(full).unwrap();
    }

    // Both widths use the same BC1 block count and produce the same 2048x4 mip at level 2.
    source[16..20].copy_from_slice(&8195u32.to_le_bytes());
    fs::write(roots[0].join(path), source).unwrap();
    let quick = verify(false).unwrap_err().to_string();
    assert!(quick.contains(path) && quick.contains("SHA-256"), "{quick}");
    let full = verify(true).unwrap_err().to_string();
    assert!(full.contains("fingerprint"), "{full}");
}

#[test]
fn metadata_tampering_is_rejected_against_the_approved_plan() {
    let overlay = Overlay::new();
    for (filename, key, value, reason) in [
        (
            "manifest.json",
            "dependencies",
            json!([]),
            "missing dependency",
        ),
        (
            "manifest.json",
            "dependencies",
            json!([{"name":"base","package_version":"wrong"}]),
            "incorrect or duplicate dependency",
        ),
        (
            "manifest.json",
            "minimum_game_version",
            json!("9"),
            "minimum_game_version",
        ),
        (
            "manifest.json",
            "package_order_hint",
            json!("wrong"),
            "package_order_hint",
        ),
        (
            "manifest.json",
            "total_package_size",
            json!("0"),
            "total_package_size",
        ),
        ("layout.json", "date", json!(1), "date"),
        ("layout.json", "size", json!(0), "size"),
        ("layout.json", "path", json!("../escape"), "unexpected"),
    ] {
        let path = overlay.package.join(filename);
        let original = fs::read(&path).unwrap();
        edit(path.clone(), |doc| {
            let obj = if filename == "layout.json" {
                &mut doc["content"][0]
            } else {
                doc
            };
            obj[key] = value;
        });
        let err = overlay.verify(false).unwrap_err().to_string();
        assert!(err.contains(filename) && err.contains(reason), "{err}");
        fs::write(path, original).unwrap();
    }
    let layout = overlay.package.join("layout.json");
    let original = fs::read(&layout).unwrap();
    for spelling in [TEX.to_owned(), TEX.to_uppercase()] {
        edit(layout.clone(), |doc| {
            let rows = doc["content"].as_array_mut().unwrap();
            let mut duplicate = rows.iter().find(|row| row["path"] == TEX).unwrap().clone();
            duplicate["path"] = spelling.into();
            rows.push(duplicate);
        });
        assert!(
            overlay
                .verify(false)
                .unwrap_err()
                .to_string()
                .contains("duplicate path")
        );
        fs::write(&layout, &original).unwrap();
    }
    let extra = overlay.package.join("unlisted.txt");
    fs::write(&extra, b"").unwrap();
    assert!(
        overlay
            .verify(false)
            .unwrap_err()
            .to_string()
            .contains("unlisted.txt")
    );
    fs::remove_file(extra).unwrap();
    fs::write(overlay.package.join(SIDE), b"[]").unwrap();
    assert!(
        overlay
            .verify(false)
            .unwrap_err()
            .to_string()
            .contains("sidecar differs")
    );
    fs::remove_file(overlay.package.join(SIDE)).unwrap();
    edit(layout, |doc| {
        doc["content"]
            .as_array_mut()
            .unwrap()
            .retain(|row| row["path"] != SIDE)
    });
    let err = overlay.verify(false).unwrap_err().to_string();
    assert!(err.contains("missing") && err.contains(SIDE), "{err}");
}

#[test]
fn reports_distinguish_structural_checks_from_full_source_hashes_and_external_evidence() {
    let overlay = Overlay::legacy();
    let saved = overlay.bundle.join("build-report.json");
    let report: BuildReport = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
    assert_eq!(
        report.validation,
        Validation {
            structural: ValidationStatus::Passed,
            full_source_hashes: ValidationStatus::Passed,
            native_converter: ValidationStatus::NotRun,
            simulator: ValidationStatus::NotRun,
        }
    );
    assert_eq!(overlay.verify(true).unwrap(), report);
    edit(saved.clone(), |doc| {
        doc["validation"]["native_converter"] = "passed".into()
    });
    assert!(
        overlay
            .verify(false)
            .unwrap_err()
            .to_string()
            .contains("build-report.json")
    );
    edit(saved.clone(), |doc| {
        doc.as_object_mut().unwrap().remove("validation");
    });
    let legacy: BuildReport = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
    assert_eq!(legacy.validation, Validation::default());
    fs::write(overlay.roots[0].join("anchor.cfg"), b"after!").unwrap();
    let current = overlay.verify(false).unwrap();
    assert_eq!(
        current.validation.full_source_hashes,
        ValidationStatus::NotRun
    );
    assert_eq!(current.validation.structural, ValidationStatus::Passed);
    assert!(
        overlay
            .verify(true)
            .unwrap_err()
            .to_string()
            .contains("fingerprint")
    );
    edit(overlay.bundle.join("plan.json"), |doc| {
        doc["max_dimension"] = 1.into()
    });
    assert!(
        overlay
            .verify(false)
            .unwrap_err()
            .to_string()
            .contains("approved plan")
    );
}
