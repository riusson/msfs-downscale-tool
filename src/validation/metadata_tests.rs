use super::*;
use crate::{
    build::build_aggressive, planning::preview_aggressive, synthetic_ktx2,
    synthetic_package::Fixture,
};
use cap_tempfile::ambient_authority;
use serde_json::{Value, json};
use std::fs;

#[test]
fn sidecar_access_failure_is_not_a_layout_parse_error() {
    let temp = Fixture::new();
    let dir = Dir::open_ambient_dir(&temp.0, ambient_authority()).unwrap();
    let sidecar = "Textures/paint.ktx2.json";
    let row = json!({"path": sidecar, "size": 2, "date": 0});
    dir.write("layout.json", json!({"content": [row]}).to_string())
        .unwrap();
    let err = check_layout_rows(&dir, FIXED_JSON_BYTES, 1, |_| {
        Err(io::ErrorKind::PermissionDenied.into())
    })
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains(sidecar), "{err}");
    assert!(!err.to_string().contains("layout.json"), "{err}");
}

#[test]
fn generated_manifest_requires_exact_package_version_and_content_type() {
    let temp = Fixture::new();
    let dir = Dir::open_ambient_dir(&temp.0, ambient_authority()).unwrap();
    let mut doc = json!({
        "content_type": "MISC",
        "notes": {"content_type": "MISC"},
        "package_version": OVERLAY_PACKAGE_VERSION,
        "dependencies": [{"name": "base", "package_version": OVERLAY_PACKAGE_VERSION}],
        "package_order_hint": "CUSTOM_SIMOBJECTS_PATCH",
        "total_package_size": "1"
    });
    for (field, wrong, valid) in [
        ("package_version", "1.0.1", OVERLAY_PACKAGE_VERSION),
        ("content_type", "AIRCRAFT", "MISC"),
    ] {
        doc.as_object_mut().unwrap().remove(field);
        for value in [None, Some(""), Some(wrong), Some(valid)] {
            if let Some(value) = value {
                doc[field] = value.into();
            }
            dir.write("manifest.json", doc.to_string()).unwrap();
            let dependencies = BTreeMap::from([("base".into(), OVERLAY_PACKAGE_VERSION.into())]);
            let result = verify_manifest(
                &dir,
                dependencies,
                None,
                Some("CUSTOM_SIMOBJECTS_PATCH"),
                1,
                None,
            );
            if value == Some(valid) {
                result.unwrap();
            } else {
                let err = result.unwrap_err().to_string();
                assert!(
                    err.contains("manifest.json") && err.contains(field),
                    "{err}"
                );
            }
        }
    }
}

#[test]
fn completed_bundle_enforces_byte_limits_and_stops_before_decoding_an_excess_row() {
    let temp = Fixture::new();
    let texture = synthetic_ktx2::texture(142, 32, 16, 5, &[]);
    let paths: Vec<_> = (0..48).map(|i| format!("texture-{i}.ktx2")).collect();
    let entries: Vec<_> = paths
        .iter()
        .map(|p| (p.as_str(), texture.as_slice()))
        .collect();
    let roots = [temp.package("base", &entries)];
    fs::write(
        roots[0].join("manifest.json"),
        json!({"package_version": "v".repeat(4096)}).to_string(),
    )
    .unwrap();
    let (plan, inventory) = preview_aggressive(&roots, 8, || false).unwrap();
    let bundle = temp.0.join("out");
    build_aggressive(&roots, &plan, &bundle, &temp.0.join("work"), || false).unwrap();
    let package = &bundle;
    let verify = || verify_completed(&roots, &plan, &inventory, &bundle, false);

    for path in [package.join("manifest.json"), package.join("layout.json")] {
        let original = fs::read(&path).unwrap();
        assert!(original.len() as u64 > FIXED_JSON_BYTES);
        let mut padded = original.clone();
        padded.resize(original.len() + 32 * 1024, b' ');
        fs::write(&path, padded).unwrap();
        let err = verify().unwrap_err().to_string();
        assert!(
            err.contains(path.file_name().unwrap().to_str().unwrap()) && err.contains("byte limit"),
            "{err}"
        );
        fs::write(path, original).unwrap();
    }
    verify().unwrap();

    let layout = package.join("layout.json");
    let doc: Value = serde_json::from_slice(&fs::read(&layout).unwrap()).unwrap();
    let mut rows = doc["content"].to_string();
    assert_eq!(rows.pop(), Some(']'));
    // The malformed excess row would fail JSON parsing if the row limit ran late.
    fs::write(
        layout,
        format!(r#"{{"content":{rows},{{"path":"unfinished"#),
    )
    .unwrap();
    let err = verify().unwrap_err().to_string();
    assert!(
        err.contains("layout.json") && err.contains("excess layout rows"),
        "{err}"
    );
}
