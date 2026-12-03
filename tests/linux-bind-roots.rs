#![cfg(target_os = "linux")]

#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::inventory::validate_roots;
use msfs_downscale::{
    build::{build_aggressive, preflight_build},
    planning::plan_aggressive,
};
use std::{fs, io::ErrorKind, os::unix::fs::MetadataExt, path::PathBuf, process::Command};

#[test]
fn bind_aliases_are_checked_in_a_private_mount_namespace() {
    const CHILD: &str = "MSFS_TEST_BIND_NAMESPACE_ROOT";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let source = root.join("source");
        let sources = std::slice::from_ref(&source);
        let plan = plan_aggressive(sources, 512).unwrap();
        for alias in ["whole source", "nested", "external", "visible-child"] {
            for writable in [root.join(alias), root.join(alias).join("not/yet/created")] {
                let error = validate_roots(sources, &[writable]).unwrap_err();
                assert!(error.to_string().contains("overlap"), "{alias}: {error}");
            }
            let dest = root.join(alias).join("not/yet/created");
            let work = root.join("disjoint/work");
            let error = build_aggressive(sources, &plan, &dest, &work, || false).unwrap_err();
            assert!(error.to_string().contains("overlap"));
            assert!(!dest.exists() && !work.exists());
        }
        validate_roots(sources, &[root.join("disjoint/work")]).unwrap();
        validate_roots(sources, &[root.join("covered")]).unwrap();
        validate_roots(sources, &[root.join("hidden-child")]).unwrap();
        let dest = root.join("bundle");
        let work_mount = root.join("staging mount");
        let work = work_mount.join("work");
        assert_eq!(
            fs::metadata(&root).unwrap().dev(),
            fs::metadata(&work_mount).unwrap().dev()
        );
        let error = preflight_build(sources, &dest, &work).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::CrossesDevices);
        assert!(!dest.exists() && !work.exists());

        build_aggressive(sources, &plan, &dest, &root.join("disjoint/work"), || false).unwrap();
        assert!(dest.join("manifest.json").is_file());

        // Change only the mount of the work prefix or selected source after preflight.
        let prefix = root.join("work prefix");
        fs::create_dir(&prefix).unwrap();
        let work = prefix.join("work");
        let out = root.join("new/output");
        for selected in [&prefix, &source] {
            let bound = std::cell::Cell::new(false);
            let error = build_aggressive(sources, &plan, &out, &work, || {
                if !bound.replace(true) {
                    let before = fs::metadata(selected).unwrap();
                    let status = Command::new("mount")
                        .arg("--bind")
                        .arg(selected)
                        .arg(selected)
                        .status()
                        .unwrap();
                    assert!(status.success());
                    let after = fs::metadata(selected).unwrap();
                    assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
                }
                false
            })
            .unwrap_err();
            assert!(
                bound.get() && error.to_string().contains("directory changed"),
                "{selected:?}: {error}"
            );
            assert!(!work.exists() && !root.join("new").exists());
            assert!(
                Command::new("umount")
                    .arg(selected)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        return;
    }

    let f = package::Fixture::new();
    f.package(
        "source",
        &[("subdir/example.ktx2", &ktx2::texture(133, 1024, 4, 2, &[]))],
    );
    for path in [
        "whole source",
        "nested",
        "external",
        "external/visible",
        "visible-child",
        "covered",
        "hidden-child",
        "staging mount",
        "source/inner",
        "source/inner/child",
    ] {
        fs::create_dir(f.0.join(path)).unwrap();
    }
    // The parent owns cleanup, after the child namespace and its mounts are gone.
    let output = Command::new("unshare")
        .args([
            "--user",
            "--map-root-user",
            "--mount",
            "--propagation",
            "private",
            "--",
            "sh",
            "-ec",
            r#"mount --bind "$1/source" "$1/whole source"
               mount --bind "$1/source/subdir" "$1/nested"
               mount --bind "$1/hidden-child" "$1/source/inner/child"
               mount --bind "$1/covered" "$1/source/inner"
               mount --bind "$1/external" "$1/source/inner"
               mount --bind "$1/visible-child" "$1/source/inner/visible"
               mount --bind "$1/staging mount" "$1/staging mount"
               exec "$2" --exact bind_aliases_are_checked_in_a_private_mount_namespace"#,
            "bind-test",
        ])
        .arg(&f.0)
        .arg(std::env::current_exe().unwrap())
        .env(CHILD, &f.0)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        && stderr.starts_with("unshare:")
        && stderr.contains("Operation not permitted")
    {
        eprintln!("SKIP: private mount namespace unavailable: {stderr}");
        return;
    }
    assert!(
        output.status.success(),
        "{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!f.0.join("source/not").exists());
    assert!(!f.0.join("source/subdir/not").exists());
}
