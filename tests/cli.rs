#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use package::Fixture;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn command(action: &str, source: &Path, output: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_msfs-downscale"));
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
    let package = fs::read_dir(&bundle)
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.file_type().unwrap().is_dir())
        .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(package.path().join("manifest.json")).unwrap()).unwrap();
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
    let saved = fs::read(bundle.join("build-report.json")).unwrap();
    fs::write(&manifest, br#"{"package_version":"1.1"}"#).unwrap();
    let mismatch = verify();
    for detail in ["source fingerprint", "rerun preview", "build a new bundle"] {
        assert!(mismatch.contains(detail), "{mismatch}");
    }
    assert_eq!(fs::read(bundle.join("build-report.json")).unwrap(), saved);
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
fn preview_build_verify_and_detect_tampering() {
    let f = Fixture::new();
    let texture = ktx2::texture(142, 4096, 8, 3, &[]);
    let source = f.package(
        "Unlisted été",
        &[
            ("livrée/wing.ktx2", &texture),
            ("label.ktx2", &ktx2::texture(133, 512, 4, 1, &[])),
            ("legacy.dds", b"DDS "),
            ("aircraft.cfg", b"v1"),
        ],
    );
    let bundle = f.0.join("bundle été");
    let preview = || stdout(command("preview", &source, &bundle).output().unwrap(), 0);
    let text = preview();
    for expected in [
        "Unlisted été 9.1",
        "keep label.ktx2",
        "exclude legacy.dds",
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
    let saved = fs::read(bundle.join("plan.json")).unwrap();
    stdout(build(), 3); // Never replace a completed bundle.
    assert_eq!(fs::read(bundle.join("plan.json")).unwrap(), saved);
    fs::write(bundle.join("plan.json"), b"{}").unwrap();
    let mismatch = verify();
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("plan.json"));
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
fn blockers_print_reasons_and_do_not_create_output() {
    let f = Fixture::new();
    let source = f.package(
        "unknown",
        &[("panel.ktx2", &ktx2::texture(133, 4096, 8, 1, &[]))],
    );
    let output = f.0.join("bundle");
    let preview = stdout(command("preview", &source, &output).output().unwrap(), 3);
    assert!(preview.contains("blocked panel.ktx2") && preview.contains("re-encoding required"));
    assert!(!preview.contains("Plan ID:"));
    stdout(
        command("build", &source, &output)
            .args(["--expect-plan", "unapproved"])
            .output()
            .unwrap(),
        3,
    );
    let overlap = command("preview", &source, &source.join("child"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("overlap"));
    stdout(overlap, 3);
    assert!(!output.exists() && !f.0.join("staging").exists() && !source.join("child").exists());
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
