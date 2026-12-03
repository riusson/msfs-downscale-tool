use super::*;
use crate::synthetic_ktx2::texture;
use crate::synthetic_package::Fixture;
use std::{cell::Cell, fs};

fn selection(f: &Fixture) -> Selection {
    let bytes = texture(133, 4096, 8, 2, &[]);
    let source = f.package(
        "aircraft",
        &[
            ("panel.ktx2", &bytes),
            ("panel.ktx2.json", b"{}"),
            ("other.ktx2", &bytes),
        ],
    );
    fs::create_dir_all(source.join("unlisted/empty")).unwrap();
    fs::write(source.join("unlisted/note"), b"keep this").unwrap();
    Selection {
        source,
        output: f.0.join("backup"),
        cap: 2048,
    }
}

#[test]
fn backup_and_recovery_follow_the_reviewed_folders_and_file_hashes() {
    let f = Fixture::new();
    let mut s = selection(&f);
    let state = f.0.join("state");
    let panel = s.source.join("panel.ktx2");
    let other = s.source.join("other.ktx2");
    let read = |p: &Path| fs::read(p).unwrap();
    let original = read(&panel);
    let manifest = s.source.join("manifest.json");
    let layout = s.source.join("layout.json");
    fs::write(
        &manifest,
        format!(
            r#"{{"package_version":"1","custom":[42],"total_package_size":"{}"}}"#,
            original.len() * 2 + 2
        ),
    )
    .unwrap();
    let before_manifest = read(&manifest);
    let mut value: serde_json::Value = serde_json::from_slice(&read(&layout)).unwrap();
    value["content"][0]["custom"] = json!(17);
    fs::write(&layout, value.to_string()).unwrap();
    let before_layout = read(&layout);

    let reviewed = preview(&s, || false).unwrap();
    assert!(reviewed.blockers.is_empty());
    assert!(reviewed.rows.iter().any(|r| r.contains("panel.ktx2.json")));
    assert_eq!(
        reviewed.backup_bytes,
        (2 * original.len() + before_manifest.len() + before_layout.len() + 2 + 9) as u64
    );
    assert!(!s.output.exists());
    let low = apply_with_state(&s, &reviewed.id, || false, |_| {}, &state, |_| Ok(1)).unwrap_err();
    assert_eq!(low.kind(), io::ErrorKind::StorageFull);
    assert!(!s.output.exists());
    fs::write(s.source.join("unlisted/note"), b"edited").unwrap();
    assert!(
        apply_with_state(
            &s,
            &reviewed.id,
            || false,
            |_| {},
            &state,
            platform::available
        )
        .is_err()
    );
    assert!(!s.output.exists());
    fs::write(s.source.join("unlisted/note"), b"keep this").unwrap();

    let apply = |s: &Selection, cancel: &dyn Fn() -> bool| {
        let review = preview(s, || false).unwrap();
        apply_with_state(s, &review.id, cancel, |_| {}, &state, platform::available)
    };
    // Cancel after the first atomic swap. Recovery has no dependency on a valid new preview.
    let interrupted = apply(&s, &|| read(&other) != original);
    let error = interrupted.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{error}");
    assert_ne!(read(&other), original);
    assert_eq!(read(&panel), original);
    assert!(s.output.join("BACKUP-COMPLETE").is_file());
    assert!(s.output.join("originals/aircraft/unlisted/empty").is_dir());
    assert_eq!(
        read(&s.output.join("originals/aircraft/unlisted/note")),
        b"keep this"
    );
    let backup = s.output.clone();
    s.output = f.0.join("second");
    assert!(
        apply_with_state(
            &s,
            "different",
            || false,
            |_| {},
            &state,
            platform::available
        )
        .unwrap_err()
        .to_string()
        .contains("restore the existing")
    );
    restore_with_state(&s.source, || false, &state).unwrap();
    assert_eq!(read(&other), original);
    assert!(backup.exists());

    apply(&s, &|| false).unwrap();
    let applied = read(&panel);
    assert!(applied.len() < original.len());
    let current: serde_json::Value = serde_json::from_slice(&read(&layout)).unwrap();
    assert_eq!(current["content"][0]["custom"], 17);
    assert_eq!(current["content"][0]["size"], applied.len());
    let current: serde_json::Value = serde_json::from_slice(&read(&manifest)).unwrap();
    assert_eq!(current["custom"], json!([42]));
    assert_eq!(
        current["total_package_size"]
            .as_str()
            .unwrap()
            .parse::<usize>()
            .unwrap(),
        2 * applied.len() + 2
    );
    fs::write(&panel, b"updated by vendor").unwrap();
    assert!(
        restore_with_state(&s.source, || false, &state)
            .unwrap_err()
            .to_string()
            .contains("panel.ktx2")
    );
    assert_eq!(read(&other), applied);
    fs::write(&panel, &applied).unwrap();
    let note = s.output.join("originals/aircraft/unlisted/note");
    fs::write(&note, b"bad backup").unwrap();
    assert!(restore_with_state(&s.source, || false, &state).is_err());
    assert_eq!(read(&other), applied);
    fs::write(note, b"keep this").unwrap();
    fs::write(s.source.join("unlisted/note"), b"new user notes").unwrap();
    assert!(restore_with_state(&s.source, || read(&other) == original, &state).is_err());
    assert_eq!(read(&other), original);
    assert_eq!(read(&panel), applied);
    restore_with_state(&s.source, || false, &state).unwrap();
    assert_eq!(read(&layout), before_layout);
    assert_eq!(read(&manifest), before_manifest);
    assert_eq!(read(&panel), original);
    assert_eq!(read(&s.source.join("unlisted/note")), b"new user notes");
}

#[test]
fn second_package_backup_failure_leaves_first_original_intact() {
    let f = Fixture::new();
    let bytes = texture(133, 4096, 8, 2, &[]);
    let packages = [("fnx-aircraft-320","Fenix A320"), ("fnx-aircraft-a32x-common","Fenix A32X Common")].map(|(id,title)| {
        let path = f.package(id, &[("same.ktx2", &bytes)]);
        fs::write(path.join("manifest.json"), json!({"title":title,"creator":"Fenix Simulations","content_type":"AIRCRAFT","package_version":"1.0"}).to_string()).unwrap();
        path
    });
    let s = Selection {
        source: packages[0].clone(),
        output: f.0.join("backup"),
        cap: 2048,
    };
    let note = packages[1].join("unlisted.txt");
    fs::write(&note, "original note").unwrap();
    let p = preview(&s, || false).unwrap();
    assert_eq!(p.packages.len(), 2);
    assert!(p.blockers.is_empty());
    let state = f.0.join("state");
    let triggered = Cell::new(false);
    let result = apply_with_state(
        &s,
        &p.id,
        || false,
        |phase| {
            if phase.starts_with("Backing up") {
                let concurrent =
                    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available)
                        .unwrap_err();
                assert!(concurrent.to_string().contains("another replacement"));
                fs::remove_file(&note).unwrap();
                triggered.set(true);
            }
        },
        &state,
        platform::available,
    );
    assert!(triggered.get() && result.is_err());
    for package in &packages {
        assert_eq!(fs::read(package.join("same.ktx2")).unwrap(), bytes);
    }
    assert!(!s.output.join("BACKUP-COMPLETE").exists());
    assert!(restore_with_state(&s.source, || false, &state).is_err());
    fs::write(&note, "original note").unwrap();
    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
    for package in &packages {
        assert!(fs::metadata(package.join("same.ktx2")).unwrap().len() < bytes.len() as u64);
    }
    restore_with_state(&s.source, || false, &state).unwrap();
    for package in &packages {
        assert_eq!(fs::read(package.join("same.ktx2")).unwrap(), bytes);
    }
}

#[cfg(windows)]
#[test]
fn locked_windows_target_is_recoverable_and_nested_junctions_block_backup() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let f = Fixture::new();
    let s = selection(&f);
    let junction = s.source.join("unlisted/junction");
    let target = f.0.join("elsewhere");
    fs::create_dir(&target).unwrap();
    let made = Command::new("pwsh")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ItemType Junction -Path $env:MSFS_TEST_JUNCTION -Target $env:MSFS_TEST_TARGET -ErrorAction Stop | Out-Null"])
        .env("MSFS_TEST_JUNCTION", &junction)
        .env("MSFS_TEST_TARGET", target)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    assert!(preview(&s, || false).is_err());
    fs::remove_dir(junction).unwrap();
    let p = preview(&s, || false).unwrap();
    let panel = s.source.join("panel.ktx2");
    let original = fs::read(&panel).unwrap();
    let locked = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&panel)
        .unwrap();
    let state = f.0.join("state");
    assert!(apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).is_err());
    assert_eq!(fs::read(&panel).unwrap(), original);
    drop(locked);
    restore_with_state(&s.source, || false, &state).unwrap();
    assert_eq!(fs::read(s.source.join("other.ktx2")).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn unlisted_links_and_aliased_backup_roots_block_preview() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let mut s = selection(&f);
    symlink(&s.source, f.0.join("alias")).unwrap();
    s.output = f.0.join("alias/backup");
    assert!(preview(&s, || false).is_err());
    s.output = f.0.join("backup");
    symlink(&f.0, s.source.join("unlisted/loop")).unwrap();
    assert!(preview(&s, || false).is_err());
}

#[test]
fn active_backup_is_not_an_installation_or_output_workspace() {
    let f = Fixture::new();
    let s = selection(&f);
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
    let copy = s.output.join("originals/aircraft");
    let bad = Selection {
        source: copy.clone(),
        output: f.0.join("another-backup"),
        cap: 2048,
    };
    assert!(
        matches!(paths(&bad, &state), Err(e) if e.to_string().contains("protect active backup"))
    );
    let dir = Root::open(&state, false).unwrap();
    #[cfg(unix)]
    let alias = {
        let alias = f.0.join("alias");
        std::os::unix::fs::symlink(&copy, &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let alias = copy;
    for leaf in ["output", ".msfs-downscale-staging"] {
        assert!(protect_backups(&dir.dir, &[alias.join(leaf)]).is_err());
        assert!(!alias.join(leaf).exists());
    }
    restore_with_state(&s.source, || false, &state).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn published_backup_is_private_under_normal_umask() {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    const CHILD: &str = "MSFS_TEST_BACKUP_UMASK";
    if std::env::var_os(CHILD).is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "build::replacement::tests::published_backup_is_private_under_normal_umask",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        return;
    }
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let f = Fixture::new();
    let s = selection(&f);
    fs::set_permissions(&f.0, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(
        s.source.join("unlisted/note"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let p = preview(&s, || false).unwrap();
    apply_with_state(
        &s,
        &p.id,
        || false,
        |_| {},
        &f.0.join("state"),
        platform::available,
    )
    .unwrap();
    assert_eq!(
        fs::metadata(&s.output).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[cfg(windows)]
#[test]
fn named_data_streams_block_backup_and_restore() {
    let f = Fixture::new();
    let s = selection(&f);
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    for name in ["panel.ktx2", "unlisted/note", "unlisted/empty"] {
        let stream = s.source.join(format!("{name}:private"));
        fs::write(&stream, b"preserve").unwrap();
        assert!(matches!(preview(&s, ||false), Err(e) if e.to_string().contains(name)));
        assert!(
            apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).is_err()
        );
        assert!(!s.output.exists());
        fs::remove_file(stream).unwrap();
    }
    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
    let stream = s.source.join("panel.ktx2:private");
    fs::write(&stream, b"later").unwrap();
    let earlier = fs::read(s.source.join("other.ktx2")).unwrap();
    assert!(restore_with_state(&s.source, || false, &state).is_err());
    assert_eq!(fs::read(stream).unwrap(), b"later");
    assert_eq!(fs::read(s.source.join("other.ktx2")).unwrap(), earlier);
}

fn pending_swap(state: &Path) -> Option<serde_json::Value> {
    let mut entries = fs::read_dir(state).ok()?;
    let entry = entries.find_map(|e| {
        e.ok()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "swap"))
    })?;
    Some(serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap())
}

#[test]
fn updater_winning_the_final_lookup_is_retained_in_both_directions() {
    for restoring in [false, true] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let p = preview(&s, || false).unwrap();
        if restoring {
            apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
        }
        let panel = s.source.join("panel.ktx2");
        let untouched = fs::read(&panel).unwrap();
        let fired = Cell::new(false);
        let race = || {
            if !fired.get()
                && let Some(intent) = pending_swap(&state)
            {
                let update = s.source.join("vendor-update");
                fs::write(&update, b"updater contents").unwrap();
                fs::rename(
                    update,
                    s.source.join(intent["installed_path"].as_str().unwrap()),
                )
                .unwrap();
                fired.set(true);
            }
            false
        };
        let err = if restoring {
            restore_with_state(&s.source, race, &state).unwrap_err()
        } else {
            apply_with_state(&s, &p.id, race, |_| {}, &state, platform::available).unwrap_err()
        };
        assert!(fired.get() && err.to_string().contains("conflict"), "{err}");
        let intent = pending_swap(&state).unwrap();
        let retained = s.source.join(intent["scratch"].as_str().unwrap());
        let saved = fs::read_dir(&retained)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(&saved).unwrap(), b"updater contents");
        assert!(restore_with_state(&s.source, || false, &state).is_err());
        assert_eq!(fs::read(saved).unwrap(), b"updater contents");
        assert_eq!(fs::read(panel).unwrap(), untouched);
    }
}

#[test]
fn restore_reconciles_intent_before_exchange_and_before_cleanup() {
    for after_exchange in [false, true] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let p = preview(&s, || false).unwrap();
        let target = s.source.join("other.ktx2");
        let original = fs::read(&target).unwrap();
        let interrupt = || {
            pending_swap(&state).is_some()
                && (fs::read(&target).unwrap() != original) == after_exchange
        };
        assert!(
            apply_with_state(&s, &p.id, interrupt, |_| {}, &state, platform::available).is_err()
        );
        assert!(pending_swap(&state).is_some());
        restore_with_state(&s.source, || false, &state).unwrap();
        assert_eq!(fs::read(target).unwrap(), original);
        assert!(pending_swap(&state).is_none());
    }
}
