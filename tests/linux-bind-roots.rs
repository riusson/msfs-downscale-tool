#![cfg(target_os = "linux")]

#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::inventory::validate_roots;
use msfs_downscale::{
    build::{BuildPhase, build_aggressive, plan_id, preflight_build},
    planning::preview_aggressive,
    validation::verify_completed,
    workflow::Selection,
};
use std::{fs, io::ErrorKind, os::unix::fs::MetadataExt, path::PathBuf, process::Command};

#[test]
fn bind_aliases_are_checked_in_a_private_mount_namespace() {
    const CHILD: &str = "MSFS_TEST_BIND_NAMESPACE_ROOT";
    if let Some(root) = std::env::var_os(CHILD) {
        // The host's root UID is unmapped here. Use a fixture owned by the
        // namespace's root for the same ancestry checks as a normal build.
        rustix::process::chroot(PathBuf::from(root)).unwrap();
        std::env::set_current_dir("/").unwrap();
        let root = PathBuf::from("/");
        let source = root.join("source");
        let sources = std::slice::from_ref(&source);
        let (plan, inventory) = preview_aggressive(sources, 512, || false).unwrap();
        let parent = root.join("shared");
        let backing = parent.join("owned");
        fs::create_dir_all(&backing).unwrap();
        let alias = root.join("visible-workspace");
        fs::create_dir(&alias).unwrap();
        rustix::mount::mount_bind(&backing, &alias).unwrap();
        let preflight = || preflight_build(sources, &alias.join("output"), &alias.join("work"));
        preflight().unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(preflight().unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(&backing).unwrap().count(), 0);
        let textures = source.join("subdir");
        rustix::mount::mount_bind(&textures, &textures).unwrap();
        assert_eq!(preview_aggressive(sources, 512, || false).unwrap().0, plan);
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
        verify_completed(sources, &plan, &inventory, &dest, true).unwrap();

        // Even a new mount of the same files cannot reuse the old approval.
        let changed = std::cell::Cell::new(false);
        let err = build_aggressive(
            sources,
            &plan,
            &root.join("another"),
            &root.join("disjoint/work"),
            || {
                if !changed.replace(true) {
                    rustix::mount::mount_bind(&textures, &textures).unwrap();
                }
                false
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("source mount changed"), "{err}");
        rustix::mount::unmount(&textures, rustix::mount::UnmountFlags::empty()).unwrap();

        let selection = Selection {
            source: source.clone(),
            output: root.join("late"),
            cap: 512,
        };
        let work = root.join("disjoint/work");
        let reviewed = plan_id(&plan).unwrap();
        // Start with an approved bind; then test a replacement, its removal,
        // and a new mount where the verified texture was previously unmounted.
        for change in ["replace", "remove", "add"] {
            let reached = std::cell::Cell::new(false);
            let err = selection
                .build(&work, &reviewed, None, |phase| {
                    if phase == BuildPhase::BeforePublish {
                        reached.set(true);
                        if change == "remove" {
                            rustix::mount::unmount(&textures, rustix::mount::UnmountFlags::DETACH)
                                .unwrap();
                        } else {
                            rustix::mount::mount_bind(&textures, &textures).unwrap();
                        }
                    }
                    false
                })
                .unwrap_err();
            assert!(
                reached.get() && err.to_string().contains("source mount changed"),
                "{change}: {err}"
            );
            assert!(!selection.output.exists());
            assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
            if change == "replace" {
                rustix::mount::unmount(&textures, rustix::mount::UnmountFlags::empty()).unwrap();
            }
        }

        rustix::mount::mount_bind(root.join("external"), &textures).unwrap();
        assert!(preview_aggressive(sources, 512, || false).is_err());
        rustix::mount::unmount(&textures, rustix::mount::UnmountFlags::empty()).unwrap();

        // Moving the backing directory does not replace the mount or its open handle.
        let backing = source.join("backing textures");
        fs::create_dir(&backing).unwrap();
        fs::copy(textures.join("example.ktx2"), backing.join("example.ktx2")).unwrap();
        rustix::mount::mount_bind(&backing, &textures).unwrap();
        let moved = std::cell::Cell::new(false);
        let err = build_aggressive(sources, &plan, &selection.output, &work, || {
            if !moved.replace(true) {
                fs::rename(&backing, root.join("moved backing")).unwrap();
            }
            false
        })
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("subdir/example.ktx2: source mount changed"),
            "{err}"
        );
        rustix::mount::unmount(&textures, rustix::mount::UnmountFlags::empty()).unwrap();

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
                    rustix::mount::mount_bind(selected, selected).unwrap();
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
            rustix::mount::unmount(selected, rustix::mount::UnmountFlags::empty()).unwrap();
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
        "proc",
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
    fs::copy(
        f.0.join("source/subdir/example.ktx2"),
        f.0.join("external/example.ktx2"),
    )
    .unwrap();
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
            r#"mount --bind "$1" "$1"
               mount --rbind /proc "$1/proc"
               mount --bind "$1/source" "$1/whole source"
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
        .env("XDG_STATE_HOME", "/state")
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
