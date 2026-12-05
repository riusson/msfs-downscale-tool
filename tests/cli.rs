#[path = "support/dds.rs"]
mod dds;
#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use package::Fixture;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn command(action: &str, source: &Path, output: &Path) -> Command {
    let exe = std::env::var_os("MSFS_TEST_PACKAGED_CLI")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_msfs-downscale").into());
    let mut cmd = Command::new(exe);
    let state = output.with_file_name("app-state");
    cmd.env("XDG_STATE_HOME", &state).env("LOCALAPPDATA", state);
    cmd.arg(action)
        .arg("--source")
        .arg(source)
        .arg("--output")
        .arg(output);
    if action != "verify" {
        cmd.arg("--work").arg(output.with_file_name("staging"));
    }
    cmd
}

fn stdout(result: Output, code: i32) -> String {
    assert_eq!(
        result.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

fn plan_id(preview: &str) -> &str {
    preview
        .lines()
        .find_map(|s| s.strip_prefix("Plan ID: "))
        .unwrap()
}

fn fenix_member(
    f: &Fixture,
    id: &str,
    title: &str,
    version: &str,
    path: &str,
    width: u32,
) -> std::path::PathBuf {
    let root = f.package(id, &[(path, &ktx2::texture(142, width, 8, 2, &[]))]);
    fs::write(
        root.join("manifest.json"),
        serde_json::json!({
            "creator": "Fenix Simulations", "content_type": " AIRCRAFT ",
            "title": title, "package_version": version
        })
        .to_string(),
    )
    .unwrap();
    root
}

#[test]
fn fenix_selection_builds_and_verifies_exact_family_dependencies() {
    let f = Fixture::new();
    let base = fenix_member(
        &f,
        "fnx-aircraft-320",
        "Synthetic A320",
        "1.0",
        "wing.ktx2",
        4096,
    );
    let common = fenix_member(
        &f,
        "fnx-aircraft-a32x-common",
        "Synthetic A32X Common",
        "2.0",
        "seat.ktx2",
        1024,
    );
    // Neither an external repaint nor an old output is a source candidate.
    for sibling in ["unrelated-repaint", "msfs-downscale-old"] {
        f.package(sibling, &[("wing.ktx2", b"not a texture")]);
    }
    let mut stale_id = String::new();
    for expanded in [false, true] {
        let bundle = f.0.join(if expanded { "expanded" } else { "base-only" });
        if expanded {
            fenix_member(
                &f,
                "fnx-aircraft-319-321",
                "Synthetic A319 + A321",
                "3.0",
                "liveries/bundled/paint.ktx2",
                4096,
            );
            let result = command("build", &base, &bundle)
                .args(["--expect-plan", &stale_id])
                .output()
                .unwrap();
            assert!(String::from_utf8_lossy(&result.stderr).contains("plan ID differs"));
            stdout(result, 3);
            assert!(!bundle.exists());
        }
        let preview = stdout(command("preview", &base, &bundle).output().unwrap(), 0);
        assert!(preview.contains("Package: fnx-aircraft-320 1.0"));
        assert!(preview.contains("Package: fnx-aircraft-a32x-common 2.0"));
        assert!(preview.contains("keep seat.ktx2"));
        assert_eq!(
            preview.contains("Package: fnx-aircraft-319-321 3.0"),
            expanded
        );
        assert_eq!(
            preview.contains("change liveries/bundled/paint.ktx2"),
            expanded
        );
        stale_id = plan_id(&preview).to_owned();
        let expansion = f.0.join("fnx-aircraft-319-321");
        let selected = if expanded { &expansion } else { &common };
        let alternate = stdout(command("preview", selected, &bundle).output().unwrap(), 0);
        assert_eq!(plan_id(&alternate), stale_id);
        stdout(
            command("build", selected, &bundle)
                .args(["--expect-plan", &stale_id])
                .output()
                .unwrap(),
            0,
        );
        stdout(command("verify", &common, &bundle).output().unwrap(), 0);
        let manifest_path = bundle.join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let mut expected = vec![
            serde_json::json!({"name":"fnx-aircraft-320", "package_version":"1.0"}),
            serde_json::json!({"name":"fnx-aircraft-a32x-common", "package_version":"2.0"}),
        ];
        if expanded {
            expected.insert(
                0,
                serde_json::json!({"name":"fnx-aircraft-319-321", "package_version":"3.0"}),
            );
        }
        assert_eq!(manifest["dependencies"], serde_json::Value::Array(expected));
        assert_eq!(manifest["package_order_hint"], "CUSTOM_SIMOBJECTS_PATCH");
        manifest["dependencies"].as_array_mut().unwrap().pop(); // common contributed no replacement
        fs::write(&manifest_path, manifest.to_string()).unwrap();
        let verify = command("verify", &base, &bundle).output().unwrap();
        assert!(String::from_utf8_lossy(&verify.stderr).contains("missing dependency"));
        stdout(verify, 4);
    }
    let overlap = command("preview", &base, &common.join("output"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("overlap"));
    stdout(overlap, 3);
    fs::rename(f.0.join("fnx-aircraft-319-321"), f.0.join("uninstalled")).unwrap();
    let result = command("build", &base, &f.0.join("after-removal"))
        .args(["--expect-plan", &stale_id])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("plan ID differs"));
    stdout(result, 3);
    let result = command(
        "preview",
        &f.0.join("fnx-aircraft-319-321"),
        &f.0.join("after-removal"),
    )
    .output()
    .unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("fnx-aircraft-319-321"));
    stdout(result, 3);
}

#[test]
fn verifies_legacy_common_only_overlay_against_the_explicit_source() {
    use msfs_downscale::{build::build_aggressive, planning::preview_aggressive};
    let f = Fixture::new();
    const CHILD: &str = "MSFS_TEST_LEGACY_OVERLAY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let state = f.0.join("app-state");
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "verifies_legacy_common_only_overlay_against_the_explicit_source",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("XDG_STATE_HOME", &state)
            .env("LOCALAPPDATA", &state)
            .output()
            .unwrap();
        stdout(output, 0);
        assert!(state.join("msfs-downscale/logs").is_dir());
        return;
    }
    let common = fenix_member(
        &f,
        "fnx-aircraft-a32x-common",
        "Synthetic A32X Common",
        "2.0",
        "seat.ktx2",
        4096,
    );
    let bundle = f.0.join("old-overlay");
    let sources = std::slice::from_ref(&common);
    // Use the pre-family source set, without going through today's discovery.
    let (plan, _) = preview_aggressive(sources, 2048, || false).unwrap();
    let report = build_aggressive(sources, &plan, &bundle, &f.0.join("work"), || false).unwrap();
    let verify = || command("verify", &common, &bundle).output().unwrap();
    stdout(verify(), 0);
    fenix_member(
        &f,
        "fnx-aircraft-320",
        "Synthetic A320",
        "1.0",
        "wing.ktx2",
        1024,
    );
    stdout(verify(), 0);
    // Same output textures, but a family plan must not verify as a standalone plan.
    let family = f.0.join("family-overlay");
    let preview = stdout(command("preview", &common, &family).output().unwrap(), 0);
    stdout(
        command("build", &common, &family)
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    let manifest = family.join("manifest.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    metadata["dependencies"]
        .as_array_mut()
        .unwrap()
        .retain(|dep| dep["name"] == "fnx-aircraft-a32x-common");
    fs::write(manifest, metadata.to_string()).unwrap();
    stdout(command("verify", &common, &family).output().unwrap(), 4);
    let nested = f.0.join("legacy-bundle");
    fs::create_dir(&nested).unwrap();
    let package = nested.join(format!(
        "msfs-downscale-2048-{}",
        &plan.source_fingerprint[..16]
    ));
    fs::rename(&bundle, &package).unwrap();
    fs::write(nested.join("plan.json"), serde_json::to_vec(&plan).unwrap()).unwrap();
    fs::write(
        nested.join("build-report.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    fs::write(nested.join("README.txt"), b"").unwrap();
    stdout(command("verify", &common, &nested).output().unwrap(), 0);
    fs::rename(package, &bundle).unwrap();
    let output = bundle.join("seat.ktx2");
    let original = fs::read(&output).unwrap();
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(&output, changed).unwrap();
    stdout(verify(), 4);
    fs::write(&output, original).unwrap();
    let source = common.join("seat.ktx2");
    let mut changed = fs::read(&source).unwrap();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(source, changed).unwrap();
    stdout(verify(), 4);
}

#[test]
fn fenix_discovery_reports_missing_invalid_and_ambiguous_members() {
    let f = Fixture::new();
    let base = fenix_member(
        &f,
        "fnx-aircraft-320",
        "Synthetic A320",
        "1",
        "wing.ktx2",
        4096,
    );
    let out = f.0.join("bundle");
    let blocked = |detail: &str| {
        let result = command("preview", &base, &out).output().unwrap();
        let mut text = String::from_utf8(result.stderr.clone()).unwrap();
        text.push_str(&stdout(result, 3));
        assert!(text.contains(detail), "{text}");
        assert!(!text.contains("Plan ID:") && !out.exists());
    };
    blocked("fnx-aircraft-a32x-common");
    fenix_member(
        &f,
        "fnx-aircraft-a32x-common",
        "Synthetic A32X Common",
        "2",
        "seat.ktx2",
        512,
    );
    let expansion = fenix_member(
        &f,
        "fnx-aircraft-319-321",
        "Synthetic A320",
        "3",
        "wing.ktx2",
        4096,
    );
    blocked("fnx-aircraft-319-321/manifest.json");
    let manifest = expansion.join("manifest.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    metadata["title"] = "Synthetic A319 + A321".into();
    metadata["package_version"] = "unknown".into();
    fs::write(&manifest, metadata.to_string()).unwrap();
    blocked("invalid Fenix package version");
    metadata["package_version"] = "3.1".into();
    fs::write(&manifest, metadata.to_string()).unwrap();
    blocked("blocked wing.ktx2");
    fs::write(expansion.join("layout.json"), b"broken").unwrap();
    blocked("fnx-aircraft-319-321/layout.json");
}

#[test]
fn missing_layout_entries_are_excluded_through_build_and_verify() {
    let f = Fixture::new();
    let texture = ktx2::texture(142, 4096, 8, 3, &[]);
    let source = f.package(
        "base",
        &[
            ("wing.ktx2", &texture),
            ("livery/paint.ktx2", &texture),
            ("model.cfg", b"cfg"),
            ("panel.ktx2", &texture),
            ("panel.ktx2.json", b"{}"),
        ],
    );
    let output = f.0.join("bundle");
    let before = stdout(command("preview", &source, &output).output().unwrap(), 0);
    fs::remove_file(source.join("livery/paint.ktx2")).unwrap();
    fs::remove_file(source.join("model.cfg")).unwrap();
    fs::remove_file(source.join("panel.ktx2.json")).unwrap();

    let preview = stdout(command("preview", &source, &output).output().unwrap(), 0);
    assert!(preview.contains("change wing.ktx2"));
    for path in ["livery/paint.ktx2", "model.cfg", "panel.ktx2.json"] {
        assert!(preview.contains(&format!(
            "exclude {path} — listed in layout.json but not found on disk"
        )));
    }
    assert!(preview.contains("exclude panel.ktx2 — declared texture sidecar is missing"));
    assert!(preview.contains("Replacements: 1;"));
    let build = command("build", &source, &output)
        .args(["--expect-plan", plan_id(&before)])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&build.stderr).contains("plan ID differs"));
    stdout(build, 3);
    assert!(!output.exists() && !f.0.join("staging").exists());
    stdout(
        command("build", &source, &output)
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    stdout(command("verify", &source, &output).output().unwrap(), 0);
    fs::write(source.join("model.cfg"), b"cfg").unwrap();
    let verify = command("verify", &source, &output).output().unwrap();
    assert!(String::from_utf8_lossy(&verify.stderr).contains("source fingerprint differs"));
    stdout(verify, 4);
}

#[test]
fn preview_requires_a_utf8_manifest_object_and_build_accepts_its_bom() {
    let f = Fixture::new();
    let source = f.package(
        "base",
        &[("wing.ktx2", &ktx2::texture(142, 4096, 8, 3, &[]))],
    );
    let manifest = source.join("manifest.json");
    let bundle = f.0.join("bundle");
    for (bytes, reason) in [
        (&br#"["1.0"]"#[..], "object"),
        (
            &br#"{"package_version":"1","package_order_hint":null}"#[..],
            "base/manifest.json: invalid package_order_hint",
        ),
        (
            &br#"{"package_version":"1","content_type":[]}"#[..],
            "base/manifest.json: invalid content_type",
        ),
        (
            &br#"{"package_version":"1","content_type":null,"package_order_hint":"UI"}"#[..],
            "base/manifest.json: invalid content_type",
        ),
        (
            &b"{\"package_version\":\"1.0\",\"notes\":\"\xff\"}"[..],
            "UTF-8",
        ),
    ] {
        fs::write(&manifest, bytes).unwrap();
        let result = command("preview", &source, &bundle).output().unwrap();
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("manifest.json") && error.contains(reason),
            "{error}"
        );
        assert!(!stdout(result, 3).contains("Plan ID:"));
    }

    fs::write(&manifest, "\u{feff}\r\n {\"package_version\":\"1.0\"}").unwrap();
    let preview = stdout(command("preview", &source, &bundle).output().unwrap(), 0);
    assert!(preview.contains("change wing.ktx2"));
    stdout(
        command("build", &source, &bundle)
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    assert!(bundle.join("wing.ktx2").is_file());
    let overlay: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(overlay["package_order_hint"], "CUSTOM_SIMOBJECTS_PATCH");
}

#[test]
fn manifest_version_stays_on_one_preview_line() {
    let f = Fixture::new();
    let source = f.package(
        "base",
        &[("wing.ktx2", &ktx2::texture(142, 4096, 8, 3, &[]))],
    );
    let forged = "0".repeat(64);
    let version = format!("été\tβ\u{1b}\nPlan ID: {forged}");
    fs::write(
        source.join("manifest.json"),
        serde_json::json!({"package_version": version}).to_string(),
    )
    .unwrap();
    let bundle = f.0.join("bundle");
    let text = stdout(command("preview", &source, &bundle).output().unwrap(), 0);
    let packages: Vec<_> = text.lines().filter(|s| s.starts_with("Package:")).collect();
    assert_eq!(
        packages,
        [format!(r"Package: base été\tβ\u{{1b}}\nPlan ID: {forged}")]
    );
    let ids: Vec<_> = text
        .lines()
        .filter_map(|s| s.strip_prefix("Plan ID: "))
        .collect();
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], forged);
    stdout(
        command("build", &source, &bundle)
            .args(["--expect-plan", ids[0]])
            .output()
            .unwrap(),
        0,
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["dependencies"][0]["package_version"], version);
}

#[test]
fn verify_distinguishes_source_mismatch_from_unexpected_bundle_entries() {
    let f = Fixture::new();
    let source = f.package(
        "base",
        &[("wing.ktx2", &ktx2::texture(142, 4096, 8, 3, &[]))],
    );
    let manifest = source.join("manifest.json");
    fs::write(&manifest, br#"{"package_version":"1.0"}"#).unwrap();
    let bundle = f.0.join("bundle");
    let preview = stdout(command("preview", &source, &bundle).output().unwrap(), 0);
    stdout(
        command("build", &source, &bundle)
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    let verify = || {
        let result = command("verify", &source, &bundle).output().unwrap();
        assert_eq!(result.status.code(), Some(4));
        String::from_utf8(result.stderr).unwrap()
    };
    let saved = fs::read(bundle.join("manifest.json")).unwrap();
    fs::write(&manifest, br#"{"package_version":"1.1"}"#).unwrap();
    let mismatch = verify();
    for detail in ["source fingerprint", "rerun preview", "build a new bundle"] {
        assert!(mismatch.contains(detail), "{mismatch}");
    }
    assert_eq!(fs::read(bundle.join("manifest.json")).unwrap(), saved);
    fs::write(&manifest, br#"{"package_version":"1.0"}"#).unwrap();
    fs::write(bundle.join("extra.txt"), b"extra").unwrap();
    let unexpected = verify();
    assert!(
        unexpected.contains("unexpected bundle entry: extra.txt"),
        "{unexpected}"
    );
}

#[test]
fn help_and_version_run_without_a_package() {
    let cli = env!("CARGO_BIN_EXE_msfs-downscale");
    for (arg, expected) in [
        ("--help", "Usage:"),
        ("--version", env!("CARGO_PKG_VERSION")),
    ] {
        let output = Command::new(cli).arg(arg).output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8(output.stdout).unwrap().contains(expected));
    }
    let invalid = Command::new(cli).arg("--build").output().unwrap();
    assert_eq!(invalid.status.code(), Some(2));
}

#[test]
fn selected_cap_applies_to_cockpit_textures_through_verification() {
    let f = Fixture::new();
    let source = f.package(
        "unlisted",
        &[("cockpit-label.ktx2", &ktx2::texture(142, 2048, 8, 2, &[]))],
    );
    let bundle = f.0.join("bundle");
    let with_cap = |action: &str, cap: &str| {
        let mut cmd = command(action, &source, &bundle);
        cmd.args(["--cap", cap]);
        cmd
    };
    stdout(with_cap("preview", "1000").output().unwrap(), 2);
    let preview = stdout(with_cap("preview", "1024").output().unwrap(), 0);
    assert!(preview.contains("change cockpit-label.ktx2: retain mip 1 and smaller, 1024x4"));
    stdout(
        with_cap("build", "1024")
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    stdout(with_cap("verify", "1024").output().unwrap(), 0);
}

#[test]
fn missing_sidecar_excludes_a_valid_dds_but_not_its_corruption() {
    let f = Fixture::new();
    let texture = dds::texture(b"DXT1", 4096, 8, 1);
    let usable = dds::texture(b"DXT1", 4096, 8, 2);
    let source = f.package(
        "base",
        &[
            ("usable.dds", &usable),
            ("legacy.dds", &texture),
            ("legacy.dds.json", b"{}"),
        ],
    );
    let output = f.0.join("bundle");
    let sidecar = source.join("legacy.dds.json");
    fs::remove_file(&sidecar).unwrap();
    let preview = stdout(command("preview", &source, &output).output().unwrap(), 0);
    assert!(preview.contains("exclude legacy.dds — declared texture sidecar is missing"));
    assert!(preview.contains("Replacements: 1;"));
    stdout(
        command("build", &source, &output)
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    stdout(command("verify", &source, &output).output().unwrap(), 0);
    assert!(output.join("usable.dds").is_file() && !output.join("legacy.dds").exists());

    let next = f.0.join("next");
    fs::write(&sidecar, "{}").unwrap();
    let blocked = stdout(command("preview", &source, &next).output().unwrap(), 3);
    assert!(blocked.contains("blocked legacy.dds — cannot resize legacy DXT1"));

    fs::remove_file(sidecar).unwrap();
    let truncated = &texture[..texture.len() - 1];
    fs::write(source.join("legacy.dds"), truncated).unwrap();
    package::layout(
        &source,
        &[
            ("legacy.dds", truncated.len() as u64),
            ("legacy.dds.json", 2),
            ("usable.dds", usable.len() as u64),
        ],
    );
    let blocked = stdout(command("preview", &source, &next).output().unwrap(), 3);
    assert!(blocked.contains("blocked legacy.dds — DDS mip payload extent differs"));
}

#[test]
fn scenery_dds_overlay_preserves_virtual_path_sidecar_and_retained_blocks() {
    let f = Fixture::new();
    let path = "scenery/texture/Tile.DDS";
    let sidecar = "scenery/texture/Tile.DDS.json";
    let bytes = dds::texture(b"BC5S", 4096, 8, 3);
    let source = f.package(
        "synthetic-scenery",
        &[
            (path, &bytes),
            (sidecar, br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#),
        ],
    );
    fs::write(source.join("manifest.json"), br#"{"package_version":"1","content_type":"SCENERY","package_order_hint":"CUSTOM_LOCAL_SCENERY"}"#).unwrap();
    let bundle = f.0.join("overlay");
    let preview = stdout(command("preview", &source, &bundle).output().unwrap(), 0);
    assert!(preview.contains("retain mip 1 and smaller, 2048x4"));
    stdout(
        command("build", &source, &bundle)
            .args(["--expect-plan", plan_id(&preview)])
            .output()
            .unwrap(),
        0,
    );
    stdout(command("verify", &source, &bundle).output().unwrap(), 0);
    let overlay = fs::read(bundle.join(path)).unwrap();
    assert_eq!(&overlay[84..88], b"BC5S");
    assert_eq!(&overlay[128..], &bytes[128 + 1024 * 2 * 16..]);
    assert_eq!(
        fs::read(bundle.join(sidecar)).unwrap(),
        fs::read(source.join(sidecar)).unwrap()
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["package_order_hint"], "CUSTOM_SCENERY_PATCH");
    let mut corrupt = overlay;
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(bundle.join(path), corrupt).unwrap();
    stdout(command("verify", &source, &bundle).output().unwrap(), 4);
    assert_eq!(fs::read(source.join(path)).unwrap(), bytes);
}

#[test]
fn preview_build_verify_and_detect_tampering() {
    let f = Fixture::new();
    let texture = ktx2::texture(142, 4096, 8, 3, &[]);
    let source = f.package(
        "Unlisted été",
        &[
            ("livrée/wing.ktx2", &texture),
            ("label.ktx2", &ktx2::texture(133, 512, 4, 1, &[])),
            ("legacy.dds", &dds::texture(b"DXT1", 2048, 4, 1)),
            ("aircraft.cfg", b"v1"),
        ],
    );
    let bundle = f.0.join("bundle été");
    let preview = || stdout(command("preview", &source, &bundle).output().unwrap(), 0);
    let text = preview();
    for expected in [
        "Unlisted été 9.1",
        "keep label.ktx2",
        "keep legacy.dds",
        "retain mip 1 and smaller, 2048x4",
        "estimated overlay mip payload: 12288 bytes",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert_eq!(text, preview());
    assert!(!bundle.exists() && !f.0.join("staging").exists());
    let build = || {
        command("build", &source, &bundle)
            .arg("--expect-plan")
            .arg(plan_id(&text))
            .output()
            .unwrap()
    };
    fs::write(source.join("aircraft.cfg"), b"v2").unwrap();
    let stale = build();
    assert!(String::from_utf8_lossy(&stale.stderr).contains("plan ID differs"));
    assert!(!stdout(stale, 3).contains("Plan ID:"));
    assert!(!bundle.exists() && !f.0.join("staging").exists());
    fs::write(source.join("aircraft.cfg"), b"v1").unwrap();
    stdout(build(), 0);
    let verify = || command("verify", &source, &bundle).output().unwrap();
    let report = stdout(verify(), 0);
    assert!(report.contains("Structural: Passed; full source hashes: Passed"));
    assert!(report.contains("simulator: NotRun"));
    let logs = f.0.join("app-state/msfs-downscale/logs");
    let record = fs::read_dir(&logs).unwrap().next().unwrap().unwrap().path();
    for file in ["plan.json", "build-report.json"] {
        assert!(record.join(file).is_file() && !bundle.join(file).exists());
    }
    fs::rename(&logs, f.0.join("archived-logs")).unwrap();
    stdout(verify(), 0);
    let saved = fs::read(bundle.join("manifest.json")).unwrap();
    stdout(build(), 3); // Never replace a completed bundle.
    assert_eq!(fs::read(bundle.join("manifest.json")).unwrap(), saved);
    fs::write(bundle.join("manifest.json"), b"{}").unwrap();
    let mismatch = verify();
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("manifest.json"));
    stdout(mismatch, 4);
    assert_eq!(fs::read(source.join("livrée/wing.ktx2")).unwrap(), texture);
}

#[cfg(target_os = "linux")]
#[test]
fn cross_mount_paths_fail_before_preview_or_build_scans_the_package() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let second = Path::new("/dev/shm");
    if !second.is_dir() || fs::metadata(second).unwrap().dev() == fs::metadata(&f.0).unwrap().dev()
    {
        eprintln!("SKIP: /dev/shm is not a second filesystem");
        return;
    }
    let source = f.0.join("no-manifest-or-layout");
    fs::create_dir(&source).unwrap();
    let output_parent = f.0.join("missing");
    let output = output_parent.join("bundle");
    let work_parent = second.join(f.0.file_name().unwrap());
    let work = work_parent.join("staging");
    for action in ["preview", "build"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_msfs-downscale"));
        cmd.arg(action)
            .arg("--source")
            .arg(&source)
            .arg("--work")
            .arg(&work)
            .arg("--output")
            .arg(&output);
        if action == "build" {
            cmd.args(["--expect-plan", "unapproved"]);
        }
        let result = cmd.output().unwrap();
        let detail = String::from_utf8_lossy(&result.stderr);
        assert!(detail.contains("same filesystem"), "{detail}");
        assert!(!stdout(result, 3).contains("Plan ID:"));
        assert!(!output_parent.exists() && !work_parent.exists());
    }
}

#[test]
fn clean_packages_and_logs_cannot_be_written_into_managed_or_source_folders() {
    let f = Fixture::new();
    let source = f.package(
        "Community/base",
        &[("panel.ktx2", &ktx2::texture(133, 4096, 8, 2, &[]))],
    );
    let output = f.0.join("inactive-pack");
    for (state, destination, reason) in [
        (
            f.0.join("state"),
            source.with_file_name("new-pack"),
            "simulator-managed",
        ),
        (source.join("local-state"), output.clone(), "overlap"),
        (output.clone(), output.clone(), "overlap"),
        (
            f.0.join("state"),
            f.0.join("exports/BASE"),
            "different from the source",
        ),
    ] {
        let result = command("preview", &source, &destination)
            .env("XDG_STATE_HOME", &state)
            .env("LOCALAPPDATA", &state)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&result.stderr).contains(reason));
        stdout(result, 3);
        assert!(!state.exists() && !destination.exists());
    }
}

#[test]
fn resize_preview_needs_no_converter_and_missing_tool_cannot_publish() {
    let f = Fixture::new();
    let source = f.package(
        "unknown",
        &[("panel.ktx2", &ktx2::texture(133, 4096, 8, 1, &[]))],
    );
    let output = f.0.join("bundle");
    let preview = stdout(command("preview", &source, &output).output().unwrap(), 0);
    assert!(preview.contains("resize to 2048x4"));
    #[cfg(not(windows))]
    assert!(preview.contains("requires Windows") && !preview.contains("--texconv"));
    #[cfg(all(windows, feature = "bundled-texconv"))]
    assert!(preview.contains("bundled texconv") && !preview.contains("--texconv"));
    #[cfg(all(windows, not(feature = "bundled-texconv")))]
    assert!(preview.contains("--texconv PATH"));
    let id = preview
        .lines()
        .find_map(|l| l.strip_prefix("Plan ID: "))
        .unwrap();
    let result = command("build", &source, &output)
        .args(["--expect-plan", id])
        .arg("--texconv")
        .arg(f.0.join("missing.exe"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("texconv"));
    let overlap = command("preview", &source, &source.join("child"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("overlap"));
    stdout(overlap, 3);
    assert!(!output.exists() && !f.0.join("staging").exists() && !source.join("child").exists());
    #[cfg(all(windows, feature = "bundled-texconv"))]
    {
        let built = stdout(
            command("build", &source, &output)
                .args(["--expect-plan", id])
                .output()
                .unwrap(),
            0,
        );
        assert!(built.contains("native converter: Passed"));
        let saved = stdout(command("verify", &source, &output).output().unwrap(), 0);
        assert!(saved.contains("Resized texture checksums match. Converter identity: unknown."));
        assert!(saved.contains("native converter: NotRun"));
        let installed = f.0.join("texconv.exe");
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/target/directxtex-may2026/texconv.exe"
            ),
            &installed,
        )
        .unwrap();
        let output = f.0.join("override-bundle");
        stdout(
            command("build", &source, &output)
                .args(["--expect-plan", id, "--texconv"])
                .arg(&installed)
                .output()
                .unwrap(),
            0,
        );
        stdout(command("verify", &source, &output).output().unwrap(), 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_during_build_does_not_publish() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let f = Fixture::new();
    let texture = ktx2::texture(133, 4096, 4096, 3, &[]);
    let source = f.package("unlisted", &[("a.ktx2", &texture)]);
    let output = f.0.join("bundle");
    let previous = f.0.join("previous");
    fs::create_dir(&previous).unwrap();
    fs::write(previous.join("marker"), b"previous").unwrap();
    let preview = stdout(command("preview", &source, &output).output().unwrap(), 0);
    let mut child = command("build", &source, &output)
        .args(["--expect-plan", plan_id(&preview)])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().starts_with("Building and verifying")));
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(!output.exists());
    assert_eq!(fs::read(previous.join("marker")).unwrap(), b"previous");
    assert_eq!(fs::read(source.join("a.ktx2")).unwrap(), texture);
}
